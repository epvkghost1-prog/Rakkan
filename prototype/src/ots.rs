//! OpenTimestamps (#32): proof that the ledger's root existed by a Bitcoin block's time.
//!
//! The registry stamps its signed tree heads: it sends the root (32 bytes) to the public
//! OpenTimestamps calendars, which aggregate many such hashes into one Bitcoin transaction a few
//! times a day. The calendar's answer is a *timestamp*: a list of hash operations (append bytes,
//! prepend bytes, SHA-256) leading from the root to a commitment, and a *pending* attestation
//! naming the calendar. Once the transaction is in a block, the calendar can *upgrade* the
//! commitment: more operations, ending in the block's Merkle root and a *Bitcoin* attestation
//! with its height. Anyone then checks the proof by replaying the operations and comparing the
//! result with that block's Merkle root; the block's time is the date. No wallet, no fee.
//!
//! This module reads and writes the standard `.ots` format (the one the reference client uses),
//! replays operations, and checks Bitcoin attestations against a block header source. Talking
//! to calendars and to a block explorer is in [`net`] (needs the `sync` feature).

use sha2::{Digest, Sha256};

/// The magic bytes at the start of an `.ots` file.
pub const MAGIC: &[u8] = b"\x00OpenTimestamps\x00\x00Proof\x00\xbf\x89\xe2\xe8\x84\xe8\x92\x94";
const PENDING: [u8; 8] = [0x83, 0xdf, 0xe3, 0x0d, 0x2e, 0xf9, 0x0c, 0x8e];
const BITCOIN: [u8; 8] = [0x05, 0x88, 0x96, 0x0d, 0x73, 0xd7, 0x19, 0x01];
/// Limits against hostile input: nesting depth, bytes per argument, message length.
const MAX_DEPTH: usize = 256;
const MAX_ARG: usize = 4096;
const MAX_MSG: usize = 4096;

/// An operation on the message.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Op {
    Sha256,
    Sha1,
    Ripemd160,
    Append(Vec<u8>),
    Prepend(Vec<u8>),
    Reverse,
    Hexlify,
    /// Operations Rakkan doesn't evaluate (Keccak): kept so the file can be read and rewritten,
    /// but a path through them can't be checked.
    Other(u8),
}

impl Op {
    fn tag(&self) -> u8 {
        match self {
            Op::Sha256 => 0x08,
            Op::Sha1 => 0x02,
            Op::Ripemd160 => 0x03,
            Op::Append(_) => 0xf0,
            Op::Prepend(_) => 0xf1,
            Op::Reverse => 0xf2,
            Op::Hexlify => 0xf3,
            Op::Other(t) => *t,
        }
    }

    /// The message after this operation (None for an operation Rakkan can't evaluate, or a
    /// message that would grow too long).
    pub fn apply(&self, msg: &[u8]) -> Option<Vec<u8>> {
        let out = match self {
            Op::Sha256 => Sha256::digest(msg).to_vec(),
            Op::Sha1 => sha1::Sha1::digest(msg).to_vec(),
            Op::Ripemd160 => ripemd::Ripemd160::digest(msg).to_vec(),
            Op::Append(a) => [msg, a.as_slice()].concat(),
            Op::Prepend(p) => [p.as_slice(), msg].concat(),
            Op::Reverse => msg.iter().rev().copied().collect(),
            Op::Hexlify => hex::encode(msg).into_bytes(),
            Op::Other(_) => return None,
        };
        (out.len() <= MAX_MSG).then_some(out)
    }
}

/// An attestation: where the timestamp ends.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Attestation {
    /// Waiting for the calendar at this URL to put it in a Bitcoin block.
    Pending(String),
    /// In the Bitcoin block at this height: the message here is that block's Merkle root.
    Bitcoin(u64),
    Unknown([u8; 8], Vec<u8>),
}

/// A timestamp: the message at this point, the attestations on it, and the operations leading
/// on from it (each to its own timestamp).
#[derive(Clone, Debug, PartialEq)]
pub struct Timestamp {
    pub msg: Vec<u8>,
    pub attestations: Vec<Attestation>,
    pub ops: Vec<(Op, Timestamp)>,
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> Result<u8, String> {
        let v = *self.b.get(self.pos).ok_or("the timestamp ends early")?;
        self.pos += 1;
        Ok(v)
    }
    fn bytes(&mut self, n: usize) -> Result<&[u8], String> {
        let end = self.pos.checked_add(n).ok_or("the timestamp is damaged")?;
        let s = self.b.get(self.pos..end).ok_or("the timestamp ends early")?;
        self.pos = end;
        Ok(s)
    }
    fn varuint(&mut self) -> Result<u64, String> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err("a number in the timestamp is too long".into())
    }
    fn varbytes(&mut self, max: usize) -> Result<Vec<u8>, String> {
        let n = usize::try_from(self.varuint()?).map_err(|_| "the timestamp is damaged")?;
        if n > max {
            return Err("a field in the timestamp is too long".into());
        }
        Ok(self.bytes(n)?.to_vec())
    }
}

