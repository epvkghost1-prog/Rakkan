//! Recovery words, the recovery key and encrypted backups (#9).
//!
//! At setup Rakkan makes 24 recovery words (256 random bits) for the photographer to keep in a
//! password manager. Everything needed after a lost or stolen computer comes from them:
//! - the **recovery key**: an Ed25519 key whose public half goes into the photographer's profile
//!   and can never be replaced there. It outranks the daily key: it can hand every photo to a new
//!   key and revoke the old one from a date (a `Takeover`);
//! - the **backup key**, which encrypts the automatic registry backups;
//! - the **secret-mark key**: each photo's secret-mark seed comes from it and the photo's ID, so
//!   the words alone make the marks checkable again.
//!
//! Only the recovery key's public half, the backup key and the secret-mark key are kept on the
//! computer; the words themselves and the recovery key's secret half are not.

use crate::profile::Signed;
use crate::record::{KeyFile, Registry};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

/// The photographer's recovery words: 256 random bits written as 24 words.
pub struct Recovery {
    entropy: [u8; 32],
}

// never prints the secret
impl std::fmt::Debug for Recovery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Recovery(recovery key {}…)", self.recovery_public().get(..12).unwrap_or(""))
    }
}

impl Recovery {
    pub fn generate() -> Recovery {
        let mut entropy = [0u8; 32];
        rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut entropy);
        Recovery { entropy }
    }

    /// Read the 24 words back, forgiving capitals, extra spaces, line breaks and numbering
    /// ("1. ocean 2. lamp …").
    pub fn from_words(text: &str) -> Result<Recovery, String> {
        let words: Vec<String> = text.split(|c: char| c.is_whitespace() || c == ',').map(|w| w.trim_matches(|c: char| !c.is_alphabetic()).to_lowercase()).filter(|w| !w.is_empty()).collect();
        if words.len() != 24 {
            return Err(format!("the recovery words are 24 words; this has {}", words.len()));
        }
        let m = bip39::Mnemonic::parse_normalized(&words.join(" ")).map_err(|e| match e {
            bip39::Error::UnknownWord(i) => format!("word {} (“{}”) isn't one of the recovery words: check the spelling", i + 1, words.get(i).map_or("", |w| w.as_str())),
            bip39::Error::InvalidChecksum => "the words don't check out: one is probably wrong or out of order".to_string(),
            other => format!("these aren't valid recovery words ({other})"),
        })?;
        let e = m.to_entropy();
        let entropy: [u8; 32] = e.try_into().map_err(|_| "the recovery words must be 24 words long".to_string())?;
        Ok(Recovery { entropy })
    }

    /// The 24 words, separated by spaces.
    pub fn words(&self) -> Result<String, String> {
        Ok(bip39::Mnemonic::from_entropy(&self.entropy).map_err(|e| e.to_string())?.words().collect::<Vec<_>>().join(" "))
    }

    fn derive(&self, what: &str) -> [u8; 32] {
        let hk = hkdf::Hkdf::<Sha256>::new(Some(b"rakkan recovery v1"), &self.entropy);
        let mut out = [0u8; 32];
        // 32 bytes is far below HKDF-SHA256's limit (8160 bytes), so this can't fail
        if hk.expand(what.as_bytes(), &mut out).is_err() {
            out = [0u8; 32];
        }
        out
    }

    /// The recovery key (Ed25519).
    pub fn recovery_key(&self) -> SigningKey {
        SigningKey::from_bytes(&self.derive("recovery key"))
    }

    pub fn recovery_public(&self) -> String {
        hex::encode(self.recovery_key().verifying_key().to_bytes())
    }

    /// A key file that signs as the recovery key (to sign takeovers with `Signed::sign`).
    pub fn recovery_signer(&self) -> KeyFile {
        let sk = self.recovery_key();
        KeyFile {
            name: String::new(),
            contact: String::new(),
            secret: hex::encode(sk.to_bytes()),
            public: hex::encode(sk.verifying_key().to_bytes()),
            recovery_public: None,
            mark_key: None,
            backup_key: None,
            store: None,
            store_service: None,
            store_account: None,
        }
    }

    pub fn backup_key(&self) -> [u8; 32] {
        self.derive("backup key")
    }

    pub fn mark_key(&self) -> [u8; 32] {
        self.derive("secret mark key")
    }

    /// Put the derived keys into a key file (the words and the recovery secret stay out).
    pub fn attach_to(&self, key: &mut KeyFile) {
        key.recovery_public = Some(self.recovery_public());
        key.mark_key = Some(hex::encode(self.mark_key()));
        key.backup_key = Some(hex::encode(self.backup_key()));
    }
}

