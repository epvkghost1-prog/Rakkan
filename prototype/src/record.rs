//! Signed records, the photographer's key, the local test registry and the metadata written
//! into exported files.
//!
//! A **record** says who made a photo, when, and on what terms (above all, AI training). It
//! includes the watermark ID and a hash of the photo's fingerprint, and is signed with the
//! photographer's Ed25519 key. Anyone holding the record can check the signature against the
//! public key in it; the registry links public keys to photographers.

use crate::fp::{Fingerprint, Keypoint};
use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// What the photographer allows for AI training.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AiTraining {
    NotAllowed,
    Ask,
    Allowed,
}

impl AiTraining {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "no" | "not-allowed" => Some(Self::NotAllowed),
            "ask" => Some(Self::Ask),
            "yes" | "allowed" => Some(Self::Allowed),
            _ => None,
        }
    }

    /// The matching value of the IPTC / PLUS "Data Mining" property.
    pub fn iptc(self) -> &'static str {
        match self {
            Self::NotAllowed => "http://ns.useplus.org/ldf/vocab/DMI-PROHIBITED-AIMLTRAINING",
            // prohibited unless permission is given: the constraint says how to ask
            Self::Ask => "http://ns.useplus.org/ldf/vocab/DMI-PROHIBITED-SEECONSTRAINT",
            Self::Allowed => "http://ns.useplus.org/ldf/vocab/DMI-ALLOWED",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Self::NotAllowed => "NOT ALLOWED",
            Self::Ask => "ASK THE PHOTOGRAPHER FIRST",
            Self::Allowed => "allowed",
        }
    }
}

/// The photographer's key file (prototype: a JSON file; the real app keeps the secret in the
/// operating system's password store and backs it up as a recovery phrase).
#[derive(Serialize, Deserialize)]
pub struct KeyFile {
    pub name: String,
    pub contact: String,
    /// Ed25519 secret key (hex). Anyone with this can sign as the photographer.
    pub secret: String,
    /// Ed25519 public key (hex).
    pub public: String,
    /// Keys derived from the photographer's recovery words (#9), when they made them: the
    /// public half of the recovery key, the key that seeds secret marks, and the key that
    /// encrypts backups (hex). The recovery key's secret half is never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_public: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_key: Option<String>,
    /// "os": the secrets (the key's secret half, the secret-mark key and the backup key) are kept
    /// in the computer's password store, not in this file (#9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<String>,
    /// The item's name and account in the password store (#33). Keys moved before #33 have
    /// none and use "Rakkan" and the public key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_account: Option<String>,
}

/// The password-store item name Rakkan uses for keys (#33).
pub const STORE_SERVICE: &str = "Rakkan signing key";

// never prints the secrets
impl std::fmt::Debug for KeyFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "KeyFile({} <{}>, key {}…)", self.name, self.contact, self.public.get(..12).unwrap_or(""))
    }
}

/// A place to keep secrets outside the key file: the macOS Keychain or Windows Credential
/// Manager (`os_store`), or an in-memory one in tests.
pub trait SecretStore {
    fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), String>;
    fn get(&self, service: &str, account: &str) -> Result<String, String>;
    fn delete(&self, service: &str, account: &str) -> Result<(), String>;
    /// "the Keychain"
    fn name(&self) -> &'static str;
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
struct OsStore;

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl SecretStore for OsStore {
    fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), String> {
        keyring::Entry::new(service, account).and_then(|e| e.set_password(secret)).map_err(|e| e.to_string())
    }
    fn get(&self, service: &str, account: &str) -> Result<String, String> {
        keyring::Entry::new(service, account).and_then(|e| e.get_password()).map_err(|e| e.to_string())
    }
    fn delete(&self, service: &str, account: &str) -> Result<(), String> {
        keyring::Entry::new(service, account).and_then(|e| e.delete_credential()).map_err(|e| e.to_string())
    }
    fn name(&self) -> &'static str {
        if cfg!(target_os = "macos") { "the Keychain" } else { "Windows Credential Manager" }
    }
}

/// The computer's password store, where Rakkan can use one (macOS and Windows; on Linux the key
/// stays in its file for now).
pub fn os_store() -> Option<Box<dyn SecretStore>> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    return Some(Box::new(OsStore));
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    None
}

/// The secrets kept in a password store, as one entry.
#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct Secrets {
    secret: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mark_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backup_key: Option<String>,
}

impl KeyFile {
    pub fn generate(name: &str, contact: &str) -> Self {
        let sk = SigningKey::generate(&mut rand_core::OsRng);
        KeyFile {
            name: name.into(),
            contact: contact.into(),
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

    /// Where this key's secrets are in the password store: (item name, account).
    pub fn store_names(&self) -> (String, String) {
        (self.store_service.clone().unwrap_or_else(|| "Rakkan".into()), self.store_account.clone().unwrap_or_else(|| self.public.clone()))
    }

    /// The account name Rakkan suggests for this key: "Jo Tester (key 0f0c4e3d)".
    pub fn default_store_account(&self) -> String {
        format!("{} (key {})", self.name.trim(), self.public.get(..8).unwrap_or(&self.public))
    }

    /// The whole key with its secrets, to write into a backup or a file the photographer keeps.
    pub fn plain(&self) -> KeyFile {
        KeyFile {
            name: self.name.clone(),
            contact: self.contact.clone(),
            secret: self.secret.clone(),
            public: self.public.clone(),
            recovery_public: self.recovery_public.clone(),
            mark_key: self.mark_key.clone(),
            backup_key: self.backup_key.clone(),
            store: None,
            store_service: None,
            store_account: None,
        }
    }

    /// Write the key file (replacing it): to a temporary file first, then renamed into place.
    /// A key kept in the password store writes its secrets there and leaves them out of the file.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        match self.store.as_deref() {
            Some("os") => {
                let store = os_store().ok_or("this key is kept in a password store this computer doesn't have")?;
                self.save_with(path, store.as_ref())
            }
            _ => self.write_file(path),
        }
    }

