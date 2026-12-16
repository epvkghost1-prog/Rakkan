//! The public ledger (#8, #15): an append-only Merkle log of hashes of signed items.
//!
//! The ledger is the forever proof; the registry's index is the public reference; the
//! photographer's computer keeps its own copy (DESIGN.md → *The ledger, the index and the
//! photographer's copy*). One leaf per signed item (a framed photo's record, a profile version,
//! an amendment, a key hand-over, a recovery takeover); leaf = SHA-256 of the item's canonical
//! bytes. The log only grows. Its operator signs tree heads (size, root, time), and each item's
//! uploader gets a **receipt**: the item's place in the log, the hashes that lead from it to the
//! root, and the signed tree head. Anyone can check a receipt against the item and the log's
//! public key without trusting the operator; the tree head's root is what gets stamped on
//! Bitcoin with OpenTimestamps (#32), which pins the date.
//!
//! The tree is RFC 6962's (Certificate Transparency): leaf hash = SHA-256(0x00 ‖ data), node
//! hash = SHA-256(0x01 ‖ left ‖ right), split at the largest power of two below the size. Proofs
//! and their checks follow RFC 9162 §2.1.

use crate::profile::{Amendment, Profile, Signed, Succession};
use crate::record::{Registry, SignedRecord};
use crate::recovery::Takeover;
use ed25519_dalek::{Signature, Signer as _, SigningKey, Verifier as _, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub type Hash = [u8; 32];

/// Most hashes a proof can hold: enough for 2^64 items.
const MAX_PROOF: usize = 64;

pub fn leaf_hash(data: &[u8]) -> Hash {
    let mut h = Sha256::new();
    h.update([0u8]);
    h.update(data);
    h.finalize().into()
}

fn node(l: &Hash, r: &Hash) -> Hash {
    let mut h = Sha256::new();
    h.update([1u8]);
    h.update(l);
    h.update(r);
    h.finalize().into()
}

/// The largest power of two smaller than `n` (n ≥ 2).
fn split(n: usize) -> usize {
    let mut k = 1;
    while k << 1 < n {
        k <<= 1;
    }
    k
}

/// The root of a tree over these leaf hashes (the hash of nothing for an empty tree).
pub fn root(leaves: &[Hash]) -> Hash {
    match leaves.len() {
        0 => Sha256::digest([]).into(),
        1 => leaves.first().copied().unwrap_or([0; 32]),
        n => {
            let k = split(n);
            node(&root(leaves.get(..k).unwrap_or_default()), &root(leaves.get(k..).unwrap_or_default()))
        }
    }
}

/// The inclusion proof of leaf `m` in a tree over `leaves` (RFC 6962 §2.1.1).
pub fn inclusion_proof(m: usize, leaves: &[Hash]) -> Vec<Hash> {
    let n = leaves.len();
    if n <= 1 || m >= n {
        return Vec::new();
    }
    let k = split(n);
    let (l, r) = (leaves.get(..k).unwrap_or_default(), leaves.get(k..).unwrap_or_default());
    if m < k {
        let mut p = inclusion_proof(m, l);
        p.push(root(r));
        p
    } else {
        let mut p = inclusion_proof(m - k, r);
        p.push(root(l));
        p
    }
}

/// Check an inclusion proof (RFC 9162 §2.1.3.2): leaf `index` of a tree of `size` leaves, with
/// this leaf hash, has this root.
pub fn verify_inclusion(index: u64, size: u64, leaf: &Hash, proof: &[Hash], root: &Hash) -> bool {
    if index >= size || proof.len() > MAX_PROOF {
        return false;
    }
    let (mut f, mut s) = (index, size - 1);
    let mut r = *leaf;
    for p in proof {
        if s == 0 {
            return false;
        }
        if f & 1 == 1 || f == s {
            r = node(p, &r);
            if f & 1 == 0 {
                while f & 1 == 0 && f != 0 {
                    f >>= 1;
                    s >>= 1;
                }
            }
        } else {
            r = node(&r, p);
        }
        f >>= 1;
        s >>= 1;
    }
    s == 0 && r == *root
}

/// The consistency proof between the first `m` leaves and all of `leaves` (RFC 6962 §2.1.2):
/// proof that the bigger tree only appended to the smaller one.
pub fn consistency_proof(m: usize, leaves: &[Hash]) -> Vec<Hash> {
    fn sub(m: usize, d: &[Hash], whole: bool) -> Vec<Hash> {
        let n = d.len();
        if m == n {
            return if whole { Vec::new() } else { vec![root(d)] };
        }
        let k = split(n);
        let (l, r) = (d.get(..k).unwrap_or_default(), d.get(k..).unwrap_or_default());
        if m <= k {
            let mut p = sub(m, l, whole);
            p.push(root(r));
            p
        } else {
            let mut p = sub(m - k, r, false);
            p.push(root(l));
            p
        }
    }
    if m == 0 || m >= leaves.len() {
        return Vec::new();
    }
    sub(m, leaves, true)
}

/// Check a consistency proof (RFC 9162 §2.1.4.2): a tree of `size1` with `root1` grew, by
/// appending only, into a tree of `size2` with `root2`.
pub fn verify_consistency(size1: u64, size2: u64, root1: &Hash, root2: &Hash, proof: &[Hash]) -> bool {
    if size1 > size2 || proof.len() > MAX_PROOF {
        return false;
    }
    if size1 == size2 {
        return proof.is_empty() && root1 == root2;
    }
    if size1 == 0 {
        return proof.is_empty();
    }
    let mut path: Vec<Hash> = proof.to_vec();
    if size1.is_power_of_two() {
        path.insert(0, *root1);
    }
    let Some((first, rest)) = path.split_first() else { return false };
    let (mut f, mut s) = (size1 - 1, size2 - 1);
    while f & 1 == 1 {
        f >>= 1;
        s >>= 1;
    }
    let (mut fr, mut sr) = (*first, *first);
    for c in rest {
        if s == 0 {
            return false;
        }
        if f & 1 == 1 || f == s {
            fr = node(c, &fr);
            sr = node(c, &sr);
            if f & 1 == 0 {
                while f & 1 == 0 && f != 0 {
                    f >>= 1;
                    s >>= 1;
                }
            }
        } else {
            sr = node(&sr, c);
        }
        f >>= 1;
        s >>= 1;
    }
    s == 0 && fr == *root1 && sr == *root2
}

/// A signed item the ledger holds.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "item", rename_all = "lowercase")]
pub enum Item {
    Record(SignedRecord),
    Profile(Signed<Profile>),
    Amendment(Signed<Amendment>),
    Succession(Signed<Succession>),
    Takeover(Signed<Takeover>),
}

impl Item {
    pub fn kind(&self) -> &'static str {
        match self {
            Item::Record(_) => "record",
            Item::Profile(_) => "profile",
            Item::Amendment(_) => "amendment",
            Item::Succession(_) => "succession",
            Item::Takeover(_) => "takeover",
        }
    }

    /// The key that signed it.
    pub fn signer(&self) -> &str {
        match self {
            Item::Record(s) => &s.record.public_key,
            Item::Profile(s) => &s.data.public_key,
            Item::Amendment(s) => &s.data.public_key,
            Item::Succession(s) => &s.data.old_key,
            Item::Takeover(s) => &s.data.recovery_key,
        }
    }

    /// Its own signature checks out against the key inside it.
    pub fn verify(&self) -> Result<(), String> {
        match self {
            Item::Record(s) => s.verify(),
            Item::Profile(s) => s.verify_with(&s.data.public_key),
            Item::Amendment(s) => s.verify_with(&s.data.public_key),
            Item::Succession(s) => s.verify_with(&s.data.old_key),
            Item::Takeover(s) => s.verify_with(&s.data.recovery_key),
        }
    }

    /// The bytes the leaf hashes: a label naming the kind, then the signed item's JSON (as
    /// `serde_json` writes it: struct fields in order, no spaces, so the same item always gives
    /// the same bytes).
    pub fn leaf_data(&self) -> Vec<u8> {
        let json = match self {
            Item::Record(s) => serde_json::to_vec(s),
            Item::Profile(s) => serde_json::to_vec(s),
            Item::Amendment(s) => serde_json::to_vec(s),
            Item::Succession(s) => serde_json::to_vec(s),
            Item::Takeover(s) => serde_json::to_vec(s),
        }
        .unwrap_or_default();
        let mut out = format!("rakkan-ledger-v1 {}\n", self.kind()).into_bytes();
        out.extend(json);
        out
    }

    pub fn leaf_hash(&self) -> Hash {
        leaf_hash(&self.leaf_data())
    }

    /// A short name for reports: "record 5f1c2a9e0b7d4431", "profile v4 of 1b00327d…".
    pub fn describe(&self) -> String {
        let k = |key: &str| key.get(..8).unwrap_or(key).to_string();
        match self {
            Item::Record(s) => format!("record {}", s.record.id),
            Item::Profile(s) => format!("profile v{} of {}…", s.data.version, k(&s.data.public_key)),
            Item::Amendment(s) => format!("amendment {} to record {}", s.data.number, s.data.record_id),
            Item::Succession(s) => format!("hand-over from {}… to {}…", k(&s.data.old_key), k(&s.data.new_key)),
            Item::Takeover(s) => format!("takeover by recovery key {}… to {}…", k(&s.data.recovery_key), k(&s.data.new_key)),
        }
    }
}