/// A photo's secret-mark seed from the secret-mark key and its record ID (#9).
pub fn seed_for(mark_key: &[u8; 32], record_id: &str) -> u64 {
    let hk = hkdf::Hkdf::<Sha256>::new(Some(b"rakkan secret mark v1"), mark_key);
    let mut out = [0u8; 8];
    if hk.expand(record_id.trim().to_ascii_lowercase().as_bytes(), &mut out).is_err() {
        return 0;
    }
    u64::from_le_bytes(out)
}

/// The recovery key handing every key that registered it to a new key, and revoking them from
/// a date (#9). Signed by the recovery key. Changes the old keys sign after `from` are ignored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Takeover {
    pub recovery_key: String,
    pub new_key: String,
    /// The old keys are revoked from this time (RFC 3339), e.g. when the laptop was stolen.
    pub from: String,
    /// When the takeover was signed.
    pub at: String,
}

fn short(key: &str) -> String {
    key.chars().filter(char::is_ascii_hexdigit).take(32).collect()
}

impl Registry {
    pub(crate) fn takeovers_dir(&self, recovery_key: &str) -> PathBuf {
        self.dir.join("takeovers").join(short(recovery_key))
    }

    /// The recovery key registered for `key`: from the first profile version that names one.
    /// Later versions can't replace it, so a stolen daily key can't swap in its own.
    pub fn recovery_key_for(&self, key: &str) -> Option<String> {
        self.profiles(key).into_iter().find_map(|p| p.data.recovery_key.clone())
    }

    /// Valid takeovers signed by a recovery key, oldest first.
    pub fn takeovers(&self, recovery_key: &str) -> Vec<Takeover> {
        let Ok(rd) = std::fs::read_dir(self.takeovers_dir(recovery_key)) else { return Vec::new() };
        let mut v: Vec<Takeover> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| serde_json::from_str::<Signed<Takeover>>(&std::fs::read_to_string(e.path()).ok()?).ok())
            .filter(|t| t.data.recovery_key == recovery_key && t.verify_with(recovery_key).is_ok())
            .map(|t| t.data)
            .collect();
        v.sort_by(|a, b| a.at.cmp(&b.at));
        v
    }

    /// Sign and store a takeover with the recovery words: every key that registered this
    /// recovery key goes to `new_key`, the old ones revoked from `from`.
    pub fn take_over(&self, words: &Recovery, new_key: &str, from: &str) -> Result<Signed<Takeover>, String> {
        chrono::DateTime::parse_from_rfc3339(from).map_err(|_| format!("“{from}” isn't a date and time Rakkan understands"))?;
        let at = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        let t = Takeover { recovery_key: words.recovery_public(), new_key: new_key.into(), from: from.into(), at: at.clone() };
        let s = Signed::sign(t, &words.recovery_signer())?;
        let dir = self.takeovers_dir(&s.data.recovery_key);
        std::fs::create_dir_all(&dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
        let file = dir.join(format!("{}-{}.json", at.replace([':', '+'], "-"), short(new_key).get(..8).unwrap_or("")));
        std::fs::write(&file, serde_json::to_string_pretty(&s).map_err(|e| e.to_string())?).map_err(|e| format!("can't write {}: {e}", file.display()))?;
        Ok(s)
    }
}