    /// [`save`] with a given password store.
    pub fn save_with(&self, path: &Path, store: &dyn SecretStore) -> Result<(), String> {
        let secrets = Secrets { secret: self.secret.clone(), mark_key: self.mark_key.clone(), backup_key: self.backup_key.clone() };
        // a key new to the store gets the readable name (#33)
        let (service, account) = if self.store_service.is_some() || self.store_account.is_some() { self.store_names() } else { (STORE_SERVICE.to_string(), self.default_store_account()) };
        store.set(&service, &account, &serde_json::to_string(&secrets).map_err(|e| e.to_string())?)?;
        let stub = KeyFile { secret: String::new(), mark_key: None, backup_key: None, store: Some("os".into()), store_service: Some(service), store_account: Some(account), ..self.plain() };
        stub.write_file(path)
    }

    fn write_file(&self, path: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(d).map_err(|e| format!("can't create {}: {e}", d.display()))?;
        }
        let tmp = path.with_extension("json.new");
        std::fs::write(&tmp, text).map_err(|e| format!("can't write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("can't replace {}: {e}", path.display()))
    }

    /// The key that seeds this photographer's secret marks, if they made recovery words.
    pub fn mark_key(&self) -> Option<[u8; 32]> {
        hex::decode(self.mark_key.as_deref()?).ok()?.try_into().ok()
    }

    /// The key that encrypts this photographer's backups, if they made recovery words.
    pub fn backup_key(&self) -> Option<[u8; 32]> {
        hex::decode(self.backup_key.as_deref()?).ok()?.try_into().ok()
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let store = os_store();
        Self::load_with(path, store.as_deref())
    }

    /// [`load`] with a given password store, for a key kept there.
    pub fn load_with(path: &Path, store: Option<&dyn SecretStore>) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("can't read key {}: {e} (make one with `rakkan keygen`)", path.display()))?;
        let mut k: KeyFile = serde_json::from_str(&text).map_err(|e| format!("key {} is damaged: {e}", path.display()))?;
        if k.store.as_deref() == Some("os") {
            let store = store.ok_or("this key is kept in a computer's password store, and this computer has none Rakkan can use: restore it from your recovery words")?;
            let (service, account) = k.store_names();
            let blob = store.get(&service, &account).map_err(|e| {
                format!("your key is kept in {} but Rakkan couldn't read it ({e}). Allow access when your computer asks; if it's gone, restore from your recovery words.", store.name())
            })?;
            let s: Secrets = serde_json::from_str(&blob).map_err(|e| format!("the key in {} is damaged: {e}", store.name()))?;
            k.secret = s.secret;
            k.mark_key = s.mark_key;
            k.backup_key = s.backup_key;
        }
        Ok(k)
    }

    /// Move a key file's secrets into a password store (#9) under a readable name (#33): written,
    /// read back and compared, and only then removed from the file. `account`: the item's
    /// account name (default "Jo Tester (key 0f0c4e3d)").
    pub fn move_to_store(path: &Path, store: &dyn SecretStore, account: Option<&str>) -> Result<(String, String), String> {
        let k = Self::load_with(path, Some(store))?;
        if k.store.is_some() {
            return Err(format!("your key is already kept in {}", store.name()));
        }
        k.signing_key()?;
        let account = account.map(str::trim).filter(|a| !a.is_empty()).map(String::from).unwrap_or_else(|| k.default_store_account());
        let service = STORE_SERVICE.to_string();
        Self::put_checked(store, &service, &account, &k)?;
        let stub =
            KeyFile { secret: String::new(), mark_key: None, backup_key: None, store: Some("os".into()), store_service: Some(service.clone()), store_account: Some(account.clone()), ..k.plain() };
        stub.write_file(path)?;
        Ok((service, account))
    }

    /// Give a key already in the password store a new account name (#33): written under the new
    /// name, read back and compared, the key file updated, and only then the old item removed.
    pub fn rename_in_store(path: &Path, store: &dyn SecretStore, account: &str) -> Result<(String, String), String> {
        let k = Self::load_with(path, Some(store))?;
        if k.store.is_none() {
            return Err("your key isn't kept in the password store".into());
        }
        let account = account.trim();
        if account.is_empty() {
            return Err("give the key a name".into());
        }
        let (old_service, old_account) = k.store_names();
        let service = STORE_SERVICE.to_string();
        if (old_service.as_str(), old_account.as_str()) == (service.as_str(), account) {
            return Ok((service, account.into()));
        }
        Self::put_checked(store, &service, account, &k)?;
        let stub =
            KeyFile { secret: String::new(), mark_key: None, backup_key: None, store: Some("os".into()), store_service: Some(service.clone()), store_account: Some(account.into()), ..k.plain() };
        stub.write_file(path)?;
        let _ = store.delete(&old_service, &old_account);
        Ok((service, account.into()))
    }

    /// Whether the key's item is in the password store and holds this key (#33).
    pub fn check_store(path: &Path, store: &dyn SecretStore) -> Result<(String, String), String> {
        let k = Self::load_with(path, Some(store))?;
        if k.store.is_none() {
            return Err("your key is kept in its file, not in the password store".into());
        }
        k.signing_key()?;
        let ok = hex::encode(k.signing_key()?.verifying_key().to_bytes()) == k.public;
        if !ok {
            return Err(format!("the item in {} doesn't hold this key", store.name()));
        }
        Ok(k.store_names())
    }

    fn put_checked(store: &dyn SecretStore, service: &str, account: &str, k: &KeyFile) -> Result<(), String> {
        let secrets = Secrets { secret: k.secret.clone(), mark_key: k.mark_key.clone(), backup_key: k.backup_key.clone() };
        let blob = serde_json::to_string(&secrets).map_err(|e| e.to_string())?;
        store.set(service, account, &blob)?;
        let back: Secrets = serde_json::from_str(&store.get(service, account)?).map_err(|e| format!("couldn't read the key back from {}: {e}", store.name()))?;
        if back != secrets {
            let _ = store.delete(service, account);
            return Err(format!("{} didn't keep the key correctly; it stays where it was", store.name()));
        }
        Ok(())
    }

    pub fn signing_key(&self) -> Result<SigningKey, String> {
        let b: [u8; 32] = hex::decode(&self.secret).ok().and_then(|v| v.try_into().ok()).ok_or("the key's secret is damaged")?;
        Ok(SigningKey::from_bytes(&b))
    }
}