fn put_varuint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn put_varbytes(out: &mut Vec<u8>, b: &[u8]) {
    put_varuint(out, b.len() as u64);
    out.extend_from_slice(b);
}

impl Attestation {
    fn read(r: &mut Reader) -> Result<Attestation, String> {
        let tag: [u8; 8] = r.bytes(8)?.try_into().map_err(|_| "the timestamp is damaged")?;
        let payload = r.varbytes(8192)?;
        let mut p = Reader { b: &payload, pos: 0 };
        Ok(match tag {
            PENDING => Attestation::Pending(String::from_utf8(p.varbytes(1000)?).map_err(|_| "a calendar address isn't text")?),
            BITCOIN => Attestation::Bitcoin(p.varuint()?),
            t => Attestation::Unknown(t, payload),
        })
    }

    fn write(&self, out: &mut Vec<u8>) {
        let (tag, payload) = match self {
            Attestation::Pending(uri) => {
                let mut p = Vec::new();
                put_varbytes(&mut p, uri.as_bytes());
                (PENDING, p)
            }
            Attestation::Bitcoin(h) => {
                let mut p = Vec::new();
                put_varuint(&mut p, *h);
                (BITCOIN, p)
            }
            Attestation::Unknown(t, p) => (*t, p.clone()),
        };
        out.extend_from_slice(&tag);
        put_varbytes(out, &payload);
    }
}

fn read_op(r: &mut Reader, tag: u8) -> Result<Op, String> {
    Ok(match tag {
        0x08 => Op::Sha256,
        0x02 => Op::Sha1,
        0x03 => Op::Ripemd160,
        0xf0 => Op::Append(r.varbytes(MAX_ARG)?),
        0xf1 => Op::Prepend(r.varbytes(MAX_ARG)?),
        0xf2 => Op::Reverse,
        0xf3 => Op::Hexlify,
        0x67 => Op::Other(tag),
        t => return Err(format!("unknown operation {t:#04x} in the timestamp")),
    })
}

impl Timestamp {
    /// Read a timestamp (the format after an `.ots` file's header, and what calendars send)
    /// for this starting message.
    pub fn read(bytes: &[u8], msg: &[u8]) -> Result<Timestamp, String> {
        let mut r = Reader { b: bytes, pos: 0 };
        let t = Self::read_from(&mut r, msg.to_vec(), 0)?;
        if r.pos != bytes.len() {
            return Err("extra bytes after the timestamp".into());
        }
        Ok(t)
    }

    fn read_from(r: &mut Reader, msg: Vec<u8>, depth: usize) -> Result<Timestamp, String> {
        if depth > MAX_DEPTH {
            return Err("the timestamp is nested too deeply".into());
        }
        let mut t = Timestamp { msg, attestations: Vec::new(), ops: Vec::new() };
        let one = |r: &mut Reader, tag: u8, t: &mut Timestamp| -> Result<(), String> {
            if tag == 0x00 {
                t.attestations.push(Attestation::read(r)?);
            } else {
                let op = read_op(r, tag)?;
                // an operation Rakkan can't evaluate still has to be read past
                let next = op.apply(&t.msg).unwrap_or_default();
                let sub = Self::read_from(r, next, depth + 1)?;
                t.ops.push((op, sub));
            }
            Ok(())
        };
        let mut tag = r.byte()?;
        while tag == 0xff {
            let t2 = r.byte()?;
            one(r, t2, &mut t)?;
            tag = r.byte()?;
        }
        one(r, tag, &mut t)?;
        Ok(t)
    }

