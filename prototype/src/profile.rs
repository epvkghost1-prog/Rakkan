//! Details that can change after framing (#30) and the extra fields people can add (#28).
//!
//! The pixels carry only the record's ID and the fingerprint is of the picture, so neither holds
//! the photographer's details. Those can change without touching the photo:
//! - a **profile** (name, contact, website, licence, open fields), signed by the photographer's
//!   key; every update is a new version, and Verify shows the latest;
//! - **amendments** to one photo's record (AI-training terms, title, caption, …), signed by the
//!   same key; the original record stays as the dated proof and the newest amendment wins;
//! - a **succession**: the old key hands its photos to a new key.
//!
//! What can never change: the photo's ID, its fingerprint, when it was framed, and the evidence
//! behind its trust level.

use crate::record::{AiTraining, Entry, KeyFile, Record, Registry};
use ed25519_dalek::{Signature, Signer, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The most open fields a profile or a photo can carry.
pub const MAX_FIELDS: usize = 40;
const MAX_LABEL: usize = 60;
const MAX_VALUE: usize = 500;
const MAX_CAPTION: usize = 2000;
const MAX_SHORT: usize = 300;
const MAX_SOCIALS: usize = 10;

/// A "label: value" pair anyone can add (#28): "series: Walls", "film: Portra 400".
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub label: String,
    pub value: String,
}

impl Field {
    /// "label=value" or "label: value"
    pub fn parse(s: &str) -> Option<Field> {
        let (l, v) = s.split_once('=').or_else(|| s.split_once(':'))?;
        let (l, v) = (l.trim(), v.trim());
        (!l.is_empty() && !v.is_empty()).then(|| Field { label: l.into(), value: v.into() })
    }
}

fn opt(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|t| !t.is_empty())
}

fn check_len(what: &str, s: Option<&str>, max: usize) -> Result<(), String> {
    match s {
        Some(t) if t.chars().count() > max => Err(format!("{what} is too long ({} characters; at most {max})", t.chars().count())),
        _ => Ok(()),
    }
}

fn check_fields(fields: &[Field]) -> Result<(), String> {
    if fields.len() > MAX_FIELDS {
        return Err(format!("{} fields; at most {MAX_FIELDS}", fields.len()));
    }
    for f in fields {
        if f.label.trim().is_empty() {
            return Err(format!("a field with the value “{}” has no label", f.value));
        }
        check_len(&format!("the label “{}”", f.label), Some(&f.label), MAX_LABEL)?;
        check_len(&format!("the field “{}”", f.label), Some(&f.value), MAX_VALUE)?;
    }
    Ok(())
}

/// One photo's details (#28), chosen per batch when framing and changeable by amendment.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Details {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    /// A place in words ("Harbourtown, NSW"); never GPS unless the photographer types it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// This photo's licence (overrides the profile's default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub licence: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Field>,
}

impl Details {
    /// Trimmed, with empty values and fields dropped.
    pub fn cleaned(&self) -> Details {
        let t = |s: &Option<String>| opt(s).map(String::from);
        Details {
            caption: t(&self.caption),
            place: t(&self.place),
            licence: t(&self.licence),
            fields: self.fields.iter().map(|f| Field { label: f.label.trim().into(), value: f.value.trim().into() }).filter(|f| !f.label.is_empty() || !f.value.is_empty()).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        let c = self.cleaned();
        c.caption.is_none() && c.place.is_none() && c.licence.is_none() && c.fields.is_empty()
    }

    pub fn validate(&self) -> Result<(), String> {
        check_len("the caption", opt(&self.caption), MAX_CAPTION)?;
        check_len("the place", opt(&self.place), MAX_SHORT)?;
        check_len("the licence", opt(&self.licence), MAX_SHORT)?;
        check_fields(&self.fields)
    }

    /// ("caption", "…") lines for display.
    pub fn lines(&self) -> Vec<(String, String)> {
        let mut v = Vec::new();
        for (k, s) in [("caption", &self.caption), ("place", &self.place), ("licence", &self.licence)] {
            if let Some(t) = opt(s) {
                v.push((k.to_string(), t.to_string()));
            }
        }
        v.extend(self.fields.iter().map(|f| (f.label.clone(), f.value.clone())));
        v
    }

    /// Every text a person typed, for the privacy check.
    fn texts(&self) -> Vec<(String, String)> {
        self.lines()
    }
}

/// The photographer's public profile (#28, #30), signed by their key. Each update is a new
/// version; the latest is what Verify shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub public_key: String,
    /// 1 for the first profile, then 2, 3, …
    pub version: u64,
    pub updated_at: String,
    pub name: String,
    pub contact: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub socials: Vec<String>,
    /// The default licence for the photographer's photos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub licence: Option<String>,
    /// "© 2026 Name"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copyright: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Field>,
    /// The public half of the photographer's recovery key (#9). Set once: later versions can't
    /// change it (see `Registry::recovery_key_for`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_key: Option<String>,
}