/// A fingerprint in the form stored and hashed: points as `[x, y, size, angle]` plus the
/// description in hex.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredFingerprint {
    pub width: u32,
    pub height: u32,
    pub points: Vec<([f32; 4], String)>,
}

impl StoredFingerprint {
    pub fn from_fp(f: &Fingerprint) -> Self {
        StoredFingerprint {
            width: f.width,
            height: f.height,
            points: f
                .points
                .iter()
                .map(|p| {
                    let mut bytes = Vec::with_capacity(32);
                    for w in p.desc {
                        bytes.extend_from_slice(&w.to_le_bytes());
                    }
                    ([p.x, p.y, p.size, p.angle], hex::encode(bytes))
                })
                .collect(),
        }
    }

    pub fn to_fp(&self) -> Fingerprint {
        Fingerprint {
            width: self.width,
            height: self.height,
            points: self
                .points
                .iter()
                .filter_map(|(g, h)| {
                    let b = hex::decode(h).ok()?;
                    let desc = std::array::from_fn(|i| b.get(i * 8..i * 8 + 8).and_then(|s| s.try_into().ok()).map_or(0, u64::from_le_bytes));
                    Some(Keypoint { x: g[0], y: g[1], size: g[2], angle: g[3], response: 0.0, desc })
                })
                .collect(),
        }
    }

    /// SHA-256 of the stored form: what the signed record commits to.
    pub fn hash(&self) -> String {
        hex::encode(Sha256::digest(serde_json::to_vec(self).unwrap_or_default()))
    }
}

/// What the photographer signs.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Record {
    pub version: u32,
    /// Watermark ID (hex, 64-bit).
    pub id: String,
    pub photographer: String,
    pub contact: String,
    /// Photographer's public key (hex).
    pub public_key: String,
    /// When the photo was framed (RFC 3339).
    pub framed_at: String,
    pub title: Option<String>,
    pub ai_training: AiTraining,
    /// The IPTC Data Mining value written into the file.
    pub iptc_data_mining: String,
    /// Picture size as exported.
    pub width: u32,
    pub height: u32,
    /// SHA-256 of the exported pixels (proves an untouched original; copies won't match).
    pub pixels_sha256: String,
    /// SHA-256 of the photo's fingerprint (see [`StoredFingerprint::hash`]).
    pub fingerprint_sha256: String,
    /// How strong the evidence of authorship is (#4). Records made before trust levels have
    /// none and count as self-declared. Left out when empty, so older records keep their
    /// signatures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust: Option<Trust>,
    /// The camera original a verified frame was made from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<Original>,
    /// The evidence that the picture is a photo (#20): how it was made (IPTC digital source
    /// type), the camera, and how Rakkan established it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<crate::evidence::Capture>,
    /// Caption, place, licence and open fields (#28).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<crate::profile::Details>,
}

impl Record {
    /// The trust level (self-declared when the record doesn't say).
    pub fn trust(&self) -> Trust {
        self.trust.unwrap_or(Trust::SelfDeclared)
    }
}

/// How strong a frame's evidence of authorship is (DESIGN.md → Trust levels). A dispute is
/// decided by level first, then time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trust {
    /// Framed from a JPEG, HEIC or other processed file: only that the framer held a copy.
    SelfDeclared,
    /// Framed from the camera original (a raw file), which the framer held.
    VerifiedOriginal,
    /// Signed by the camera or phone at capture (not built yet).
    CameraSigned,
}

impl Trust {
    pub fn describe(self) -> &'static str {
        match self {
            Trust::SelfDeclared => "self-declared",
            Trust::VerifiedOriginal => "verified original",
            Trust::CameraSigned => "camera-signed",
        }
    }
}