    /// Write it out in the standard format (branches in the reference client's order).
    pub fn write(&self, out: &mut Vec<u8>) {
        let mut atts = self.attestations.clone();
        atts.sort_by(|a, b| {
            let (mut x, mut y) = (Vec::new(), Vec::new());
            a.write(&mut x);
            b.write(&mut y);
            x.cmp(&y)
        });
        let mut ops: Vec<&(Op, Timestamp)> = self.ops.iter().collect();
        ops.sort_by(|a, b| {
            let (mut x, mut y) = (vec![a.0.tag()], vec![b.0.tag()]);
            if let Op::Append(v) | Op::Prepend(v) = &a.0 {
                put_varbytes(&mut x, v);
            }
            if let Op::Append(v) | Op::Prepend(v) = &b.0 {
                put_varbytes(&mut y, v);
            }
            x.cmp(&y)
        });
        let n_att = atts.len();
        for (i, a) in atts.iter().enumerate() {
            let last = i + 1 == n_att && ops.is_empty();
            if !last {
                out.push(0xff);
            }
            out.push(0x00);
            a.write(out);
        }
        let n_ops = ops.len();
        for (i, (op, sub)) in ops.iter().enumerate() {
            if i + 1 < n_ops {
                out.push(0xff);
            }
            out.push(op.tag());
            if let Op::Append(v) | Op::Prepend(v) = op {
                put_varbytes(out, v);
            }
            sub.write(out);
        }
    }

    /// Every attestation, with the message it attests to.
    pub fn all_attestations(&self) -> Vec<(Vec<u8>, Attestation)> {
        let mut out: Vec<(Vec<u8>, Attestation)> = self.attestations.iter().map(|a| (self.msg.clone(), a.clone())).collect();
        for (_, sub) in &self.ops {
            out.extend(sub.all_attestations());
        }
        out
    }

    /// Merge another timestamp for the same message into this one (an upgrade from a calendar).
    pub fn merge(&mut self, other: Timestamp) {
        if other.msg != self.msg {
            return;
        }
        for a in other.attestations {
            if !self.attestations.contains(&a) {
                self.attestations.push(a);
            }
        }
        for (op, sub) in other.ops {
            match self.ops.iter_mut().find(|(o, _)| *o == op) {
                Some((_, mine)) => mine.merge(sub),
                None => self.ops.push((op, sub)),
            }
        }
    }

    /// The pending attestations (calendar URL, commitment) still waiting for Bitcoin.
    pub fn pending(&self) -> Vec<(String, Vec<u8>)> {
        self.all_attestations().into_iter().filter_map(|(m, a)| if let Attestation::Pending(u) = a { Some((u, m)) } else { None }).collect()
    }
}

/// An `.ots` file: a SHA-256 digest and its timestamp.
#[derive(Clone, Debug, PartialEq)]
pub struct OtsFile {
    pub digest: [u8; 32],
    pub timestamp: Timestamp,
}

impl OtsFile {
    pub fn read(bytes: &[u8]) -> Result<OtsFile, String> {
        let rest = bytes.strip_prefix(MAGIC).ok_or("not an OpenTimestamps proof")?;
        let mut r = Reader { b: rest, pos: 0 };
        if r.varuint()? != 1 {
            return Err("an OpenTimestamps proof version Rakkan doesn't know".into());
        }
        if r.byte()? != 0x08 {
            return Err("the proof isn't of a SHA-256 digest".into());
        }
        let digest: [u8; 32] = r.bytes(32)?.try_into().map_err(|_| "the proof is damaged")?;
        let body = rest.get(r.pos..).ok_or("the proof ends early")?;
        Ok(OtsFile { digest, timestamp: Timestamp::read(body, &digest)? })
    }

    pub fn write(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        put_varuint(&mut out, 1);
        out.push(0x08);
        out.extend_from_slice(&self.digest);
        self.timestamp.write(&mut out);
        out
    }

    /// The earliest Bitcoin attestation that checks out: (height, block time as Unix seconds).
    /// `merkle_root_at(height)` gives that block's Merkle root (in the byte order of the block
    /// header) and its time.
    pub fn verify_bitcoin(&self, merkle_root_at: &mut dyn FnMut(u64) -> Result<([u8; 32], u64), String>) -> Result<Option<(u64, u64)>, String> {
        let mut best: Option<(u64, u64)> = None;
        for (msg, a) in self.timestamp.all_attestations() {
            if let Attestation::Bitcoin(h) = a {
                if msg.len() != 32 {
                    continue;
                }
                let (root, time) = merkle_root_at(h)?;
                if root.as_slice() == msg.as_slice() && best.is_none_or(|b| h < b.0) {
                    best = Some((h, time));
                }
            }
        }
        Ok(best)
    }
}

