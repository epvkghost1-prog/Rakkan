//! Content Credentials (C2PA) in framed photos (#36).
//!
//! C2PA is the open standard behind Content Credentials: a signed manifest inside the file that
//! tools and platforms read. Rakkan adds one to every framed photo, with:
//! - `cawg.training-mining`: the photo's AI terms in the industry's own words ("no" →
//!   `notAllowed`, "ask" → `constrained` with how to ask, "yes" → `allowed`);
//! - `c2pa.actions.v2` with `c2pa.created` and the photo's IPTC digital source type (a camera
//!   photo is `digitalCapture`: Rakkan only frames photos, #20);
//! - `cawg.metadata`: the photographer's name, contact and the photo's title;
//! - `rakkan.record`: the link to the Rakkan record (its ID, which the watermark carries, and
//!   hashes of the signed record and the fingerprint), so a copy whose manifest was stripped
//!   still leads back to the same record through the watermark.
//!
//! The manifest is signed with the photographer's own Ed25519 key. C2PA requires an X.509
//! certificate issued by a certificate authority (self-signed is refused), so Rakkan issues one
//! locally: a small authority per photographer, whose key is derived from theirs, and a
//! certificate for their key. Validators show such a signer as valid but not on their trust list
//! until the project's authority joins the C2PA trust list (with the public registry, #8). The
//! certificates are built here in a few dozen lines of DER rather than with another crypto stack.

use crate::record::{AiTraining, SignedRecord};
use ed25519_dalek::{Signer as _, SigningKey};
use sha2::{Digest, Sha256};
use std::io::Cursor;

/// The label of Rakkan's own assertion. Provisional until the project has a domain for a
/// reverse-DNS label.
pub const RAKKAN_ASSERTION: &str = "rakkan.record";
const TRAINING: &str = "cawg.training-mining";
/// The release version (dist/VERSION), named in the manifest as the app that made it.
const VERSION: &str = include_str!("../../dist/VERSION");

/// What Content Credentials in a file say, as far as Rakkan cares.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Credentials {
    /// "valid" (signature and hashes check out), "trusted" (and the signer is on a trust list),
    /// or "invalid" (altered, or not well formed).
    pub state: String,
    /// Who signed it (the certificate's common name).
    pub signer: Option<String>,
    /// The app that made it.
    pub made_by: Option<String>,
    /// `cawg.ai_generative_training` and `cawg.ai_training` uses: allowed, notAllowed, constrained.
    pub generative_training: Option<String>,
    pub training: Option<String>,
    /// The digital source type of the first action (e.g. `digitalCapture`,
    /// `trainedAlgorithmicMedia`), without the IPTC prefix.
    pub source_type: Option<String>,
    /// The Rakkan record ID, when Rakkan made it.
    pub rakkan_record: Option<String>,
    /// Validation problems, in the SDK's codes.
    pub problems: Vec<String>,
}

impl Credentials {
    /// One line: "valid, signed by Ann (Rakkan), AI training not allowed, camera photo".
    pub fn describe(&self) -> String {
        let mut parts = vec![self.state.clone()];
        if let Some(s) = &self.signer {
            parts.push(match &self.made_by {
                Some(m) => format!("signed by {s} ({m})"),
                None => format!("signed by {s}"),
            });
        }
        if let Some(u) = self.generative_training.as_deref().or(self.training.as_deref()) {
            parts.push(format!(
                "AI training {}",
                match u {
                    "notAllowed" => "not allowed",
                    "constrained" => "only with permission",
                    "allowed" => "allowed",
                    other => other,
                }
            ));
        }
        if let Some(t) = &self.source_type {
            parts.push(match t.as_str() {
                "digitalCapture" => "camera photo".to_string(),
                "trainedAlgorithmicMedia" => "made by generative AI".to_string(),
                "compositeWithTrainedAlgorithmicMedia" => "includes generative AI".to_string(),
                other => other.to_string(),
            });
        }
        parts.join(", ")
    }

    /// Whether the credentials declare the picture made, or partly made, by generative AI.
    pub fn says_generated(&self) -> bool {
        matches!(self.source_type.as_deref(), Some("trainedAlgorithmicMedia" | "compositeWithTrainedAlgorithmicMedia" | "compositeSynthetic"))
    }
}