/// The camera original behind a verified frame. The raw file itself never leaves the
/// photographer's computer; in a dispute they produce it and its hash must match.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Original {
    /// Raw format, e.g. "NEF", "CR3", "DNG".
    pub format: String,
    pub file_name: String,
    pub bytes: u64,
    /// SHA-256 of the whole raw file.
    pub sha256: String,
    pub make: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub lens: Option<String>,
    /// Capture time as the camera recorded it.
    pub captured_at: Option<String>,
    /// Developed size in pixels.
    pub width: u32,
    pub height: u32,
    pub bits: u32,
    /// The raw-file checks that passed (see `raw::checks`).
    pub checks: Vec<String>,
    /// How closely the framed export matched the raw's picture (per cent), when framed from an
    /// export rather than straight from the raw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_agreement: Option<u32>,
}

impl Original {
    /// "Nikon D750, 6016 × 4016, captured 2026-10-17T23:22:32"
    pub fn describe(&self) -> String {
        let camera = camera_name(self.make.as_deref(), self.model.as_deref());
        let mut s = format!("{camera} {} ({}), {} × {}", self.format, self.file_name, self.width, self.height);
        if let Some(t) = &self.captured_at {
            s += &format!(", captured {t}");
        }
        s
    }
}

/// A camera's name from its make and model: "Nikon D750" from "NIKON CORPORATION" + "NIKON D750".
pub fn camera_name(make: Option<&str>, model: Option<&str>) -> String {
    let title = |w: &str| {
        // makes written in capitals ("NIKON", "OLYMPUS IMAGING CORP.") read better in title case
        if w.len() > 3 && w.chars().all(|c| !c.is_lowercase()) {
            let mut cs = w.chars();
            cs.next().map(|f| f.to_string() + &cs.as_str().to_lowercase()).unwrap_or_default()
        } else {
            w.to_string()
        }
    };
    let brand = make.and_then(|m| m.split_whitespace().next()).map(title);
    match (brand, model) {
        (Some(b), Some(md)) => {
            let md_words: Vec<String> = md.split_whitespace().map(|w| if w.eq_ignore_ascii_case(&b) { b.clone() } else { w.to_string() }).collect();
            let md = md_words.join(" ");
            if md.to_lowercase().starts_with(&b.to_lowercase()) { md } else { format!("{b} {md}") }
        }
        (None, Some(md)) => md.to_string(),
        (Some(b), None) => b,
        (None, None) => "unknown camera".into(),
    }
}

/// A record with its signature: what goes in the file and in the registry.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedRecord {
    pub record: Record,
    /// Ed25519 signature over the record's JSON (hex).
    pub signature: String,
}

impl SignedRecord {
    pub fn sign(record: Record, key: &SigningKey) -> Self {
        let sig = key.sign(&serde_json::to_vec(&record).unwrap_or_default());
        SignedRecord { record, signature: hex::encode(sig.to_bytes()) }
    }

    /// Whether the signature is valid for the record and the public key named in it.
    pub fn verify(&self) -> Result<(), String> {
        let pk: [u8; 32] = hex::decode(&self.record.public_key).ok().and_then(|v| v.try_into().ok()).ok_or("public key is damaged")?;
        let vk = VerifyingKey::from_bytes(&pk).map_err(|e| format!("public key is invalid: {e}"))?;
        let sig: [u8; 64] = hex::decode(&self.signature).ok().and_then(|v| v.try_into().ok()).ok_or("signature is damaged")?;
        vk.verify(&serde_json::to_vec(&self.record).unwrap_or_default(), &Signature::from_bytes(&sig))
            .map_err(|_| "SIGNATURE DOES NOT MATCH: the record was altered or not signed by this key".to_string())
    }
}

/// A registry entry: the signed record, the fingerprint it commits to, and a small grey
/// thumbnail that confirms fingerprint matches pixel for pixel.
#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub signed: SignedRecord,
    pub fingerprint: StoredFingerprint,
    /// Missing in entries made before thumbnails were added.
    #[serde(default)]
    pub thumbnail: Option<StoredThumb>,
    /// The seed of the photo's secret mark (#29), hex. Kept only here, never in the file or the
    /// public record: whoever holds it can find the mark, and could remove it. A public ledger
    /// must keep it private.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// The seed comes from the photographer's recovery words and the record ID (#9): it isn't
    /// stored, so the words alone can check the mark after everything else is lost.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret_from_words: bool,
}

/// A thumbnail as stored: size plus the grey bytes in base64.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredThumb {
    pub width: u32,
    pub height: u32,
    pub data: String,
}

impl StoredThumb {
    pub fn from_gray(g: &crate::fp::Gray8) -> Self {
        StoredThumb { width: g.width, height: g.height, data: base64::engine::general_purpose::STANDARD.encode(&g.data) }
    }

    pub fn to_gray(&self) -> Option<crate::fp::Gray8> {
        let data = base64::engine::general_purpose::STANDARD.decode(&self.data).ok()?;
        (data.len() == (self.width as usize) * (self.height as usize)).then_some(crate::fp::Gray8 { width: self.width, height: self.height, data })
    }
}