impl Profile {
    /// A first profile from the key file's name and contact.
    pub fn from_key(key: &KeyFile) -> Profile {
        Profile { public_key: key.public.clone(), version: 0, name: key.name.clone(), contact: key.contact.clone(), ..Default::default() }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("the name is empty".into());
        }
        if self.contact.trim().is_empty() {
            return Err("the contact is empty (an email address or a website)".into());
        }
        check_len("the name", Some(&self.name), 120)?;
        check_len("the contact", Some(&self.contact), MAX_SHORT)?;
        check_len("the website", opt(&self.website), MAX_SHORT)?;
        check_len("the licence", opt(&self.licence), MAX_SHORT)?;
        check_len("the copyright line", opt(&self.copyright), MAX_SHORT)?;
        if self.socials.len() > MAX_SOCIALS {
            return Err(format!("{} social links; at most {MAX_SOCIALS}", self.socials.len()));
        }
        for s in &self.socials {
            check_len("a social link", Some(s), MAX_SHORT)?;
        }
        check_fields(&self.fields)
    }

    /// ("website", "…") lines for display (name and contact not included).
    pub fn lines(&self) -> Vec<(String, String)> {
        let mut v = Vec::new();
        if let Some(t) = opt(&self.website) {
            v.push(("website".into(), t.into()));
        }
        if !self.socials.is_empty() {
            v.push(("social".into(), self.socials.join(", ")));
        }
        for (k, s) in [("licence", &self.licence), ("copyright", &self.copyright)] {
            if let Some(t) = opt(s) {
                v.push((k.into(), t.into()));
            }
        }
        v.extend(self.fields.iter().map(|f| (f.label.clone(), f.value.clone())));
        v
    }

    fn texts(&self) -> Vec<(String, String)> {
        let mut v = vec![("name".to_string(), self.name.clone())];
        v.extend(self.lines());
        v
    }
}

/// A change to one framed photo's record (#30). Only what's set changes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Amendment {
    pub record_id: String,
    /// The key that signed this amendment: the record's own key, or a key it was handed to.
    pub public_key: String,
    /// 1 for the first amendment of this record, then 2, 3, …
    pub number: u64,
    pub amended_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_training: Option<AiTraining>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Replaces the photo's details as a whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Details>,
}

/// A key handing its photos and profile to a new key (#30), signed by the old key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Succession {
    pub old_key: String,
    pub new_key: String,
    pub at: String,
}

/// Something signed by a key: the object and the Ed25519 signature over its JSON.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Signed<T> {
    pub data: T,
    pub signature: String,
}

impl<T: Serialize> Signed<T> {
    pub fn sign(data: T, key: &KeyFile) -> Result<Self, String> {
        let bytes = serde_json::to_vec(&data).map_err(|e| e.to_string())?;
        Ok(Signed { signature: hex::encode(key.signing_key()?.sign(&bytes).to_bytes()), data })
    }

    /// Whether `public_key` (hex) signed it.
    pub fn verify_with(&self, public_key: &str) -> Result<(), String> {
        let pk: [u8; 32] = hex::decode(public_key).ok().and_then(|v| v.try_into().ok()).ok_or("public key is damaged")?;
        let vk = VerifyingKey::from_bytes(&pk).map_err(|e| format!("public key is invalid: {e}"))?;
        let sig: [u8; 64] = hex::decode(&self.signature).ok().and_then(|v| v.try_into().ok()).ok_or("signature is damaged")?;
        let bytes = serde_json::to_vec(&self.data).map_err(|e| e.to_string())?;
        vk.verify(&bytes, &Signature::from_bytes(&sig)).map_err(|_| "signature does not match".to_string())
    }
}