/// Set up recovery for a key: attach the derived keys to the key file and register the recovery
/// key in a new profile version. Returns the words to show the photographer, once.
pub fn set_up(key_path: &Path, reg: &Registry) -> Result<String, String> {
    let words = Recovery::generate();
    set_up_with(key_path, reg, &words)?;
    words.words()
}

/// [`set_up`] with words already made and shown (the app applies them only after the
/// photographer has confirmed saving them).
pub fn set_up_with(key_path: &Path, reg: &Registry, words: &Recovery) -> Result<(), String> {
    let mut key = KeyFile::load(key_path)?;
    if let Some(r) = reg.recovery_key_for(&key.public) {
        if key.recovery_public.as_deref() == Some(r.as_str()) {
            return Err("recovery words are already set up for this key".into());
        }
        return Err("this key already has a recovery key registered: use the words you made then".into());
    }
    let mut p = reg.latest_profile(&key.public).unwrap_or_else(|| crate::profile::Profile::from_key(&key));
    p.recovery_key = Some(words.recovery_public());
    words.attach_to(&mut key);
    // the profile first: if it fails, the key file is unchanged
    reg.update_profile(&key, p)?;
    key.save(key_path)?;
    reg.set_mark_key(key.mark_key());
    Ok(())
}

/// Where backups go unless the photographer chooses: iCloud Drive on a Mac when it's there (off
/// the computer), else Documents.
pub fn default_backup_dir() -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let icloud = home.join("Library/Mobile Documents/com~apple~CloudDocs");
    let base = if icloud.is_dir() { icloud } else { home.join("Documents") };
    base.join("Rakkan backups")
}

/// Backups, since 0.10.2 (#40): a small **manifest** per backup (`rakkan-backup-<time>.fbk`:
/// the key file, the registry's small files, and a list of its big files with their hashes and
/// which pack holds each) and **packs** (`rakkan-pack-<time>-<n>.fpk`: the big files, i.e. the
/// photos' entries with their fingerprints). A pack is never changed once written, so a backup
/// only writes the entries that are new since the last one, instead of the whole registry every
/// time. Both are compressed and locked with the backup key from the recovery words. A restore
/// needs one manifest and the packs it names, from the same folder. Backups in the first format
/// (one file holding everything) still restore.
const MAGIC: &[u8] = b"RAKKAN-BACKUP-1\n";
const MAGIC2: &[u8] = b"RAKKAN-BACKUP-2\n";
const PACK_MAGIC: &[u8] = b"RAKKAN-PACK-1\n";
/// Files at least this big go into packs; smaller ones travel in every manifest.
const INLINE_BELOW: u64 = 16 * 1024;
/// A pack is closed once it holds this much (before compression), which bounds memory.
const PACK_BYTES: usize = 48 * 1024 * 1024;
/// The most a manifest or pack may unpack to.
const MAX_UNPACKED: u64 = 2_000_000_000;

/// What a first-format backup holds: the key file and every file of the registry, by relative path.
#[derive(Serialize, Deserialize)]
struct Bundle {
    made_at: String,
    key_file: String,
    files: Vec<(String, String)>,
}

/// A manifest: the key file, the small files, and where the big ones are.
#[derive(Serialize, Deserialize)]
struct Manifest {
    made_at: String,
    key_file: String,
    files: Vec<(String, String)>,
    packed: Vec<Packed>,
}

/// A big file: its path in the registry, the SHA-256 of its text, and the pack that holds it.
#[derive(Clone, Serialize, Deserialize)]
struct Packed {
    path: String,
    sha256: String,
    pack: String,
}