/// Calendars and the block explorer (needs the network).
#[cfg(feature = "sync")]
pub mod net {
    use super::*;
    use std::io::Read as _;
    use std::time::Duration;

    /// The public calendars the reference client uses.
    pub const CALENDARS: &[&str] = &["https://a.pool.opentimestamps.org", "https://b.pool.opentimestamps.org", "https://a.pool.eternitywall.com", "https://ots.btc.catallaxy.com"];
    /// The calendars the pools hand out in their pending attestations (asked for upgrades).
    pub const UPGRADE_FROM: &[&str] = &[
        "https://alice.btc.calendar.opentimestamps.org",
        "https://bob.btc.calendar.opentimestamps.org",
        "https://finney.calendar.eternitywall.com",
        "https://btc.calendar.catallaxy.com",
        "https://a.pool.opentimestamps.org",
        "https://b.pool.opentimestamps.org",
        "https://a.pool.eternitywall.com",
        "https://ots.btc.catallaxy.com",
    ];
    /// A block explorer with the Esplora API, for block headers.
    pub const ESPLORA: &str = "https://blockstream.info/api";

    fn agent() -> ureq::Agent {
        ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout(Duration::from_secs(30)).user_agent(concat!("rakkan/", env!("CARGO_PKG_VERSION"))).build()
    }