/// The `cawg.training-mining` entries for the photo's AI terms.
pub fn training_entries(terms: AiTraining, contact: &str) -> serde_json::Value {
    let one = |use_: &str| match use_ {
        "constrained" => serde_json::json!({ "use": "constrained", "constraint_info": format!("Ask the photographer first: {contact}") }),
        u => serde_json::json!({ "use": u }),
    };
    let u = match terms {
        AiTraining::NotAllowed => "notAllowed",
        AiTraining::Ask => "constrained",
        AiTraining::Allowed => "allowed",
    };
    serde_json::json!({ "entries": {
        "cawg.ai_generative_training": one(u),
        "cawg.ai_training": one(u),
        "cawg.ai_inference": one(u),
        "cawg.data_mining": one(u),
    }})
}

/// Add signed Content Credentials to a framed file (`mime`: "image/jpeg" or "image/png").
/// Must be the last change to the file: the manifest's hash covers every other byte.
///
/// `parent`: the file the photo was framed from (its bytes and MIME type), when it carries
/// Content Credentials of its own (a camera that signs its photos, or an editor's export): they
/// go in as the parent ingredient, so the chain of provenance runs on through Rakkan. Parents
/// whose credentials don't check out are left out.
pub fn embed(file: &[u8], mime: &str, signed: &SignedRecord, key: &SigningKey, parent: Option<(&[u8], &str)>) -> Result<Vec<u8>, String> {
    let r = &signed.record;
    let signer = RakkanSigner::new(key, &r.photographer)?;
    let source_type: c2pa::DigitalSourceType = serde_json::from_value(serde_json::Value::String(r.capture.as_ref().and_then(|c| c.source_type.clone()).unwrap_or_else(|| "digitalCapture".into())))
        .unwrap_or(c2pa::DigitalSourceType::DigitalCapture);
    let title = r.title.clone().unwrap_or_else(|| format!("Framed photo {}", r.id));
    let definition = serde_json::json!({
        "title": title,
        "claim_generator_info": [{ "name": "Rakkan", "version": VERSION.trim() }],
    });
    let mut b = c2pa::Builder::default().with_definition(definition).map_err(|e| format!("Content Credentials: {e}"))?;
    let c = |e: c2pa::Error| format!("Content Credentials: {e}");
    let parent = parent.filter(|(bytes, m)| read(bytes, m).is_some_and(|p| p.state != "invalid"));
    match parent {
        Some((bytes, m)) => {
            // an edit of the parent: the SDK records it as `c2pa.opened` on that ingredient
            b.set_intent(c2pa::BuilderIntent::Edit);
            let json = serde_json::json!({ "title": "the photo as it was before framing", "relationship": "parentOf" }).to_string();
            b.add_ingredient_from_stream(json, m, &mut Cursor::new(bytes.to_vec())).map_err(c)?;
        }
        None => {
            b.set_intent(c2pa::BuilderIntent::Create(source_type));
        }
    }
    b.add_action(serde_json::json!({
        "action": "c2pa.watermarked.unbound",
        "softwareAgent": { "name": "Rakkan", "version": VERSION.trim() },
        "description": "Invisible Rakkan watermark carrying the record ID, and a secret second mark",
    }))
    .map_err(c)?;
    b.add_assertion(TRAINING, &training_entries(r.ai_training, &r.contact)).map_err(c)?;
    let mut meta = serde_json::json!({
        "@context": { "dc": "http://purl.org/dc/elements/1.1/" },
        "dc:creator": [ r.photographer ],
        "dc:rights": format!("© {} ({}). AI training: {}.", r.photographer, r.contact, r.ai_training.describe()),
    });
    if let Some(t) = &r.title {
        meta["dc:title"] = serde_json::Value::String(t.clone());
    }
    b.add_assertion("cawg.metadata", &meta).map_err(c)?;
    let record_json = serde_json::to_vec(signed).map_err(|e| e.to_string())?;
    b.add_assertion(
        RAKKAN_ASSERTION,
        &serde_json::json!({
            "record_id": r.id,
            "public_key": r.public_key,
            "record_sha256": hex::encode(Sha256::digest(&record_json)),
            "fingerprint_sha256": r.fingerprint_sha256,
            "registry": "local; the public registry is planned (#8)",
        }),
    )
    .map_err(c)?;
    let mut src = Cursor::new(file.to_vec());
    let mut dest = Cursor::new(Vec::with_capacity(file.len() + 64 * 1024));
    b.sign(&signer, mime, &mut src, &mut dest).map_err(c)?;
    Ok(dest.into_inner())
}