/// A local stand-in for the public registry: one JSON file per framed photo.
pub struct Registry {
    pub dir: PathBuf,
    /// The photographer's secret-mark key (#9), set by the app or the command-line tool once the
    /// key is loaded: it gives the seeds of photos framed after the recovery words were made.
    mark_key: std::sync::Mutex<Option<[u8; 32]>>,
    /// The entries with their fingerprints decoded, read once and kept up to date as photos are
    /// added (#22): a batch would otherwise re-read and re-decode the whole registry per photo.
    cache: std::sync::Mutex<Option<std::sync::Arc<Vec<(Entry, Fingerprint)>>>>,
    /// The entries' layout fingerprints (#29), worked out from their thumbnails the first time a
    /// copy needs the layout finder, then kept up to date like `cache`.
    layouts: std::sync::Mutex<Option<std::sync::Arc<Vec<LayoutRef>>>>,
}

/// A registered photo's layout fingerprint and thumbnail (#29), for the layout finder.
#[derive(Clone)]
pub struct LayoutRef {
    pub id: String,
    pub layout: crate::layout::Layout,
    pub thumb: crate::fp::Gray8,
}

impl LayoutRef {
    fn of(e: &Entry) -> Option<LayoutRef> {
        let thumb = e.thumbnail.as_ref()?.to_gray()?;
        Some(LayoutRef { id: e.signed.record.id.clone(), layout: crate::layout::reference(&thumb), thumb })
    }
}