/// A signed tree head: the log's size, root and time, signed by the log's key. Its root is what
/// gets stamped (#32).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TreeHead {
    pub size: u64,
    /// Hex.
    pub root: String,
    /// RFC 3339, UTC.
    pub time: String,
    /// The log's public key (hex).
    pub log_key: String,
    /// Ed25519 over [`TreeHead::message`] (hex).
    pub signature: String,
}

impl TreeHead {
    fn message(size: u64, root: &str, time: &str, log_key: &str) -> Vec<u8> {
        format!("rakkan-tree-head-v1\n{size}\n{root}\n{time}\n{log_key}\n").into_bytes()
    }

    pub fn sign(size: u64, root: &Hash, key: &SigningKey) -> TreeHead {
        let time = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let (root, log_key) = (hex::encode(root), hex::encode(key.verifying_key().to_bytes()));
        let signature = hex::encode(key.sign(&Self::message(size, &root, &time, &log_key)).to_bytes());
        TreeHead { size, root, time, log_key, signature }
    }

    /// The signature checks out against `log_key` (the key the verifier trusts for this log).
    pub fn verify(&self, log_key: &str) -> Result<(), String> {
        if !self.log_key.eq_ignore_ascii_case(log_key) {
            return Err("the tree head was signed by another log".into());
        }
        let pk: [u8; 32] = hex::decode(log_key).ok().and_then(|v| v.try_into().ok()).ok_or("the log key is damaged")?;
        let vk = VerifyingKey::from_bytes(&pk).map_err(|_| "the log key is invalid")?;
        let sig: [u8; 64] = hex::decode(&self.signature).ok().and_then(|v| v.try_into().ok()).ok_or("the tree head's signature is damaged")?;
        vk.verify(&Self::message(self.size, &self.root, &self.time, &self.log_key), &Signature::from_bytes(&sig)).map_err(|_| "the tree head's signature does not match".to_string())
    }