/// Read the Content Credentials in a file, if it has any (`mime` as for `embed`).
pub fn read(bytes: &[u8], mime: &str) -> Option<Credentials> {
    let reader = c2pa::Reader::from_context(c2pa::Context::new()).with_stream(mime, Cursor::new(bytes)).ok()?;
    let m = reader.active_manifest()?;
    let state = match reader.validation_state() {
        c2pa::ValidationState::Trusted => "trusted",
        c2pa::ValidationState::Valid => "valid",
        _ => "invalid",
    };
    let mut out = Credentials {
        state: state.into(),
        signer: m.signature_info().and_then(|s| s.common_name.clone().or_else(|| s.issuer.clone())),
        made_by: m.claim_generator_info.as_ref().and_then(|g| g.first()).map(|g| g.name.clone()),
        ..Default::default()
    };
    // the SDK's codes for what failed (untrusted signers are expected: not a failure here)
    if let Some(st) = reader.validation_status() {
        out.problems = st.iter().map(|s| s.code().to_string()).filter(|c| !c.contains("untrusted")).collect();
    }
    for a in m.assertions() {
        let Ok(v) = a.value() else { continue };
        let label = a.label();
        if label == TRAINING || label == "c2pa.training-mining" {
            let entries = v.get("entries");
            let get = |k: &str| entries.and_then(|e| e.get(k).or_else(|| e.get(k.replace("cawg.", "c2pa.")))).and_then(|e| e.get("use")).and_then(|u| u.as_str()).map(str::to_string);
            out.generative_training = get("cawg.ai_generative_training");
            out.training = get("cawg.ai_training");
        } else if label.starts_with("c2pa.actions") && out.source_type.is_none() {
            out.source_type = v
                .get("actions")
                .and_then(|a| a.as_array())
                .and_then(|a| a.iter().find_map(|x| x.get("digitalSourceType").and_then(|d| d.as_str())))
                .map(|d| d.rsplit('/').next().unwrap_or(d).to_string());
        } else if label == RAKKAN_ASSERTION {
            out.rakkan_record = v.get("record_id").and_then(|x| x.as_str()).map(str::to_string);
        }
    }
    Some(out)
}

/// The whole manifest store as JSON (for reports and tests), if the file has one.
pub fn report(bytes: &[u8], mime: &str) -> Option<String> {
    Some(c2pa::Reader::from_context(c2pa::Context::new()).with_stream(mime, Cursor::new(bytes)).ok()?.json())
}

/// The MIME type of a JPEG, PNG or TIFF file from its first bytes (what C2PA needs to read it).
pub fn mime_from_bytes(bytes: &[u8]) -> Option<&'static str> {
    match bytes.get(..4)? {
        [0xff, 0xd8, 0xff, _] => Some("image/jpeg"),
        [0x89, b'P', b'N', b'G'] => Some("image/png"),
        [b'I', b'I', 42, 0] | [b'M', b'M', 0, 42] => Some("image/tiff"),
        _ => None,
    }
}

/// The MIME type C2PA uses for a file Rakkan writes, from its extension.
pub fn mime_of(path: &std::path::Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        _ => None,
    }
}

/// Signs C2PA claims with the photographer's key and presents the locally issued certificates.
struct RakkanSigner {
    key: SigningKey,
    certs: Vec<Vec<u8>>,
}

impl RakkanSigner {
    fn new(key: &SigningKey, name: &str) -> Result<Self, String> {
        let (leaf, ca) = certificates(key, name);
        Ok(RakkanSigner { key: key.clone(), certs: vec![leaf, ca] })
    }
}

impl c2pa::Signer for RakkanSigner {
    fn sign(&self, data: &[u8]) -> c2pa::Result<Vec<u8>> {
        Ok(self.key.sign(data).to_bytes().to_vec())
    }
    fn alg(&self) -> c2pa::SigningAlg {
        c2pa::SigningAlg::Ed25519
    }
    fn certs(&self) -> c2pa::Result<Vec<Vec<u8>>> {
        Ok(self.certs.clone())
    }
    fn reserve_size(&self) -> usize {
        10_000 + self.certs.iter().map(Vec::len).sum::<usize>()
    }
}

/// The certificate authority's key for a photographer: derived from their key, so the same
/// authority comes back whenever the key does (restored from backups or recovery words).
fn authority_key(key: &SigningKey) -> SigningKey {
    let mut h = Sha256::new();
    h.update(b"Rakkan C2PA certificate authority v1");
    h.update(key.to_bytes());
    SigningKey::from_bytes(&h.finalize().into())
}