impl Registry {
    pub fn open(dir: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("can't open registry {}: {e}", dir.display()))?;
        Ok(Registry { dir: dir.to_path_buf(), cache: std::sync::Mutex::new(None), layouts: std::sync::Mutex::new(None), mark_key: std::sync::Mutex::new(None) })
    }

    /// Every entry's layout fingerprint (entries without a thumbnail have none), worked out once.
    pub fn layouts(&self) -> std::sync::Arc<Vec<LayoutRef>> {
        let indexed = self.indexed();
        let mut c = self.layouts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(v) = c.as_ref() {
            return v.clone();
        }
        // a few milliseconds each, so a big registry is done on several cores (#40); contiguous
        // chunks joined in order keep the list's order
        let threads = if indexed.len() < 64 { 1 } else { std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8) };
        let per = indexed.len().div_ceil(threads).max(1);
        let list: Vec<LayoutRef> = std::thread::scope(|sc| {
            let hs: Vec<_> = indexed.chunks(per).map(|c| sc.spawn(move || c.iter().filter_map(|(e, _)| LayoutRef::of(e)).collect::<Vec<_>>())).collect();
            hs.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
        });
        let v = std::sync::Arc::new(list);
        *c = Some(v.clone());
        v
    }

    /// Every entry with its fingerprint decoded, read from disk once per `Registry` and then kept
    /// in memory (what the already-framed check and the fingerprint search compare against).
    pub fn indexed(&self) -> std::sync::Arc<Vec<(Entry, Fingerprint)>> {
        let mut c = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(v) = c.as_ref() {
            return v.clone();
        }
        let v = std::sync::Arc::new(
            self.all()
                .into_iter()
                .map(|e| {
                    let f = e.fingerprint.to_fp();
                    (e, f)
                })
                .collect::<Vec<_>>(),
        );
        *c = Some(v.clone());
        v
    }

    fn path(&self, id: u64) -> PathBuf {
        self.dir.join(format!("{id:016x}.json"))
    }

    /// A new, unused 64-bit ID.
    pub fn new_id(&self) -> u64 {
        loop {
            let id = rand_core::RngCore::next_u64(&mut rand_core::OsRng);
            if !self.path(id).exists() {
                return id;
            }
        }
    }

    /// Store an entry (replacing the one with this ID, if any): written to a temporary file and
    /// renamed into place, so a crash never leaves half an entry.
    pub fn put(&self, id: u64, e: &Entry) -> Result<(), String> {
        let text = serde_json::to_string_pretty(e).map_err(|e| e.to_string())?;
        let path = self.path(id);
        let tmp = path.with_extension("json.part");
        std::fs::write(&tmp, text).map_err(|e| format!("can't write registry entry: {e}"))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("can't write registry entry: {e}"))?;
        // the caches are changed in place: `make_mut` copies the list only while a reader still
        // holds the old one (it used to copy the whole index for every photo added)
        let mut c = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(v) = c.as_mut() {
            let list = std::sync::Arc::make_mut(v);
            let item = (e.clone(), e.fingerprint.to_fp());
            match list.iter_mut().find(|(x, _)| x.signed.record.id == e.signed.record.id) {
                Some(slot) => *slot = item,
                None => list.push(item),
            }
        }
        drop(c);
        let mut l = self.layouts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(v) = l.as_mut() {
            let list = std::sync::Arc::make_mut(v);
            list.retain(|x| x.id != e.signed.record.id);
            list.extend(LayoutRef::of(e));
        }
        Ok(())
    }

    /// Set the secret-mark key (from the photographer's key file).
    pub fn set_mark_key(&self, k: Option<[u8; 32]>) {
        *self.mark_key.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = k;
    }

    /// The seed of an entry's secret mark: stored (v0.6), or derived from the mark key (#9).
    pub fn seed_of(&self, e: &Entry) -> Option<u64> {
        if let Some(s) = &e.secret {
            return u64::from_str_radix(s, 16).ok();
        }
        if e.secret_from_words {
            let k = (*self.mark_key.lock().unwrap_or_else(std::sync::PoisonError::into_inner))?;
            return Some(crate::recovery::seed_for(&k, &e.signed.record.id));
        }
        None
    }

    pub fn get(&self, id: u64) -> Option<Entry> {
        serde_json::from_str(&std::fs::read_to_string(self.path(id)).ok()?).ok()
    }

    /// Every entry (for the fingerprint search; a real registry would use an index).
    pub fn all(&self) -> Vec<Entry> {
        self.entry_files().into_iter().filter_map(|p| serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()).collect()
    }

    /// The entry files: `<16 hex digits>.json` in the registry folder.
    fn entry_files(&self) -> Vec<PathBuf> {
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        rd.filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json") && p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())))
            .collect()
    }

    /// How many photos are registered, without reading them.
    pub fn count(&self) -> usize {
        self.entry_files().len()
    }

    /// Entry files that can't be read (damaged, say by a full disk): their names.
    pub fn damaged(&self) -> Vec<String> {
        self.entry_files()
            .into_iter()
            .filter(|p| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Entry>(&t).ok()).is_none())
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
            .collect()
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The XMP packet written into the exported file: the IPTC Data Mining property (which many
/// tools already read), the creator, and the signed record.
pub fn xmp(s: &SignedRecord) -> String {
    xmp_with(s, None)
}

/// [`xmp`] plus the standard fields that photo tools already show (#28): the caption, place and
/// licence from the record's details, the copyright line, website and default licence from the
/// photographer's profile.
pub fn xmp_with(s: &SignedRecord, profile: Option<&crate::profile::Profile>) -> String {
    let r = &s.record;
    let d = r.details.clone().unwrap_or_default();
    let mut standard = String::new();
    let mut elements = String::new();
    let licence = d.licence.clone().or_else(|| profile.and_then(|p| p.licence.clone()));
    if let Some(t) = &licence {
        elements += &format!("\n   <xmpRights:UsageTerms><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></xmpRights:UsageTerms>", xml_escape(t));
    }
    if let Some(t) = profile.and_then(|p| p.copyright.as_ref()) {
        elements += &format!("\n   <dc:rights><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:rights>", xml_escape(t));
    }
    if let Some(t) = &d.caption {
        elements += &format!("\n   <dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:description>", xml_escape(t));
    }
    if let Some(t) = profile.and_then(|p| p.website.as_ref()) {
        standard += &format!("\n   xmpRights:WebStatement=\"{}\"", xml_escape(t));
    }
    if let Some(t) = &d.place {
        standard += &format!("\n   Iptc4xmpCore:Location=\"{}\"", xml_escape(t));
    }
    let blob = base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(s).unwrap_or_default());
    let mut camera = String::new();
    if let Some(c) = &r.capture {
        if let Some(t) = &c.source_type {
            camera += &format!("\n   Iptc4xmpExt:DigitalSourceType=\"{}{}\"", crate::evidence::IPTC_SOURCE, xml_escape(t));
        }
        for (k, v) in [("tiff:Make", &c.make), ("tiff:Model", &c.model), ("exif:DateTimeOriginal", &c.captured_at), ("exifEX:LensModel", &c.lens)] {
            if let Some(v) = v {
                camera += &format!("\n   {k}=\"{}\"", xml_escape(v));
            }
        }
    }
    let constraint = match r.ai_training {
        AiTraining::Ask => format!("\n   plus:OtherConstraints=\"AI training only with permission. Ask: {}\"", xml_escape(&r.contact)),
        _ => String::new(),
    };
    format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
   xmlns:dc="http://purl.org/dc/elements/1.1/"
   xmlns:plus="http://ns.useplus.org/ldf/xmp/1.0/"
   xmlns:rakkan="https://github.com/epvkghost1-prog/Rakkan/ns/1.0/"
   xmlns:Iptc4xmpExt="http://iptc.org/std/Iptc4xmpExt/2008-02-29/"
   xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
   xmlns:exif="http://ns.adobe.com/exif/1.0/"
   xmlns:exifEX="http://cipa.jp/exif/1.0/"
   xmlns:xmpRights="http://ns.adobe.com/xap/1.0/rights/"
   xmlns:Iptc4xmpCore="http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/"
   plus:DataMining="{dm}"{constraint}{camera}{standard}
   rakkan:ID="{id}"
   rakkan:Record="{blob}">
   <dc:creator><rdf:Seq><rdf:li>{name}</rdf:li></rdf:Seq></dc:creator>{elements}
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#,
        dm = r.iptc_data_mining,
        id = r.id,
        name = xml_escape(&r.photographer),
    )
}

/// Put an XMP packet into encoded JPEG or PNG bytes.
pub fn insert_xmp(file: Vec<u8>, xmp: &str) -> Result<Vec<u8>, String> {
    if file.starts_with(&[0xff, 0xd8]) {
        // JPEG: an APP1 segment straight after the start-of-image marker
        let mut payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        payload.extend_from_slice(xmp.as_bytes());
        let len = u16::try_from(payload.len() + 2).map_err(|_| "metadata too large for one JPEG segment")?;
        let mut out = vec![0xff, 0xd8, 0xff, 0xe1];
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&payload);
        out.extend_from_slice(file.get(2..).unwrap_or_default());
        Ok(out)
    } else if file.starts_with(b"\x89PNG\r\n\x1a\n") {
        // PNG: an iTXt chunk with the standard XMP keyword, straight after IHDR
        let mut data = b"XML:com.adobe.xmp\0\0\0\0\0".to_vec();
        data.extend_from_slice(xmp.as_bytes());
        let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
        let mut body = b"iTXt".to_vec();
        body.extend_from_slice(&data);
        chunk.extend_from_slice(&body);
        chunk.extend_from_slice(&crc32fast::hash(&body).to_be_bytes());
        let ihdr_end = 8 + 8 + 13 + 4;
        let mut out = file.get(..ihdr_end).ok_or("PNG too short")?.to_vec();
        out.extend_from_slice(&chunk);
        out.extend_from_slice(file.get(ihdr_end..).unwrap_or_default());
        Ok(out)
    } else {
        Err("only JPEG and PNG are supported".into())
    }
}