/// Short of a public key, for folder names.
fn short(key: &str) -> String {
    key.chars().filter(char::is_ascii_hexdigit).take(32).collect()
}

fn now() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

fn read_all<T: for<'de> Deserialize<'de>>(dir: PathBuf) -> Vec<T> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.filter_map(|e| e.ok()).filter(|e| e.path().extension().is_some_and(|x| x == "json")).filter_map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()).collect()
}

pub(crate) fn write_json<T: Serialize>(path: PathBuf, v: &T) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("can't create {}: {e}", d.display()))?;
    }
    let text = serde_json::to_string_pretty(v).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("can't write {}: {e}", path.display()))
}

/// What a photo's record says now: the record with its amendments applied, and the latest
/// profile of the key that holds it.
#[derive(Clone, Debug, PartialEq)]
pub struct Current {
    pub ai_training: AiTraining,
    pub title: Option<String>,
    pub details: Details,
    /// Amendments applied: (number, when).
    pub amendments: Vec<(u64, String)>,
    /// The latest profile of the key now holding the photo, if there is one.
    pub profile: Option<Profile>,
    /// The key the photo was handed to, if it moved from the key that framed it.
    pub held_by: Option<String>,
}

impl Current {
    /// Whether anything differs from the record as framed.
    pub fn changed(&self, r: &Record) -> bool {
        !self.amendments.is_empty() || self.held_by.is_some() || self.profile.as_ref().is_some_and(|p| p.name != r.photographer || p.contact != r.contact || !p.lines().is_empty())
    }
}

impl Registry {
    pub(crate) fn profiles_dir(&self, key: &str) -> PathBuf {
        self.dir.join("profiles").join(short(key))
    }

    pub(crate) fn amendments_dir(&self, record_id: &str) -> PathBuf {
        self.dir.join("amendments").join(short(record_id))
    }

    pub(crate) fn succession_path(&self, old_key: &str) -> PathBuf {
        self.dir.join("successions").join(format!("{}.json", short(old_key)))
    }

    /// Every valid version of a key's profile, oldest first.
    pub fn profiles(&self, key: &str) -> Vec<Signed<Profile>> {
        let mut v: Vec<Signed<Profile>> = read_all::<Signed<Profile>>(self.profiles_dir(key)).into_iter().filter(|p| p.data.public_key == key && p.verify_with(key).is_ok()).collect();
        v.sort_by_key(|p| p.data.version);
        v
    }

    pub fn latest_profile(&self, key: &str) -> Option<Profile> {
        self.profiles(key).pop().map(|p| p.data)
    }

    /// Sign and store a new version of the key's profile. Returns it.
    pub fn update_profile(&self, key: &KeyFile, mut p: Profile) -> Result<Signed<Profile>, String> {
        p.public_key = key.public.clone();
        p.version = self.profiles(&key.public).last().map_or(1, |l| l.data.version + 1);
        p.updated_at = now();
        p.website = opt(&p.website).map(String::from);
        p.licence = opt(&p.licence).map(String::from);
        p.copyright = opt(&p.copyright).map(String::from);
        p.socials = p.socials.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        p.fields = Details { fields: p.fields, ..Default::default() }.cleaned().fields;
        if let Some(r) = self.recovery_key_for(&key.public) {
            p.recovery_key = Some(r);
        }
        p.validate()?;
        let s = Signed::sign(p, key)?;
        write_json(self.profiles_dir(&key.public).join(format!("{:06}.json", s.data.version)), &s)?;
        Ok(s)
    }