/// Four bytes that tell which backup key a file is locked with, without giving anything away:
/// after new recovery words, the old words' packs can be told apart from the new ones.
fn key_id(bk: &[u8; 32]) -> [u8; 4] {
    let mut h = Sha256::new();
    h.update(b"rakkan backup key id");
    h.update(bk);
    let d = h.finalize();
    [d[0], d[1], d[2], d[3]]
}

/// Compress and lock: magic, key id, nonce, sealed bytes.
fn seal(magic: &[u8], bk: &[u8; 32], plain: &[u8]) -> Result<Vec<u8>, String> {
    let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(plain).map_err(|e| e.to_string())?;
    let packed = z.finish().map_err(|e| e.to_string())?;
    let mut nonce = [0u8; 12];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut nonce);
    let sealed = ChaCha20Poly1305::new(bk.into()).encrypt(Nonce::from_slice(&nonce), packed.as_slice()).map_err(|_| "couldn't encrypt the backup".to_string())?;
    let mut out = magic.to_vec();
    out.extend_from_slice(&key_id(bk));
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// Unlock and unpack what `seal` made (`with_id`: the format has the key id; the first didn't).
fn unseal(rest: &[u8], with_id: bool, bk: &[u8; 32]) -> Result<Vec<u8>, String> {
    let rest = if with_id { rest.get(4..).ok_or("the backup is cut short")? } else { rest };
    let (nonce, sealed) = (rest.get(..12).ok_or("the backup is cut short")?, rest.get(12..).ok_or("the backup is cut short")?);
    let packed =
        ChaCha20Poly1305::new(bk.into()).decrypt(Nonce::from_slice(nonce), sealed).map_err(|_| "these recovery words don't open this backup (other words, or the file is damaged)".to_string())?;
    let mut out = Vec::new();
    flate2::read::DeflateDecoder::new(packed.as_slice()).take(MAX_UNPACKED).read_to_end(&mut out).map_err(|e| format!("the backup is damaged: {e}"))?;
    Ok(out)
}

fn write_whole(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, bytes).map_err(|e| format!("can't write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("can't write {}: {e}", path.display()))
}

/// Every `.json` file under the registry: (relative path, full path, size).
fn collect(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf, u64)>, depth: usize) -> Result<(), String> {
    if depth > 8 {
        return Ok(());
    }
    let rd = std::fs::read_dir(dir).map_err(|e| format!("can't read {}: {e}", dir.display()))?;
    for e in rd.filter_map(|e| e.ok()) {
        let p = e.path();
        if p.is_dir() {
            collect(&p, base, out, depth + 1)?;
        } else if p.extension().is_some_and(|x| x == "json") {
            let rel = p.strip_prefix(base).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            out.push((rel, p, size));
        }
    }
    Ok(())
}

/// The files in `dir` whose names start and end so, sorted (oldest first: the names carry the time).
fn named(dir: &Path, prefix: &str, suffix: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(prefix) && n.to_string_lossy().ends_with(suffix))).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// The first `n` bytes of a file.
fn head(path: &Path, n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    let got = std::fs::File::open(path).and_then(|mut f| f.read(&mut buf)).unwrap_or(0);
    buf.truncate(got);
    buf
}

/// A second-format manifest, if this file is one and this key opens it.
fn read_manifest(path: &Path, bk: &[u8; 32]) -> Option<Manifest> {
    let data = std::fs::read(path).ok()?;
    serde_json::from_slice(&unseal(data.strip_prefix(MAGIC2)?, true, bk).ok()?).ok()
}