/// Put an EXIF block (TIFF structure, from `evidence::exif_tiff`) into encoded JPEG or PNG
/// bytes. An empty block leaves the file as it is.
pub fn insert_exif(file: Vec<u8>, tiff: &[u8]) -> Result<Vec<u8>, String> {
    if tiff.is_empty() {
        return Ok(file);
    }
    if file.starts_with(&[0xff, 0xd8]) {
        // JPEG: an APP1 "Exif" segment straight after the start-of-image marker
        let len = u16::try_from(tiff.len() + 8).map_err(|_| "camera details too large for one JPEG segment")?;
        let mut out = vec![0xff, 0xd8, 0xff, 0xe1];
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(tiff);
        out.extend_from_slice(file.get(2..).unwrap_or_default());
        Ok(out)
    } else if file.starts_with(b"\x89PNG\r\n\x1a\n") {
        // PNG: an eXIf chunk straight after IHDR
        let mut body = b"eXIf".to_vec();
        body.extend_from_slice(tiff);
        let mut chunk = u32::try_from(tiff.len()).map_err(|_| "camera details too large")?.to_be_bytes().to_vec();
        chunk.extend_from_slice(&body);
        chunk.extend_from_slice(&crc32fast::hash(&body).to_be_bytes());
        let ihdr_end = 8 + 8 + 13 + 4;
        let mut out = file.get(..ihdr_end).ok_or("PNG too short")?.to_vec();
        out.extend_from_slice(&chunk);
        out.extend_from_slice(file.get(ihdr_end..).unwrap_or_default());
        Ok(out)
    } else {
        Err("only JPEG and PNG are supported".into())
    }
}

/// The signed record embedded in a file's metadata, if it is still there.
pub fn extract_record(file: &[u8]) -> Option<SignedRecord> {
    let key = b"rakkan:Record=\"";
    let start = file.windows(key.len()).position(|w| w == key)? + key.len();
    let len = file.get(start..)?.iter().position(|b| *b == b'"')?;
    let blob = base64::engine::general_purpose::STANDARD.decode(file.get(start..start + len)?).ok()?;
    serde_json::from_slice(&blob).ok()
}