    pub fn root_hash(&self) -> Option<Hash> {
        hex::decode(&self.root).ok()?.try_into().ok()
    }
}

/// Proof that an item is in the log: where, the path to the root, and the signed tree head.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    /// Which item (its kind and ID, for people; the leaf hash is what counts).
    pub item: String,
    pub leaf_index: u64,
    /// Hex.
    pub leaf_hash: String,
    /// Hex hashes, leaf to root.
    pub proof: Vec<String>,
    pub tree_head: TreeHead,
}

impl Receipt {
    /// Check the receipt for this item, against the log's public key: the item hashes to the
    /// leaf, the path leads to the tree head's root, and the log signed that head.
    pub fn verify(&self, item: &Item, log_key: &str) -> Result<(), String> {
        let leaf = item.leaf_hash();
        if hex::encode(leaf) != self.leaf_hash.to_ascii_lowercase() {
            return Err("this receipt is for another item".into());
        }
        self.tree_head.verify(log_key)?;
        let root = self.tree_head.root_hash().ok_or("the tree head's root is damaged")?;
        let proof: Vec<Hash> = self.proof.iter().map(|h| hex::decode(h).ok().and_then(|v| v.try_into().ok())).collect::<Option<_>>().ok_or("the receipt's proof is damaged")?;
        if verify_inclusion(self.leaf_index, self.tree_head.size, &leaf, &proof, &root) { Ok(()) } else { Err("the receipt's proof does not lead to the signed root".into()) }
    }
}