/// Write an encrypted backup of the key file and the registry into `dest`, keeping the newest
/// `keep` backups there (and the packs they need). Returns the new backup's manifest.
pub fn back_up(key_path: &Path, reg_dir: &Path, dest: &Path, keep: usize) -> Result<PathBuf, String> {
    let key = KeyFile::load(key_path)?;
    let bk = key.backup_key().ok_or("make your recovery words first: backups are locked with them")?;
    let mut found = Vec::new();
    if reg_dir.exists() {
        collect(reg_dir, reg_dir, &mut found, 0)?;
    }
    found.sort();
    std::fs::create_dir_all(dest).map_err(|e| format!("can't create {}: {e}", dest.display()))?;
    // what the newest backup this key can open already holds, pack by pack
    let before: std::collections::HashMap<String, Packed> = named(dest, "rakkan-backup-", ".fbk")
        .iter()
        .rev()
        .find_map(|p| read_manifest(p, &bk))
        .map(|m| m.packed.into_iter().filter(|f| dest.join(&f.pack).is_file()).map(|f| (f.path.clone(), f)).collect())
        .unwrap_or_default();
    let made_at = chrono::Local::now();
    let stamp = made_at.format("%Y-%m-%d-%H%M%S").to_string();
    let (mut files, mut packed) = (Vec::new(), Vec::new());
    // the pack being filled, and how many this backup has written
    let (mut pack, mut pack_bytes, mut n_packs) = (Vec::<(String, String)>::new(), 0usize, 0usize);
    let close = |pack: &mut Vec<(String, String)>, packed: &mut Vec<Packed>, n_packs: &mut usize| -> Result<(), String> {
        if pack.is_empty() {
            return Ok(());
        }
        // a name no pack has yet (two backups in one second, or an earlier interrupted one)
        let name = loop {
            *n_packs += 1;
            let name = format!("rakkan-pack-{stamp}-{:03}.fpk", *n_packs);
            if !dest.join(&name).exists() {
                break name;
            }
        };
        let json = serde_json::to_vec(&*pack).map_err(|e| e.to_string())?;
        write_whole(&dest.join(&name), &seal(PACK_MAGIC, &bk, &json)?)?;
        for (path, text) in pack.drain(..) {
            packed.push(Packed { path, sha256: hex::encode(Sha256::digest(text.as_bytes())), pack: name.clone() });
        }
        Ok(())
    };
    for (rel, path, size) in found {
        let text = std::fs::read_to_string(&path).map_err(|e| format!("can't read {}: {e}", path.display()))?;
        if size < INLINE_BELOW {
            files.push((rel, text));
            continue;
        }
        let hash = hex::encode(Sha256::digest(text.as_bytes()));
        match before.get(&rel) {
            // unchanged since a backup that is still here: point at that pack
            Some(old) if old.sha256 == hash => packed.push(old.clone()),
            _ => {
                pack_bytes += text.len();
                pack.push((rel, text));
                if pack_bytes >= PACK_BYTES {
                    close(&mut pack, &mut packed, &mut n_packs)?;
                    pack_bytes = 0;
                }
            }
        }
    }
    close(&mut pack, &mut packed, &mut n_packs)?;
    packed.sort_by(|a, b| a.path.cmp(&b.path));
    // the whole key, secrets included, even when it is kept in the password store
    let manifest = Manifest { made_at: made_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, false), key_file: serde_json::to_string_pretty(&key.plain()).map_err(|e| e.to_string())?, files, packed };
    let path = dest.join(format!("rakkan-backup-{stamp}.fbk"));
    write_whole(&path, &seal(MAGIC2, &bk, &serde_json::to_vec(&manifest).map_err(|e| e.to_string())?)?)?;
    prune(dest, keep, &bk);
    Ok(path)
}