    fn body(r: ureq::Response) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        r.into_reader().take(1 << 20).read_to_end(&mut out).map_err(|e| e.to_string())?;
        Ok(out)
    }

    /// Stamp a digest with every calendar that answers (at least one must). The result is an
    /// `.ots` with one pending attestation per calendar.
    pub fn stamp(digest: [u8; 32], calendars: &[&str]) -> Result<OtsFile, String> {
        let mut t = Timestamp { msg: digest.to_vec(), attestations: Vec::new(), ops: Vec::new() };
        let mut errors = Vec::new();
        for c in calendars {
            let url = format!("{}/digest", c.trim_end_matches('/'));
            match agent().post(&url).set("Accept", "application/vnd.opentimestamps.v1").set("Content-Type", "application/x-www-form-urlencoded").send_bytes(&digest) {
                Ok(r) => match body(r).and_then(|b| Timestamp::read(&b, &digest)) {
                    Ok(part) => t.merge(part),
                    Err(e) => errors.push(format!("{c}: {e}")),
                },
                Err(e) => errors.push(format!("{c}: {e}")),
            }
        }
        if t.attestations.is_empty() && t.ops.is_empty() {
            return Err(format!("no calendar answered: {}", errors.join("; ")));
        }
        Ok(OtsFile { digest, timestamp: t })
    }

    /// Ask the calendars for the Bitcoin part of each pending attestation. Returns how many were
    /// upgraded (0 while Bitcoin hasn't confirmed them yet: a few hours). Only calendars in
    /// `allowed` are asked: a proof file can name any address, and Rakkan shouldn't fetch from
    /// whatever it says.
    pub fn upgrade(f: &mut OtsFile, allowed: &[&str]) -> Result<usize, String> {
        let mut n = 0;
        for (cal, commitment) in f.timestamp.pending() {
            if !allowed.iter().any(|a| a.trim_end_matches('/') == cal.trim_end_matches('/')) {
                continue;
            }
            let url = format!("{}/timestamp/{}", cal.trim_end_matches('/'), hex::encode(&commitment));
            match agent().get(&url).set("Accept", "application/vnd.opentimestamps.v1").call() {
                Ok(r) => {
                    let part = Timestamp::read(&body(r)?, &commitment)?;
                    if graft(&mut f.timestamp, &commitment, part) {
                        n += 1;
                    }
                }
                Err(ureq::Error::Status(404, _)) => {}
                Err(e) => return Err(format!("{cal}: {e}")),
            }
        }
        Ok(n)
    }

    /// Put an upgrade under the node whose message is `commitment`.
    fn graft(t: &mut Timestamp, commitment: &[u8], part: Timestamp) -> bool {
        if t.msg == commitment {
            t.merge(part);
            return true;
        }
        t.ops.iter_mut().any(|(_, sub)| graft(sub, commitment, part.clone()))
    }

    /// A block's Merkle root (header byte order) and time, from an Esplora explorer.
    pub fn merkle_root_at(height: u64) -> Result<([u8; 32], u64), String> {
        let hash = String::from_utf8(body(agent().get(&format!("{ESPLORA}/block-height/{height}")).call().map_err(|e| e.to_string())?)?).map_err(|e| e.to_string())?;
        let v: serde_json::Value = serde_json::from_slice(&body(agent().get(&format!("{ESPLORA}/block/{}", hash.trim())).call().map_err(|e| e.to_string())?)?).map_err(|e| e.to_string())?;
        let shown = v.get("merkle_root").and_then(|m| m.as_str()).ok_or("no Merkle root in the answer")?;
        let mut root: [u8; 32] = hex::decode(shown).ok().and_then(|b| b.try_into().ok()).ok_or("the Merkle root is damaged")?;
        root.reverse(); // explorers show it byte-reversed
        Ok((root, v.get("timestamp").and_then(|t| t.as_u64()).unwrap_or(0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic proof shaped like a real one: append, SHA-256, prepend, SHA-256 to a
    /// "Merkle root", with a pending branch beside it.
    fn sample() -> (OtsFile, [u8; 32]) {
        let digest: [u8; 32] = Sha256::digest(b"rakkan tree head").into();
        let ops = [Op::Append(vec![1, 2, 3]), Op::Sha256, Op::Prepend(vec![9; 32]), Op::Sha256];
        let mut msgs = vec![digest.to_vec()];
        for o in &ops {
            let next = o.apply(msgs.last().unwrap()).unwrap();
            msgs.push(next);
        }
        let root: [u8; 32] = msgs.last().unwrap().clone().try_into().unwrap();
        // build the chain from the end
        let mut t = Timestamp { msg: root.to_vec(), attestations: vec![Attestation::Bitcoin(800_000)], ops: Vec::new() };
        for i in (0..ops.len()).rev() {
            t = Timestamp { msg: msgs[i].clone(), attestations: Vec::new(), ops: vec![(ops[i].clone(), t)] };
        }
        t.attestations.push(Attestation::Pending("https://a.pool.opentimestamps.org".into()));
        (OtsFile { digest, timestamp: t }, root)
    }

    #[test]
    fn proofs_round_trip_and_verify() {
        let (f, root) = sample();
        let bytes = f.write();
        assert!(bytes.starts_with(MAGIC));
        let back = OtsFile::read(&bytes).unwrap();
        assert_eq!(back.write(), bytes, "writes back the same bytes");
        assert_eq!(back.timestamp.pending().len(), 1);
        let mut good = |h: u64| -> Result<([u8; 32], u64), String> {
            assert_eq!(h, 800_000);
            Ok((root, 1_690_000_000))
        };
        assert_eq!(back.verify_bitcoin(&mut good).unwrap(), Some((800_000, 1_690_000_000)));
        let mut other = |_h: u64| -> Result<([u8; 32], u64), String> { Ok(([7; 32], 0)) };
        assert_eq!(back.verify_bitcoin(&mut other).unwrap(), None, "another block's root doesn't count");
    }

    #[test]
    fn hostile_proofs_are_errors_not_crashes() {
        let (f, _) = sample();
        let bytes = f.write();
        for cut in [MAGIC.len(), MAGIC.len() + 3, bytes.len() - 1] {
            assert!(OtsFile::read(&bytes[..cut]).is_err(), "cut at {cut}");
        }
        assert!(OtsFile::read(b"not a proof").is_err());
        // deep nesting
        let mut deep = MAGIC.to_vec();
        deep.extend([1, 0x08]);
        deep.extend([0u8; 32]);
        deep.extend(std::iter::repeat_n(0x08, 10_000));
        assert!(OtsFile::read(&deep).is_err());
        // a huge length
        let mut big = MAGIC.to_vec();
        big.extend([1, 0x08]);
        big.extend([0u8; 32]);
        big.extend([0xf0, 0xff, 0xff, 0xff, 0xff, 0x0f]);
        assert!(OtsFile::read(&big).is_err());
    }

    #[test]
    fn upgrades_merge_into_the_pending_branch() {
        let digest = [5u8; 32];
        let mut t = Timestamp { msg: digest.to_vec(), attestations: vec![Attestation::Pending("https://x".into())], ops: Vec::new() };
        let up = Timestamp {
            msg: digest.to_vec(),
            attestations: Vec::new(),
            ops: vec![(Op::Sha256, Timestamp { msg: Sha256::digest(digest).to_vec(), attestations: vec![Attestation::Bitcoin(1)], ops: Vec::new() })],
        };
        t.merge(up);
        assert_eq!(t.all_attestations().len(), 2);
    }
}