/// Check that an item existed by a Bitcoin block's time (#32): the item is leaf `leaf_index`
/// under a tree head the log signed (`proof`), and that head's root is what an OpenTimestamps
/// proof (`ots`) commits to in a block. `merkle_root_at(height)` gives a block's Merkle root and
/// time (from a block explorer or your own node). Returns (block height, block time in Unix
/// seconds).
pub fn check_dated(
    item: &Item,
    leaf_index: u64,
    proof: &[String],
    head: &TreeHead,
    ots: &[u8],
    log_key: &str,
    merkle_root_at: &mut dyn FnMut(u64) -> Result<(Hash, u64), String>,
) -> Result<(u64, u64), String> {
    head.verify(log_key)?;
    let root = head.root_hash().ok_or("the tree head's root is damaged")?;
    let proof: Vec<Hash> = proof.iter().map(|h| hex::decode(h).ok().and_then(|v| v.try_into().ok())).collect::<Option<_>>().ok_or("the proof is damaged")?;
    if !verify_inclusion(leaf_index, head.size, &item.leaf_hash(), &proof, &root) {
        return Err("the item isn't under the stamped tree head".into());
    }
    let f = crate::ots::OtsFile::read(ots)?;
    if f.digest != root {
        return Err("the OpenTimestamps proof is for another root".into());
    }
    f.verify_bitcoin(merkle_root_at)?.ok_or_else(|| "the stamp isn't confirmed in Bitcoin yet, or doesn't match the block".to_string())
}

/// The log itself, kept in a folder: `leaves.bin` (32 bytes per leaf, appended), `items/`
/// (each item's JSON, by leaf index), `head.json` (the latest signed tree head) and
/// `log-key.json` (the operator's signing key; on a real server it lives in a secret store).
pub struct Log {
    dir: PathBuf,
    key: SigningKey,
    leaves: Vec<Hash>,
}

#[derive(Serialize, Deserialize)]
struct LogKey {
    secret: String,
}

impl Log {
    /// Open the log in `dir`, creating it (and its key) the first time.
    pub fn open(dir: &Path) -> Result<Log, String> {
        std::fs::create_dir_all(dir.join("items")).map_err(|e| format!("can't open the log {}: {e}", dir.display()))?;
        let key_path = dir.join("log-key.json");
        let key = match std::fs::read_to_string(&key_path) {
            Ok(t) => {
                let k: LogKey = serde_json::from_str(&t).map_err(|e| format!("the log key is damaged: {e}"))?;
                let b: [u8; 32] = hex::decode(&k.secret).ok().and_then(|v| v.try_into().ok()).ok_or("the log key is damaged")?;
                SigningKey::from_bytes(&b)
            }
            Err(_) => {
                let k = SigningKey::generate(&mut rand_core::OsRng);
                let text = serde_json::to_string(&LogKey { secret: hex::encode(k.to_bytes()) }).map_err(|e| e.to_string())?;
                std::fs::write(&key_path, text).map_err(|e| format!("can't write the log key: {e}"))?;
                k
            }
        };
        let raw = std::fs::read(dir.join("leaves.bin")).unwrap_or_default();
        let leaves = raw.chunks_exact(32).filter_map(|c| c.try_into().ok()).collect();
        Ok(Log { dir: dir.to_path_buf(), key, leaves })
    }

    pub fn size(&self) -> u64 {
        self.leaves.len() as u64
    }