/// Write a backup in the first format (one file holding everything), as Rakkan did up to 0.10.1.
/// Only for tests of restoring such backups.
#[doc(hidden)]
pub fn back_up_first_format(key_path: &Path, reg_dir: &Path, dest: &Path) -> Result<PathBuf, String> {
    let key = KeyFile::load(key_path)?;
    let bk = key.backup_key().ok_or("make your recovery words first: backups are locked with them")?;
    let mut found = Vec::new();
    collect(reg_dir, reg_dir, &mut found, 0)?;
    found.sort();
    let files = found.into_iter().map(|(rel, p, _)| std::fs::read_to_string(&p).map(|t| (rel, t)).map_err(|e| e.to_string())).collect::<Result<Vec<_>, _>>()?;
    let made_at = chrono::Local::now();
    let bundle = Bundle { made_at: made_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, false), key_file: serde_json::to_string_pretty(&key.plain()).map_err(|e| e.to_string())?, files };
    // the first format: magic, nonce, sealed bytes (no key id)
    let sealed = seal(MAGIC, &bk, &serde_json::to_vec(&bundle).map_err(|e| e.to_string())?)?;
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(sealed.get(MAGIC.len() + 4..).unwrap_or_default());
    std::fs::create_dir_all(dest).map_err(|e| format!("can't create {}: {e}", dest.display()))?;
    let path = dest.join(format!("rakkan-backup-{}.fbk", made_at.format("%Y-%m-%d-%H%M%S")));
    write_whole(&path, &out)?;
    Ok(path)
}