/// SHA-256 of raw RGB pixels.
pub fn pixels_sha256(rgb: &[u8]) -> String {
    hex::encode(Sha256::digest(rgb))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(key: &KeyFile) -> Record {
        Record {
            version: 1,
            id: "0123456789abcdef".into(),
            photographer: key.name.clone(),
            contact: key.contact.clone(),
            public_key: key.public.clone(),
            framed_at: "2026-10-25T07:00:00+08:00".into(),
            title: None,
            ai_training: AiTraining::Ask,
            iptc_data_mining: AiTraining::Ask.iptc().into(),
            width: 10,
            height: 10,
            pixels_sha256: "00".into(),
            fingerprint_sha256: "11".into(),
            trust: None,
            original: None,
            capture: None,
            details: None,
        }
    }

    /// A password store in memory; `broken` loses what it's given.
    struct MemStore(std::sync::Mutex<std::collections::HashMap<String, String>>, bool);

    impl SecretStore for MemStore {
        fn set(&self, sv: &str, a: &str, s: &str) -> Result<(), String> {
            if !self.1 {
                self.0.lock().unwrap().insert(format!("{sv}/{a}"), s.into());
            }
            Ok(())
        }
        fn get(&self, sv: &str, a: &str) -> Result<String, String> {
            self.0.lock().unwrap().get(&format!("{sv}/{a}")).cloned().ok_or("no such item".into())
        }
        fn delete(&self, sv: &str, a: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(&format!("{sv}/{a}"));
            Ok(())
        }
        fn name(&self) -> &'static str {
            "the test store"
        }
    }

    #[test]
    fn keys_move_into_a_password_store_safely() {
        let d = std::env::temp_dir().join(format!("rakkan-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("rakkan-key.json");
        let mut k = KeyFile::generate("A", "a@example.com");
        k.mark_key = Some("11".repeat(32));
        k.save(&path).unwrap();

        // a store that loses things: the key stays in its file
        let broken = MemStore(Default::default(), true);
        assert!(KeyFile::move_to_store(&path, &broken, None).is_err());
        assert_eq!(KeyFile::load_with(&path, None).unwrap().secret, k.secret);

        // a working one: the file no longer holds any secret, and the key loads from the store
        let store = MemStore(Default::default(), false);
        let (service, account) = KeyFile::move_to_store(&path, &store, None).unwrap();
        assert_eq!(service, STORE_SERVICE);
        assert_eq!(account, format!("A (key {})", &k.public[..8]), "a readable name (#33)");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&k.secret) && !text.contains(&"11".repeat(32)) && text.contains("\"store\": \"os\""));
        let back = KeyFile::load_with(&path, Some(&store)).unwrap();
        assert_eq!((back.secret.as_str(), back.mark_key.as_deref()), (k.secret.as_str(), k.mark_key.as_deref()));
        assert!(back.signing_key().is_ok());
        // the whole key for a backup has the secrets and no store
        assert!(back.plain().store.is_none() && back.plain().secret == k.secret);
        // without the store: a clear error, not a crash
        assert!(KeyFile::load_with(&path, None).unwrap_err().contains("recovery words"));
        assert!(KeyFile::move_to_store(&path, &store, None).unwrap_err().contains("already"));
        // renamed: found under the new name, the old item gone
        KeyFile::rename_in_store(&path, &store, "My Rakkan key").unwrap();
        assert_eq!(KeyFile::check_store(&path, &store).unwrap(), (STORE_SERVICE.to_string(), "My Rakkan key".to_string()));
        assert!(store.get(STORE_SERVICE, &account).is_err());
        assert_eq!(KeyFile::load_with(&path, Some(&store)).unwrap().secret, k.secret);
        // a key moved before #33 (item "Rakkan", account = public key) still loads
        let old = d.join("old.json");
        let mut legacy = KeyFile::generate("B", "b@example.com");
        legacy.store = Some("os".into());
        store.set("Rakkan", &legacy.public, &serde_json::to_string(&Secrets { secret: legacy.secret.clone(), mark_key: None, backup_key: None }).unwrap()).unwrap();
        let secret = legacy.secret.clone();
        KeyFile { secret: String::new(), ..legacy }.write_file(&old).unwrap();
        assert_eq!(KeyFile::load_with(&old, Some(&store)).unwrap().secret, secret);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn records_from_before_trust_levels_keep_their_signatures() {
        let key = KeyFile::generate("A", "a@example.com");
        let signed = SignedRecord::sign(record(&key), &key.signing_key().unwrap());
        let json = serde_json::to_string(&signed).unwrap();
        // an old record has no trust or original fields, and still verifies after a round trip
        assert!(!json.contains("trust") && !json.contains("original"));
        let back: SignedRecord = serde_json::from_str(&json).unwrap();
        assert!(back.verify().is_ok());
        assert_eq!(back.record.trust(), Trust::SelfDeclared);
        // a verified record commits to its original: changing it breaks the signature
        let mut rec = record(&key);
        rec.trust = Some(Trust::VerifiedOriginal);
        rec.original = Some(Original {
            format: "NEF".into(),
            file_name: "_DSC0001.NEF".into(),
            bytes: 1,
            sha256: "ab".into(),
            make: None,
            model: None,
            serial: None,
            lens: None,
            captured_at: None,
            width: 6000,
            height: 4000,
            bits: 14,
            checks: vec![],
            export_agreement: Some(97),
        });
        let mut signed = SignedRecord::sign(rec, &key.signing_key().unwrap());
        assert!(signed.verify().is_ok());
        if let Some(o) = signed.record.original.as_mut() {
            o.sha256 = "cd".into();
        }
        assert!(signed.verify().is_err());
    }

    /// A signed record verifies; any change to it, or another key's signature, doesn't.
    #[test]
    fn signatures_catch_tampering() {
        let k = KeyFile::generate("Test Person", "test@example.com");
        let s = SignedRecord::sign(record(&k), &k.signing_key().unwrap());
        assert!(s.verify().is_ok());
        let mut t = s.clone();
        t.record.ai_training = AiTraining::Allowed;
        assert!(t.verify().is_err(), "changed terms must fail");
        let other = KeyFile::generate("Thief", "x");
        let mut f = SignedRecord::sign(record(&k), &other.signing_key().unwrap());
        f.record.public_key = k.public.clone();
        assert!(f.verify().is_err(), "someone else's signature must fail");
    }

    /// The record survives the round trip through JPEG and PNG metadata.
    #[test]
    fn metadata_round_trips() {
        let k = KeyFile::generate("Test Person", "a&b <c>");
        let s = SignedRecord::sign(record(&k), &k.signing_key().unwrap());
        let img = image::RgbImage::from_pixel(16, 16, image::Rgb([90, 120, 200]));
        for fmt in [image::ImageFormat::Jpeg, image::ImageFormat::Png] {
            let mut buf = std::io::Cursor::new(Vec::new());
            img.write_to(&mut buf, fmt).unwrap();
            let file = insert_xmp(buf.into_inner(), &xmp(&s)).unwrap();
            assert!(image::load_from_memory(&file).is_ok(), "{fmt:?} still decodes");
            let back = extract_record(&file).unwrap();
            assert_eq!(back.record, s.record);
            assert!(back.verify().is_ok());
        }
    }

    /// Fingerprints survive storage exactly, so their hash is stable.
    #[test]
    fn stored_fingerprints_round_trip() {
        let img = image::RgbImage::from_fn(300, 200, |x, y| image::Rgb([((x * 7) ^ (y * 13)) as u8, (x + y) as u8, (x * y) as u8]));
        let f = crate::fp::fingerprint(&img);
        let s = StoredFingerprint::from_fp(&f);
        let back: StoredFingerprint = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.hash(), s.hash());
        assert_eq!(back.to_fp().points.len(), f.points.len());
        assert_eq!(back.to_fp().points[0].desc, f.points[0].desc);
    }
}