    pub fn public_key(&self) -> String {
        hex::encode(self.key.verifying_key().to_bytes())
    }

    pub fn index_of(&self, leaf: &Hash) -> Option<u64> {
        self.leaves.iter().position(|l| l == leaf).map(|i| i as u64)
    }

    /// Append an item (once: an item already in the log keeps its place). Its signature must
    /// check out. Returns its leaf index.
    pub fn append(&mut self, item: &Item) -> Result<u64, String> {
        item.verify().map_err(|e| format!("{}: {e}", item.describe()))?;
        let leaf = item.leaf_hash();
        if let Some(i) = self.index_of(&leaf) {
            return Ok(i);
        }
        let i = self.leaves.len() as u64;
        let text = serde_json::to_string(item).map_err(|e| e.to_string())?;
        std::fs::write(self.dir.join("items").join(format!("{i:012}.json")), text).map_err(|e| format!("can't write to the log: {e}"))?;
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join("leaves.bin")).map_err(|e| format!("can't write to the log: {e}"))?;
        f.write_all(&leaf).map_err(|e| format!("can't write to the log: {e}"))?;
        self.leaves.push(leaf);
        Ok(i)
    }

    /// Sign a tree head for the log as it stands, and keep it as the latest.
    pub fn sign_head(&self) -> Result<TreeHead, String> {
        let head = TreeHead::sign(self.size(), &root(&self.leaves), &self.key);
        std::fs::write(self.dir.join("head.json"), serde_json::to_string_pretty(&head).map_err(|e| e.to_string())?).map_err(|e| format!("can't write the tree head: {e}"))?;
        Ok(head)
    }

    /// The receipt for leaf `index` under `head` (which must cover it).
    pub fn receipt(&self, index: u64, head: &TreeHead, item: &Item) -> Result<Receipt, String> {
        let size = usize::try_from(head.size).map_err(|_| "tree too big")?;
        let leaves = self.leaves.get(..size).ok_or("the tree head is from another log")?;
        let i = usize::try_from(index).map_err(|_| "no such leaf")?;
        let leaf = leaves.get(i).ok_or("the item isn't under this tree head")?;
        Ok(Receipt { item: item.describe(), leaf_index: index, leaf_hash: hex::encode(leaf), proof: inclusion_proof(i, leaves).iter().map(hex::encode).collect(), tree_head: head.clone() })
    }

    /// The inclusion proof of leaf `index` in the tree of the first `size` leaves (hex).
    pub fn inclusion(&self, index: u64, size: u64) -> Option<Vec<String>> {
        let leaves = self.leaves.get(..usize::try_from(size).ok()?)?;
        let i = usize::try_from(index).ok()?;
        (i < leaves.len()).then(|| inclusion_proof(i, leaves).iter().map(hex::encode).collect())
    }

    /// The consistency proof from an earlier size to the log as it stands.
    pub fn consistency(&self, from: u64) -> Vec<String> {
        consistency_proof(usize::try_from(from).unwrap_or(usize::MAX), &self.leaves).iter().map(hex::encode).collect()
    }

    /// The item at a leaf index.
    pub fn item(&self, index: u64) -> Option<Item> {
        serde_json::from_str(&std::fs::read_to_string(self.dir.join("items").join(format!("{index:012}.json"))).ok()?).ok()
    }
}