/// Keep the newest `keep` backups and the packs they need; delete the rest.
///
/// A pack is needed when a kept manifest names it. A kept manifest this key can't open (older
/// recovery words) keeps every pack locked with its key, since what it names can't be read.
fn prune(dest: &Path, keep: usize, bk: &[u8; 32]) {
    let mut manifests = named(dest, "rakkan-backup-", ".fbk");
    while manifests.len() > keep.max(1) {
        let _ = std::fs::remove_file(manifests.remove(0));
    }
    let mut needed: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut whole_keys: Vec<Vec<u8>> = Vec::new();
    for m in &manifests {
        match read_manifest(m, bk) {
            Some(man) => needed.extend(man.packed.into_iter().map(|f| f.pack)),
            None => {
                let h = head(m, MAGIC2.len() + 4);
                if let Some(id) = h.strip_prefix(MAGIC2) {
                    whole_keys.push(id.to_vec());
                }
            }
        }
    }
    for p in named(dest, "rakkan-pack-", ".fpk") {
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let h = head(&p, PACK_MAGIC.len() + 4);
        let id = h.strip_prefix(PACK_MAGIC).map(<[u8]>::to_vec);
        // not a pack Rakkan wrote: leave it alone
        let Some(id) = id else { continue };
        if !needed.contains(&name) && !whole_keys.contains(&id) {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// The newest backup in a folder.
pub fn latest_backup(dir: &Path) -> Option<PathBuf> {
    named(dir, "rakkan-backup-", ".fbk").pop()
}

/// What a restore brought back.
pub struct Restored {
    pub key: KeyFile,
    pub files: usize,
    pub made_at: String,
}

impl std::fmt::Debug for Restored {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Restored({} files from a backup made {}, key {}…)", self.files, self.made_at, self.key.public.get(..12).unwrap_or(""))
    }
}

/// Restore a backup with the recovery words: the key file into `key_path` and the registry
/// files into `reg_dir`. Refuses to overwrite an existing key.
pub fn restore(words: &Recovery, backup: &Path, key_path: &Path, reg_dir: &Path) -> Result<Restored, String> {
    if key_path.exists() {
        return Err(format!("there is already a key at {}: restore into an empty data folder", key_path.display()));
    }
    let data = std::fs::read(backup).map_err(|e| format!("can't read {}: {e}", backup.display()))?;
    let bk = words.backup_key();
    // either format: the first holds everything, the second names the packs that hold the big files
    let manifest: Manifest = if let Some(rest) = data.strip_prefix(MAGIC) {
        let b: Bundle = serde_json::from_slice(&unseal(rest, false, &bk)?).map_err(|e| format!("the backup is damaged: {e}"))?;
        Manifest { made_at: b.made_at, key_file: b.key_file, files: b.files, packed: Vec::new() }
    } else if let Some(rest) = data.strip_prefix(MAGIC2) {
        serde_json::from_slice(&unseal(rest, true, &bk)?).map_err(|e| format!("the backup is damaged: {e}"))?
    } else {
        return Err(format!("{} isn't a Rakkan backup", backup.display()));
    };
    let key: KeyFile = serde_json::from_str(&manifest.key_file).map_err(|e| format!("the key in the backup is damaged: {e}"))?;
    if key.recovery_public.as_deref() != Some(words.recovery_public().as_str()) {
        return Err("this backup belongs to other recovery words".into());
    }
    let safe = |rel: &str| -> Result<PathBuf, String> {
        let p = Path::new(rel);
        if rel.is_empty() || p.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(format!("the backup holds a path Rakkan won't write: {rel}"));
        }
        Ok(reg_dir.join(p))
    };
    let put = |dest: &Path, text: &str| -> Result<(), String> {
        if let Some(d) = dest.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("can't create {}: {e}", d.display()))?;
        }
        std::fs::write(dest, text).map_err(|e| format!("can't write {}: {e}", dest.display()))
    };
    // check everything that can be checked before writing anything: the paths, and that every
    // pack is there (a cloud folder may not have downloaded them all yet)
    for (rel, _) in &manifest.files {
        safe(rel)?;
    }
    let dir = backup.parent().unwrap_or(Path::new("."));
    let mut by_pack: std::collections::BTreeMap<&str, Vec<&Packed>> = std::collections::BTreeMap::new();
    for f in &manifest.packed {
        safe(&f.path)?;
        if f.pack.contains(['/', '\\']) || !f.pack.starts_with("rakkan-pack-") {
            return Err(format!("the backup names a pack Rakkan won't read: {}", f.pack));
        }
        by_pack.entry(f.pack.as_str()).or_default().push(f);
    }
    let missing: Vec<&str> = by_pack.keys().copied().filter(|p| !dir.join(p).is_file()).collect();
    if !missing.is_empty() {
        return Err(format!(
            "this backup needs {} more file(s) from the same folder that aren't there: {}. If the folder is in a cloud drive, let it finish downloading, then try again",
            missing.len(),
            missing.join(", ")
        ));
    }
    for (rel, text) in &manifest.files {
        put(&safe(rel)?, text)?;
    }
    for (pack, wanted) in &by_pack {
        let data = std::fs::read(dir.join(pack)).map_err(|e| format!("can't read {pack}: {e}"))?;
        let rest = data.strip_prefix(PACK_MAGIC).ok_or_else(|| format!("{pack} isn't a Rakkan backup pack"))?;
        let held: Vec<(String, String)> = serde_json::from_slice(&unseal(rest, true, &bk).map_err(|e| format!("{pack}: {e}"))?).map_err(|e| format!("{pack} is damaged: {e}"))?;
        let held: std::collections::HashMap<&str, &str> = held.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
        for f in wanted {
            let text = held.get(f.path.as_str()).ok_or_else(|| format!("{pack} doesn't hold {}", f.path))?;
            if hex::encode(Sha256::digest(text.as_bytes())) != f.sha256.to_ascii_lowercase() {
                return Err(format!("{pack} holds a different {} from the one this backup recorded", f.path));
            }
            put(&safe(&f.path)?, text)?;
        }
    }
    key.save(key_path)?;
    Ok(Restored { key, files: manifest.files.len() + manifest.packed.len(), made_at: manifest.made_at })
}

/// Without a backup: a new daily key, set up with the same words, that takes over every key
/// that registered them (revoked from `from`). The registry starts empty here; photos framed
/// before keep verifying wherever their records are (their metadata, other registries).
pub fn start_over(words: &Recovery, name: &str, contact: &str, key_path: &Path, reg: &Registry, from: &str) -> Result<KeyFile, String> {
    if key_path.exists() {
        return Err(format!("there is already a key at {}", key_path.display()));
    }
    let mut key = KeyFile::generate(name, contact);
    words.attach_to(&mut key);
    let p = crate::profile::Profile { recovery_key: Some(words.recovery_public()), ..crate::profile::Profile::from_key(&key) };
    p.validate()?;
    // the new key fully in place first, so nothing is ever handed to a key that wasn't saved
    key.save(key_path)?;
    reg.update_profile(&key, p)?;
    reg.take_over(words, &key.public, from)?;
    Ok(key)
}