/// The photographer's certificate and their local authority's (DER), the same every time for the
/// same key and name. Valid from 2020 to 2099 (C2PA checks validity at signing and reading time;
/// a timestamp authority would let it be shorter, but needs the network).
pub fn certificates(key: &SigningKey, name: &str) -> (Vec<u8>, Vec<u8>) {
    let ca = authority_key(key);
    let ca_pub = ca.verifying_key().to_bytes();
    let leaf_pub = key.verifying_key().to_bytes();
    let ca_name = der::name(&format!("Rakkan authority for {name}"), "Rakkan (local authority)");
    let leaf_name = der::name(name, "Rakkan");
    let ca_id = key_id(&ca_pub);
    let ca_ext = vec![
        der::extension(der::OID_BASIC_CONSTRAINTS, true, &der::seq(&[der::boolean(true)])),
        der::extension(der::OID_KEY_USAGE, true, &der::bits(&[0x06], 1)), // keyCertSign, cRLSign
        der::extension(der::OID_SUBJECT_KEY_ID, false, &der::octets(&ca_id)),
    ];
    let ca_cert = der::certificate(&ca, &serial(b"ca", &ca_pub), &ca_name, &ca_name, &ca_pub, &ca_ext);
    let leaf_ext = vec![
        der::extension(der::OID_BASIC_CONSTRAINTS, true, &der::seq(&[])),
        der::extension(der::OID_KEY_USAGE, true, &der::bits(&[0x80], 7)), // digitalSignature
        der::extension(der::OID_EXT_KEY_USAGE, false, &der::seq(&[der::oid(der::OID_EMAIL_PROTECTION)])),
        der::extension(der::OID_SUBJECT_KEY_ID, false, &der::octets(&key_id(&leaf_pub))),
        der::extension(der::OID_AUTHORITY_KEY_ID, false, &der::seq(&[der::tagged_implicit(0, &ca_id)])),
    ];
    let leaf = der::certificate(&ca, &serial(name.as_bytes(), &leaf_pub), &ca_name, &leaf_name, &leaf_pub, &leaf_ext);
    (leaf, ca_cert)
}

fn key_id(public: &[u8; 32]) -> Vec<u8> {
    Sha256::digest(public).get(..20).map(<[u8]>::to_vec).unwrap_or_default()
}

/// A positive 16-byte serial number, fixed for the same inputs.
fn serial(what: &[u8], public: &[u8; 32]) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(what);
    h.update(public);
    let mut s = h.finalize().get(..16).map(<[u8]>::to_vec).unwrap_or_else(|| vec![1]);
    if let Some(first) = s.first_mut() {
        *first = (*first & 0x7f) | 0x01; // positive, no leading zero byte needed
    }
    s
}

/// Just enough DER to write X.509 certificates.
mod der {
    use ed25519_dalek::{Signer as _, SigningKey};

    pub const OID_ED25519: &[u64] = &[1, 3, 101, 112];
    pub const OID_CN: &[u64] = &[2, 5, 4, 3];
    pub const OID_O: &[u64] = &[2, 5, 4, 10];
    pub const OID_BASIC_CONSTRAINTS: &[u64] = &[2, 5, 29, 19];
    pub const OID_KEY_USAGE: &[u64] = &[2, 5, 29, 15];
    pub const OID_EXT_KEY_USAGE: &[u64] = &[2, 5, 29, 37];
    pub const OID_SUBJECT_KEY_ID: &[u64] = &[2, 5, 29, 14];
    pub const OID_AUTHORITY_KEY_ID: &[u64] = &[2, 5, 29, 35];
    pub const OID_EMAIL_PROTECTION: &[u64] = &[1, 3, 6, 1, 5, 5, 7, 3, 4];

    fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        let n = body.len();
        if n < 0x80 {
            out.push(n as u8);
        } else {
            let bytes: Vec<u8> = n.to_be_bytes().iter().copied().skip_while(|b| *b == 0).collect();
            out.push(0x80 | bytes.len() as u8);
            out.extend(bytes);
        }
        out.extend_from_slice(body);
        out
    }

    pub fn seq(items: &[Vec<u8>]) -> Vec<u8> {
        tlv(0x30, &items.concat())
    }
    fn set(items: &[Vec<u8>]) -> Vec<u8> {
        tlv(0x31, &items.concat())
    }
    pub fn boolean(v: bool) -> Vec<u8> {
        tlv(0x01, &[if v { 0xff } else { 0 }])
    }
    fn integer(v: &[u8]) -> Vec<u8> {
        tlv(0x02, v)
    }
    pub fn octets(v: &[u8]) -> Vec<u8> {
        tlv(0x04, v)
    }
    /// A BIT STRING of `v` with `unused` trailing bits.
    pub fn bits(v: &[u8], unused: u8) -> Vec<u8> {
        let mut b = vec![unused];
        b.extend_from_slice(v);
        tlv(0x03, &b)
    }
    fn utf8(s: &str) -> Vec<u8> {
        tlv(0x0c, s.as_bytes())
    }
    pub fn tagged_implicit(n: u8, v: &[u8]) -> Vec<u8> {
        tlv(0x80 | n, v)
    }
    fn explicit(n: u8, v: &[u8]) -> Vec<u8> {
        tlv(0xa0 | n, v)
    }
    pub fn oid(arcs: &[u64]) -> Vec<u8> {
        let mut body = Vec::new();
        let (a, b) = (arcs.first().copied().unwrap_or(0), arcs.get(1).copied().unwrap_or(0));
        let mut push = |mut v: u64| {
            let mut tmp = vec![(v & 0x7f) as u8];
            v >>= 7;
            while v > 0 {
                tmp.push(0x80 | (v & 0x7f) as u8);
                v >>= 7;
            }
            tmp.reverse();
            body.extend(tmp);
        };
        push(a * 40 + b);
        for &x in arcs.iter().skip(2) {
            push(x);
        }
        tlv(0x06, &body)
    }
    fn time(s: &str) -> Vec<u8> {
        // GeneralizedTime for 2050 and later, UTCTime before (RFC 5280)
        if s.starts_with("20") && s.get(..4).and_then(|y| y.parse::<u32>().ok()).is_some_and(|y| y < 2050) { tlv(0x17, s.get(2..).unwrap_or(s).as_bytes()) } else { tlv(0x18, s.as_bytes()) }
    }
    pub fn name(cn: &str, o: &str) -> Vec<u8> {
        seq(&[set(&[seq(&[oid(OID_CN), utf8(cn)])]), set(&[seq(&[oid(OID_O), utf8(o)])])])
    }
    pub fn extension(id: &[u64], critical: bool, value: &[u8]) -> Vec<u8> {
        let mut items = vec![oid(id)];
        if critical {
            items.push(boolean(true));
        }
        items.push(octets(value));
        seq(&items)
    }
    /// A v3 certificate for `subject_key`, signed with `issuer_key` (both Ed25519).
    pub fn certificate(issuer_key: &SigningKey, serial: &[u8], issuer: &[u8], subject: &[u8], subject_key: &[u8; 32], extensions: &[Vec<u8>]) -> Vec<u8> {
        let alg = seq(&[oid(OID_ED25519)]);
        let tbs = seq(&[
            explicit(0, &integer(&[2])),
            integer(serial),
            alg.clone(),
            issuer.to_vec(),
            seq(&[time("20200101000000Z"), time("20991231235959Z")]),
            subject.to_vec(),
            seq(&[alg.clone(), bits(subject_key, 0)]),
            explicit(3, &seq(extensions)),
        ]);
        let sig = issuer_key.sign(&tbs).to_bytes();
        seq(&[tbs, alg, bits(&sig, 0)])
    }
}

#[cfg(test)]
mod tests {
    /// Known answer: the authority's derivation label must never change, or the same key would
    /// get a different authority.
    #[test]
    fn authority_derivation_is_unchanged() {
        let k = super::authority_key(&ed25519_dalek::SigningKey::from_bytes(&[5; 32]));
        assert_eq!(hex::encode(k.to_bytes()), "dc43f05b343a77db7704110420f9e88eaff67ccf4b0b08b9decf2c8e5dc0cc75");
    }

    use super::*;

    #[test]
    fn certificates_parse_and_chain() {
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let (leaf, ca) = certificates(&key, "Ann Example");
        // the same every time
        assert_eq!(certificates(&key, "Ann Example"), (leaf.clone(), ca.clone()));
        let (_, l) = x509_parser::parse_x509_certificate(&leaf).unwrap();
        let (_, a) = x509_parser::parse_x509_certificate(&ca).unwrap();
        assert_eq!(l.issuer(), a.subject());
        assert_ne!(l.issuer(), l.subject());
        assert!(a.is_ca() && !l.is_ca());
        assert_eq!(l.public_key().subject_public_key.data.as_ref(), key.verifying_key().as_bytes());
        // each signed by the authority's key
        let ca_key = ed25519_dalek::VerifyingKey::from_bytes(a.public_key().subject_public_key.data.as_ref().try_into().unwrap()).unwrap();
        for c in [&l, &a] {
            let sig = ed25519_dalek::Signature::from_slice(c.signature_value.data.as_ref()).unwrap();
            assert!(ed25519_dalek::Verifier::verify(&ca_key, c.tbs_certificate.as_ref(), &sig).is_ok());
        }
        assert!(l.extended_key_usage().unwrap().unwrap().value.email_protection);
    }
}