    /// The chain of keys a key's photos passed through, from `key` to the key holding them now:
    /// each with the time it handed over (None for the current holder). At most 16 steps.
    pub fn chain(&self, key: &str) -> Vec<(String, Option<String>)> {
        let when = |t: &str| chrono::DateTime::parse_from_rfc3339(t).ok();
        let mut out: Vec<(String, Option<String>)> = vec![(key.to_string(), None)];
        for _ in 0..16 {
            let Some(last) = out.last().map(|l| l.0.clone()) else { break };
            // the recovery key outranks the daily key (#9): a takeover signed after this key
            // registered the recovery key hands it over, whatever the daily key signed
            if let Some(r) = self.recovery_key_for(&last) {
                let since = self.profiles(&last).into_iter().find(|p| p.data.recovery_key.as_deref() == Some(r.as_str())).and_then(|p| when(&p.data.updated_at));
                let next = self.takeovers(&r).into_iter().find(|t| t.new_key != last && !out.iter().any(|(k, _)| *k == t.new_key) && matches!((when(&t.at), since), (Some(a), Some(s)) if a > s));
                if let Some(t) = next {
                    if let Some(l) = out.last_mut() {
                        l.1 = Some(t.from.clone());
                    }
                    out.push((t.new_key, None));
                    continue;
                }
            }
            let Some(s) = std::fs::read_to_string(self.succession_path(&last)).ok().and_then(|t| serde_json::from_str::<Signed<Succession>>(&t).ok()) else { break };
            if s.data.old_key != last || s.verify_with(&last).is_err() || out.iter().any(|(k, _)| *k == s.data.new_key) {
                break;
            }
            if let Some(l) = out.last_mut() {
                l.1 = Some(s.data.at.clone());
            }
            out.push((s.data.new_key.clone(), None));
        }
        out
    }

    /// When `key` was revoked or handed over, if it was (the chain's first step).
    pub fn revoked_at(&self, key: &str) -> Option<String> {
        self.chain(key).into_iter().next().and_then(|(_, h)| h)
    }

    /// The key holding the photos framed with `key` now.
    pub fn holder(&self, key: &str) -> String {
        self.chain(key).pop().map_or_else(|| key.to_string(), |(k, _)| k)
    }

    /// Whether `signer` could change records framed with `framed_by` at time `at` (RFC 3339): a
    /// key in the chain that hadn't yet handed over by then. A key that was handed over (lost or
    /// stolen, say) can't make new changes.
    pub fn may_amend(&self, framed_by: &str, signer: &str, at: &str) -> bool {
        let when = |t: &str| chrono::DateTime::parse_from_rfc3339(t).ok();
        self.chain(framed_by).iter().any(|(k, handed)| {
            k == signer
                && match handed {
                    None => true,
                    Some(h) => matches!((when(at), when(h)), (Some(a), Some(h)) if a < h),
                }
        })
    }

    /// Hand everything framed with `old` over to `new` (signed by the old key). A key can be
    /// handed over once.
    pub fn hand_over(&self, old: &KeyFile, new_public: &str) -> Result<Signed<Succession>, String> {
        if old.public == new_public {
            return Err("the new key is the same as the old one".into());
        }
        if self.succession_path(&old.public).exists() {
            return Err("this key has already been handed over to another key".into());
        }
        let s = Signed::sign(Succession { old_key: old.public.clone(), new_key: new_public.into(), at: now() }, old)?;
        write_json(self.succession_path(&old.public), &s)?;
        Ok(s)
    }

    /// A record's valid amendments, in order.
    pub fn amendments(&self, r: &Record) -> Vec<Signed<Amendment>> {
        let mut v: Vec<Signed<Amendment>> = read_all::<Signed<Amendment>>(self.amendments_dir(&r.id))
            .into_iter()
            .filter(|a| a.data.record_id == r.id && self.may_amend(&r.public_key, &a.data.public_key, &a.data.amended_at) && a.verify_with(&a.data.public_key).is_ok())
            .collect();
        v.sort_by_key(|a| a.data.number);
        v
    }

    /// Sign and store an amendment to the record behind `entry`. Only the record's key (or the
    /// key it was handed to) may.
    pub fn amend(&self, key: &KeyFile, entry: &Entry, mut a: Amendment) -> Result<Signed<Amendment>, String> {
        let r = &entry.signed.record;
        if self.holder(&r.public_key) != key.public {
            return Err(format!("record {} was framed by {} with another key: only the key holding it now can change it", r.id, r.photographer));
        }
        if let Some(d) = &a.details {
            d.validate()?;
            a.details = Some(d.cleaned());
        }
        a.title = a.title.map(|t| t.trim().to_string());
        if a.ai_training.is_none() && a.title.is_none() && a.details.is_none() {
            return Err("nothing to change".into());
        }
        a.record_id = r.id.clone();
        a.public_key = key.public.clone();
        a.number = self.amendments(r).last().map_or(1, |l| l.data.number + 1);
        a.amended_at = now();
        let s = Signed::sign(a, key)?;
        write_json(self.amendments_dir(&r.id).join(format!("{:06}.json", s.data.number)), &s)?;
        Ok(s)
    }