/// Revoke the current daily key (lost or stolen) from `from`: a new daily key, set up with the
/// same words, takes over. The old key file is kept beside it, renamed.
pub fn revoke_and_replace(words: &Recovery, key_path: &Path, reg: &Registry, from: &str) -> Result<(KeyFile, PathBuf), String> {
    let old = KeyFile::load(key_path)?;
    let registered = reg.recovery_key_for(&old.public);
    if registered.as_deref() != Some(words.recovery_public().as_str()) {
        return Err("these recovery words aren't the ones registered for this key".into());
    }
    let profile = reg.latest_profile(&old.public).unwrap_or_else(|| crate::profile::Profile::from_key(&old));
    let mut new = KeyFile::generate(&profile.name, &profile.contact);
    words.attach_to(&mut new);
    // the new key fully in place first, so nothing is ever handed to a key that wasn't saved
    let kept = key_path.with_file_name(format!("rakkan-key-revoked-{}.json", chrono::Local::now().format("%Y-%m-%d-%H%M%S")));
    std::fs::copy(key_path, &kept).map_err(|e| format!("couldn't keep the old key: {e}"))?;
    new.store = old.store.clone();
    new.save(key_path)?;
    reg.update_profile(&new, crate::profile::Profile { recovery_key: Some(words.recovery_public()), ..profile })?;
    reg.take_over(words, &new.public, from)?;
    reg.set_mark_key(new.mark_key());
    Ok((new, kept))
}

#[cfg(test)]
mod tests {
    /// Known answers: the derivation labels must never change, or every photographer's recovery
    /// words, backups and secret marks would stop working.
    #[test]
    fn derivations_are_unchanged() {
        let r = super::Recovery { entropy: [1; 32] };
        assert_eq!(hex::encode(r.backup_key()), "11ef913e78b31a12a8bd85991bdc40ffe3b769aed006985ac227f16e2222ebfc");
        assert_eq!(super::seed_for(&[7; 32], "0123456789abcdef"), 4773206876005136297);
        assert_eq!(hex::encode(super::key_id(&[9; 32])), "51e8d3ae");
    }

    use super::*;

    #[test]
    fn words_round_trip_and_forgive_formatting() {
        let r = Recovery::generate();
        let w = r.words().unwrap();
        assert_eq!(w.split(' ').count(), 24);
        let numbered: String = w.split(' ').enumerate().map(|(i, x)| format!("{}. {}\n", i + 1, x.to_uppercase())).collect();
        let back = Recovery::from_words(&numbered).unwrap();
        assert_eq!(back.recovery_public(), r.recovery_public());
        assert_eq!(back.mark_key(), r.mark_key());
        assert_ne!(r.mark_key(), r.backup_key());
        // a wrong word, a missing word, a swapped pair
        let mut v: Vec<&str> = w.split(' ').collect();
        assert!(Recovery::from_words(&v[..23].join(" ")).unwrap_err().contains("24"));
        v.swap(0, 1);
        if v[0] != v[1] {
            assert!(Recovery::from_words(&v.join(" ")).is_err());
        }
        let mut bad: Vec<String> = w.split(' ').map(String::from).collect();
        bad[5] = "frobnicate".into();
        assert!(Recovery::from_words(&bad.join(" ")).unwrap_err().contains("word 6"));
        // seeds depend on the key and the record ID
        let k = r.mark_key();
        assert_eq!(seed_for(&k, "00AB"), seed_for(&k, "00ab"));
        assert_ne!(seed_for(&k, "00ab"), seed_for(&k, "00ac"));
    }
}