impl Registry {
    /// Every signed item in this registry (records, profile versions, amendments, hand-overs,
    /// takeovers), for syncing to the public registry. Takeovers and hand-overs first is not
    /// needed: the ledger orders by arrival, and the stamp decides.
    pub fn signed_items(&self) -> Vec<Item> {
        let mut out = Vec::new();
        let mut keys: Vec<String> = Vec::new();
        for e in self.all() {
            let k = e.signed.record.public_key.clone();
            if !keys.contains(&k) {
                keys.push(k);
            }
            let amendments = self.amendments(&e.signed.record);
            // the record before its amendments: the registry needs it to check them
            out.push(Item::Record(e.signed));
            out.extend(amendments.into_iter().map(Item::Amendment));
        }
        // profile owners who haven't framed anything yet, from the profiles folder
        if let Ok(rd) = std::fs::read_dir(self.dir.join("profiles")) {
            for d in rd.filter_map(|e| e.ok()) {
                for p in read_dir_json::<Signed<Profile>>(&d.path()) {
                    if !keys.contains(&p.data.public_key) {
                        keys.push(p.data.public_key.clone());
                    }
                }
            }
        }
        for k in &keys {
            out.extend(self.profiles(k).into_iter().map(Item::Profile));
        }
        for s in read_dir_json::<Signed<Succession>>(&self.dir.join("successions")) {
            out.push(Item::Succession(s));
        }
        if let Ok(rd) = std::fs::read_dir(self.dir.join("takeovers")) {
            for d in rd.filter_map(|e| e.ok()) {
                out.extend(read_dir_json::<Signed<Takeover>>(&d.path()).into_iter().map(Item::Takeover));
            }
        }
        out.retain(|i| i.verify().is_ok());
        out
    }

    fn receipts_dir(&self) -> PathBuf {
        self.dir.join("receipts")
    }

    /// Keep a receipt from the public registry, after checking it for this item.
    pub fn keep_receipt(&self, item: &Item, receipt: &Receipt, log_key: &str) -> Result<(), String> {
        receipt.verify(item, log_key)?;
        let dir = self.receipts_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
        let path = dir.join(format!("{}.json", hex::encode(item.leaf_hash())));
        std::fs::write(&path, serde_json::to_string_pretty(receipt).map_err(|e| e.to_string())?).map_err(|e| format!("can't write {}: {e}", path.display()))
    }

    /// The receipt kept for an item, if it was synced.
    pub fn receipt_for(&self, item: &Item) -> Option<Receipt> {
        serde_json::from_str(&std::fs::read_to_string(self.receipts_dir().join(format!("{}.json", hex::encode(item.leaf_hash())))).ok()?).ok()
    }
}

fn read_dir_json<T: serde::de::DeserializeOwned>(dir: &Path) -> Vec<T> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.filter_map(|e| e.ok()).filter(|e| e.path().extension().is_some_and(|x| x == "json")).filter_map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaves(n: usize) -> Vec<Hash> {
        (0..n).map(|i| leaf_hash(format!("item {i}").as_bytes())).collect()
    }

    #[test]
    fn inclusion_proofs_check_for_every_leaf_and_size() {
        for n in 1..=33 {
            let l = leaves(n);
            let r = root(&l);
            for m in 0..n {
                let p = inclusion_proof(m, &l);
                assert!(verify_inclusion(m as u64, n as u64, &l[m], &p, &r), "n {n} m {m}");
                // a different leaf, index or root fails
                assert!(!verify_inclusion(m as u64, n as u64, &leaf_hash(b"other"), &p, &r));
                if n > 1 {
                    assert!(!verify_inclusion(((m + 1) % n) as u64, n as u64, &l[m], &p, &r), "n {n} m {m}");
                }
            }
        }
    }

    #[test]
    fn consistency_proofs_check_and_catch_rewrites() {
        for n in 1..=20 {
            let l = leaves(n);
            for m in 1..=n {
                let p = consistency_proof(m, &l);
                assert!(verify_consistency(m as u64, n as u64, &root(&l[..m]), &root(&l), &p), "m {m} n {n}");
                if m < n {
                    // rewrite one of the first m leaves: the old root no longer matches
                    let mut bad = l.clone();
                    bad[0] = leaf_hash(b"rewritten");
                    let pb = consistency_proof(m, &bad);
                    assert!(!verify_consistency(m as u64, n as u64, &root(&l[..m]), &root(&bad), &pb), "m {m} n {n}");
                }
            }
        }
    }

    #[test]
    fn rfc6962_known_root() {
        // the empty tree's root is SHA-256 of nothing
        assert_eq!(hex::encode(root(&[])), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        // one leaf: the leaf hash of the empty string (RFC 6962 test vector)
        assert_eq!(hex::encode(root(&[leaf_hash(b"")])), "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d");
    }
}