    /// The record as framed, nothing changed (when no registry can be read).
    pub fn empty_current(r: &Record) -> Current {
        Current { ai_training: r.ai_training, title: r.title.clone(), details: r.details.clone().unwrap_or_default(), amendments: Vec::new(), profile: None, held_by: None }
    }

    /// The record as it stands now (see `Current`).
    pub fn current(&self, r: &Record) -> Current {
        let mut c = Current { ai_training: r.ai_training, title: r.title.clone(), details: r.details.clone().unwrap_or_default(), amendments: Vec::new(), profile: None, held_by: None };
        for a in self.amendments(r) {
            if let Some(t) = a.data.ai_training {
                c.ai_training = t;
            }
            if let Some(t) = &a.data.title {
                c.title = (!t.is_empty()).then(|| t.clone());
            }
            if let Some(d) = &a.data.details {
                c.details = d.clone();
            }
            c.amendments.push((a.data.number, a.data.amended_at.clone()));
        }
        let holder = self.holder(&r.public_key);
        c.profile = self.latest_profile(&holder);
        if holder != r.public_key {
            c.held_by = Some(holder);
        }
        c
    }
}

/// Things in typed text that look private, to warn about before they go into every copy of a
/// photo: phone numbers, email addresses, street addresses. `skip` is the chosen contact.
pub fn privacy_warnings(texts: &[(String, String)], skip: &str) -> Vec<String> {
    const STREETS: [&str; 16] = ["street", "st", "road", "rd", "avenue", "ave", "lane", "ln", "drive", "dr", "court", "ct", "crescent", "cres", "parade", "boulevard"];
    let mut out = Vec::new();
    for (label, text) in texts {
        let t = text.trim();
        if t.is_empty() || t == skip.trim() {
            continue;
        }
        let digits = t.chars().filter(char::is_ascii_digit).count();
        let phone_like = digits >= 8 && t.chars().all(|c| c.is_ascii_digit() || " +-().".contains(c));
        if phone_like || (digits >= 8 && t.contains('+')) {
            out.push(format!("“{label}” looks like a phone number"));
        }
        if t.contains('@') && t.split('@').nth(1).is_some_and(|d| d.contains('.')) && !t.starts_with('@') {
            out.push(format!("“{label}” looks like an email address"));
        }
        let words: Vec<String> = t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect();
        let numbered = words.first().is_some_and(|w| w.chars().all(|c| c.is_ascii_digit()));
        if numbered && words.iter().skip(1).any(|w| STREETS.contains(&w.as_str())) {
            out.push(format!("“{label}” looks like a street address"));
        }
    }
    out
}

/// The privacy warnings for a profile.
pub fn profile_warnings(p: &Profile) -> Vec<String> {
    privacy_warnings(&p.texts(), &p.contact)
}

/// The privacy warnings for a photo's details.
pub fn details_warnings(d: &Details, contact: &str) -> Vec<String> {
    privacy_warnings(&d.texts(), contact)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_parse_and_validate() {
        assert_eq!(Field::parse("series = Walls"), Some(Field { label: "series".into(), value: "Walls".into() }));
        assert_eq!(Field::parse("film: Portra 400"), Some(Field { label: "film".into(), value: "Portra 400".into() }));
        assert_eq!(Field::parse("nothing"), None);
        let many = Details { fields: vec![Field { label: "a".into(), value: "b".into() }; MAX_FIELDS + 1], ..Default::default() };
        assert!(many.validate().is_err());
        let long = Details { caption: Some("x".repeat(MAX_CAPTION + 1)), ..Default::default() };
        assert!(long.validate().unwrap_err().contains("caption"));
        assert!(Details { caption: Some("  ".into()), ..Default::default() }.is_empty());
    }

    #[test]
    fn privacy_warnings_catch_phone_numbers_emails_and_addresses() {
        let t = |l: &str, v: &str| (l.to_string(), v.to_string());
        let w = privacy_warnings(
            &[t("mobile", "+61 412 345 678"), t("me", "jo@example.com"), t("studio", "12 Smith Street, Harbourtown"), t("series", "Walls 2026"), t("contact", "me@site.com")],
            "me@site.com",
        );
        assert_eq!(w.len(), 3, "{w:?}");
        assert!(w[0].contains("phone") && w[1].contains("email") && w[2].contains("street"));
    }
}
