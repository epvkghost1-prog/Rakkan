//! The public registry service (#8), built to the #15 decision: the ledger (an append-only
//! Merkle log of hashes, `ledger.rs`) is the forever proof, and the index behind it (a
//! [`Registry`], the same format as the photographer's local one) is the public reference.
//!
//! This module is the service's logic as plain request handling, with no web framework, so it
//! can be tested in-process; `rakkan-registry` serves it over HTTP. JSON API (v1):
//!
//! | method | path | what |
//! |---|---|---|
//! | POST | `/v1/items` | upload signed items (and a record's fingerprint and thumbnail); returns receipts |
//! | GET | `/v1/head` | the latest signed tree head |
//! | GET | `/v1/consistency?from=N` | proof the log only grew since size N |
//! | GET | `/v1/records/{id}` | a record, as it stands now, with its receipt |
//! | GET | `/v1/terms/{id}` | the photo's AI-training terms (for crawlers) |
//! | POST | `/v1/terms` | the same for up to 1,000 IDs: `{"ids": [...]}` |
//! | POST | `/v1/search` | find a record from a copy's fingerprint (and small grey copy) |
//! | POST | `/v1/check` | the same from a grey copy alone, at most 1,024 px long (the check page, #43) |
//! | GET | `/check` | the check-a-photo page: drop in a photo, see who owns it (#43) |
//! | GET | `/r/{id}` | the certificate page (HTML) |
//!
//! What it never holds: photos (only a 160 px grey thumbnail, for the picture check), and
//! secret-mark seeds (they stay with the photographer, #15). Verifying is free; the subscription
//! (#15) would gate uploads, which this prototype doesn't do yet.

use crate::fp;
use crate::ledger::{Item, Log, Receipt, TreeHead};
use crate::profile::write_json;
use crate::record::{AiTraining, Entry, Registry, StoredFingerprint, StoredThumb};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Most items in one upload, IDs in one terms query, and bytes in one request body.
pub const MAX_UPLOAD: usize = 500;
pub const MAX_TERMS: usize = 1000;
pub const MAX_BODY: usize = 32 * 1024 * 1024;
/// Longest side of the grey copy `/v1/check` takes: the fingerprint's standard size.
pub const CHECK_LONG: u32 = fp::CANON as u32;
/// Shortest long side it takes: less holds too little detail to match fairly.
pub const CHECK_SHORTEST: u32 = 64;

/// The check-a-photo page (#43). It makes the grey copy in the browser: the photo itself
/// never leaves the device.
const CHECK_PAGE: &str = include_str!("check_page.html");

/// One uploaded item, with a record's index data.
#[derive(Clone, Serialize, Deserialize)]
pub struct Upload {
    pub item: Item,
    /// For a record: its fingerprint (must hash to the record's `fingerprint_sha256`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<StoredFingerprint>,
    /// For a record: its 160 px grey thumbnail, for the picture check in search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<StoredThumb>,
}

#[derive(Serialize, Deserialize)]
pub struct UploadRequest {
    pub uploads: Vec<Upload>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UploadResult {
    pub item: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<Receipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UploadResponse {
    pub log_key: String,
    pub results: Vec<UploadResult>,
}

/// A copy to search for: its fingerprint, and optionally a grey copy (long side at most 768 px)
/// for the picture check and the layout fingerprint. Never the photo itself.
#[derive(Serialize, Deserialize)]
pub struct SearchRequest {
    pub fingerprint: StoredFingerprint,
    #[serde(default)]
    pub gray: Option<StoredThumb>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SearchHit {
    pub record_id: String,
    /// "fingerprint" or "layout".
    pub by: String,
    pub points: usize,
    pub agreement: Option<f32>,
    pub ai_training: String,
}

/// The AI-training terms in the words of the CAWG training-and-data-mining assertion (#36).
pub fn terms_word(t: AiTraining) -> &'static str {
    match t {
        AiTraining::NotAllowed => "notAllowed",
        AiTraining::Ask => "constrained",
        AiTraining::Allowed => "allowed",
    }
}

/// An HTTP-ish response: status, content type, body.
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    fn json<T: Serialize>(status: u16, v: &T) -> Response {
        Response { status, content_type: "application/json", body: serde_json::to_vec_pretty(v).unwrap_or_default() }
    }
    fn error(status: u16, msg: &str) -> Response {
        Response::json(status, &serde_json::json!({ "error": msg }))
    }
    fn html(body: String) -> Response {
        Response { status: 200, content_type: "text/html; charset=utf-8", body: body.into_bytes() }
    }
}

/// The service: the index and the ledger, in one folder (`index/` and `log/`).
pub struct Service {
    pub reg: Registry,
    pub log: std::sync::Mutex<Log>,
}

impl Service {
    pub fn open(dir: &Path) -> Result<Service, String> {
        Ok(Service { reg: Registry::open(&dir.join("index"))?, log: std::sync::Mutex::new(Log::open(&dir.join("log"))?) })
    }

    pub fn log_key(&self) -> String {
        self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner).public_key()
    }

    /// Handle one request. `body` is at most [`MAX_BODY`] bytes (the server enforces it).
    pub fn handle(&self, method: &str, path_and_query: &str, body: &[u8]) -> Response {
        let (path, query) = path_and_query.split_once('?').unwrap_or((path_and_query, ""));
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        match (method, parts.as_slice()) {
            ("POST", ["v1", "items"]) => match serde_json::from_slice::<UploadRequest>(body) {
                Ok(r) if r.uploads.len() > MAX_UPLOAD => Response::error(413, &format!("at most {MAX_UPLOAD} items per upload")),
                Ok(r) => Response::json(200, &self.upload(r.uploads)),
                Err(e) => Response::error(400, &format!("not an upload: {e}")),
            },
            ("GET", ["v1", "head"]) => match self.head() {
                Ok(h) => Response::json(200, &h),
                Err(e) => Response::error(500, &e),
            },
            ("GET", ["v1", "consistency"]) => {
                let from = query.split('&').find_map(|kv| kv.strip_prefix("from=")).and_then(|v| v.parse::<u64>().ok());
                let Some(from) = from else { return Response::error(400, "give ?from=<size>") };
                let log = self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if from > log.size() {
                    return Response::error(400, "the log was never that big");
                }
                match log.sign_head() {
                    Ok(h) => Response::json(200, &serde_json::json!({ "from": from, "proof": log.consistency(from), "head": h })),
                    Err(e) => Response::error(500, &e),
                }
            }
            ("GET", ["v1", "records", id]) => match self.record_json(id) {
                Some(v) => Response::json(200, &v),
                None => Response::error(404, "no record with that ID"),
            },
            ("GET", ["v1", "terms", id]) => match self.terms(id) {
                Some(t) => Response::json(200, &serde_json::json!({ "id": id, "ai_training": t })),
                None => Response::error(404, "no record with that ID"),
            },
            ("POST", ["v1", "terms"]) => {
                #[derive(Deserialize)]
                struct Ids {
                    ids: Vec<String>,
                }
                match serde_json::from_slice::<Ids>(body) {
                    Ok(q) if q.ids.len() > MAX_TERMS => Response::error(413, &format!("at most {MAX_TERMS} IDs per request")),
                    Ok(q) => {
                        let m: serde_json::Map<String, serde_json::Value> =
                            q.ids.iter().map(|id| (id.clone(), self.terms(id).map_or(serde_json::Value::Null, |t| serde_json::Value::String(t.into())))).collect();
                        Response::json(200, &serde_json::json!({ "terms": m }))
                    }
                    Err(e) => Response::error(400, &format!("give {{\"ids\": [...]}}: {e}")),
                }
            }
            ("POST", ["v1", "search"]) => match serde_json::from_slice::<SearchRequest>(body) {
                Ok(q) => Response::json(200, &serde_json::json!({ "hits": self.search(&q) })),
                Err(e) => Response::error(400, &format!("not a search: {e}")),
            },
            ("POST", ["v1", "check"]) => {
                #[derive(Deserialize)]
                struct Check {
                    gray: StoredThumb,
                }
                match serde_json::from_slice::<Check>(body) {
                    Ok(q) => match self.check(&q.gray) {
                        Ok(hits) => Response::json(200, &serde_json::json!({ "hits": hits })),
                        Err(e) => Response::error(400, &e),
                    },
                    Err(e) => Response::error(400, &format!("give {{\"gray\": {{\"width\", \"height\", \"data\"}}}}: {e}")),
                }
            }
            ("GET", ["check"]) => Response::html(CHECK_PAGE.to_string()),
            ("GET", ["v1", "stamps"]) => Response::json(200, &serde_json::json!({ "stamps": self.stamps() })),
            ("GET", ["v1", "stamps", size]) => match size.parse::<u64>().ok().and_then(|n| self.stamp_files(n)) {
                Some((head, ots)) => Response::json(200, &serde_json::json!({ "head": head, "ots": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, ots) })),
                None => Response::error(404, "no stamp for that size"),
            },
            ("GET", ["v1", "proof"]) => {
                let q = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k)).map(str::to_string);
                let (Some(leaf), Some(size)) = (q("leaf="), q("size=").and_then(|v| v.parse::<u64>().ok())) else { return Response::error(400, "give ?leaf=<hex>&size=<n>") };
                match self.proof_under_stamp(&leaf, size) {
                    Ok(v) => Response::json(200, &v),
                    Err(e) => Response::error(404, &e),
                }
            }
            ("GET", ["r", id]) => match self.certificate_page(id) {
                Some(h) => Response::html(h),
                None => Response::error(404, "no record with that ID"),
            },
            ("GET", [""]) => Response::html(format!(
                "<!doctype html><meta charset=utf-8><title>Rakkan registry</title><h1>Rakkan registry</h1><p><a href=\"/check\">Check a photo</a>: who owns it, and its AI terms.</p><p>{} items in the ledger. Log key <code>{}</code>.</p>",
                self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner).size(),
                self.log_key()
            )),
            _ => Response::error(404, "no such endpoint"),
        }
    }

    /// The latest tree head (signed now).
    pub fn head(&self) -> Result<TreeHead, String> {
        self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner).sign_head()
    }

    /// Check, store and log each item; one signed tree head covers the whole upload.
    pub fn upload(&self, uploads: Vec<Upload>) -> UploadResponse {
        let mut log = self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut placed: Vec<(String, Result<(u64, Item), String>)> = Vec::new();
        for u in uploads {
            let name = u.item.describe();
            let r = self.reg.import(&u).and_then(|()| log.append(&u.item).map(|i| (i, u.item)));
            placed.push((name, r));
        }
        let head = log.sign_head();
        let results = placed
            .into_iter()
            .map(|(item, r)| match (r, &head) {
                (Ok((i, it)), Ok(h)) => match log.receipt(i, h, &it) {
                    Ok(receipt) => UploadResult { item, receipt: Some(receipt), error: None },
                    Err(e) => UploadResult { item, receipt: None, error: Some(e) },
                },
                (Err(e), _) => UploadResult { item, receipt: None, error: Some(e) },
                (_, Err(e)) => UploadResult { item, receipt: None, error: Some(e.clone()) },
            })
            .collect();
        UploadResponse { log_key: log.public_key(), results }
    }

    fn entry(&self, id: &str) -> Option<Entry> {
        self.reg.get(u64::from_str_radix(id, 16).ok()?)
    }

    /// The photo's terms as they stand now (amendments applied).
    pub fn terms(&self, id: &str) -> Option<&'static str> {
        let e = self.entry(id)?;
        Some(terms_word(self.reg.current(&e.signed.record).ai_training))
    }

    fn receipt_of(&self, item: &Item) -> Option<Receipt> {
        let log = self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let i = log.index_of(&item.leaf_hash())?;
        let head = log.sign_head().ok()?;
        log.receipt(i, &head, item).ok()
    }

    fn record_json(&self, id: &str) -> Option<serde_json::Value> {
        let e = self.entry(id)?;
        let current = self.reg.current(&e.signed.record);
        let receipt = self.receipt_of(&Item::Record(e.signed.clone()));
        Some(serde_json::json!({
            "record": e.signed,
            "now": {
                "photographer": current.profile.as_ref().map(|p| p.name.clone()),
                "contact": current.profile.as_ref().map(|p| p.contact.clone()),
                "ai_training": terms_word(current.ai_training),
                "title": current.title,
                "held_by": current.held_by,
                "amendments": current.amendments.len(),
            },
            "receipt": receipt,
            "log_key": self.log_key(),
        }))
    }

    /// Records that a copy shows: by its fingerprint (confirmed by the picture check when a grey
    /// copy is given), else by the layout fingerprint of the grey copy.
    pub fn search(&self, q: &SearchRequest) -> Vec<SearchHit> {
        let query = q.fingerprint.to_fp();
        let gray = q.gray.as_ref().and_then(StoredThumb::to_gray).filter(|g| g.width.max(g.height) <= 1024);
        let indexed = self.reg.indexed();
        let mut hits: Vec<SearchHit> = Vec::new();
        for (e, rf) in indexed.iter() {
            let m = fp::compare(&query, rf);
            if !m.is_same() {
                continue;
            }
            let agreement = match (&gray, e.thumbnail.as_ref().and_then(StoredThumb::to_gray)) {
                (Some(g), Some(t)) => {
                    let k = fp::CANON as f64 / g.width.max(g.height).max(1) as f64;
                    let cc = (((g.width as f64 * k).round() as u32).max(1), ((g.height as f64 * k).round() as u32).max(1));
                    fp::picture_agreement(g, cc, &m, &t, (rf.width, rf.height))
                }
                _ => None,
            };
            if fp::confirmed(&m, agreement) {
                hits.push(SearchHit {
                    record_id: e.signed.record.id.clone(),
                    by: "fingerprint".into(),
                    points: m.inliers,
                    agreement,
                    ai_training: terms_word(self.reg.current(&e.signed.record).ai_training).into(),
                });
            }
        }
        if hits.is_empty()
            && let Some(g) = &gray
        {
            let small = shrink(g, fp::THUMB as u32);
            let lq = crate::layout::query(&small);
            for r in self.reg.layouts().iter() {
                let Some(m) = crate::layout::compare(&lq, &r.layout).filter(|m| m.distance <= crate::layout::CANDIDATE) else { continue };
                let Some((ag, _)) = crate::layout::agreement(&small, &r.thumb, &m) else { continue };
                if ag >= crate::ops::LAYOUT_AGREE
                    && let Some(e) = self.entry(&r.id)
                {
                    hits.push(SearchHit {
                        record_id: r.id.clone(),
                        by: "layout".into(),
                        points: 0,
                        agreement: Some(ag),
                        ai_training: terms_word(self.reg.current(&e.signed.record).ai_training).into(),
                    });
                }
            }
        }
        hits.sort_by(|a, b| b.points.cmp(&a.points).then(b.agreement.unwrap_or(0.0).total_cmp(&a.agreement.unwrap_or(0.0))));
        hits.truncate(10);
        hits
    }

    /// The check page's search (#43): find the photos a grey copy shows, from the copy alone.
    /// The copy is fingerprinted here and dropped; nothing of it is kept. Each hit carries what
    /// the page shows: the photographer and title as they stand now, the terms in words, when
    /// it was framed, its trust level and its certificate page.
    pub fn check(&self, gray: &StoredThumb) -> Result<Vec<serde_json::Value>, String> {
        let g = gray.to_gray().ok_or("the grey copy's data doesn't match its size")?;
        let long = g.width.max(g.height);
        if !(CHECK_SHORTEST..=CHECK_LONG).contains(&long) {
            return Err(format!("the grey copy must be {CHECK_SHORTEST} to {CHECK_LONG} pixels on its long side"));
        }
        let rgb = image::RgbImage::from_fn(g.width, g.height, |x, y| {
            let v = g.data.get((y * g.width + x) as usize).copied().unwrap_or(0);
            image::Rgb([v, v, v])
        });
        let q = SearchRequest { fingerprint: StoredFingerprint::from_fp(&fp::fingerprint(&rgb)), gray: Some(StoredThumb::from_gray(&shrink(&g, 768))) };
        Ok(self
            .search(&q)
            .into_iter()
            .filter_map(|h| {
                let e = self.entry(&h.record_id)?;
                let r = &e.signed.record;
                let c = self.reg.current(r);
                Some(serde_json::json!({
                    "record_id": h.record_id,
                    "by": h.by,
                    "points": h.points,
                    "agreement": h.agreement,
                    "ai_training": h.ai_training,
                    "ai_training_words": c.ai_training.describe(),
                    "photographer": c.profile.as_ref().map_or(r.photographer.as_str(), |p| p.name.as_str()),
                    "title": c.title,
                    "framed_at": r.framed_at,
                    "trust": r.trust().describe(),
                    "certificate": format!("/r/{}", h.record_id),
                }))
            })
            .collect())
    }

    /// The certificate page: the photo's record in plain words, as it stands now, with the
    /// signature and ledger checks.
    pub fn certificate_page(&self, id: &str) -> Option<String> {
        let e = self.entry(id)?;
        let r = &e.signed.record;
        let c = self.reg.current(r);
        let receipt = self.receipt_of(&Item::Record(e.signed.clone()));
        let name = c.profile.as_ref().map_or(r.photographer.as_str(), |p| p.name.as_str());
        let contact = c.profile.as_ref().map_or(r.contact.as_str(), |p| p.contact.as_str());
        let thumb = e.thumbnail.as_ref().and_then(StoredThumb::to_gray).and_then(|g| {
            let img = image::GrayImage::from_raw(g.width, g.height, g.data)?;
            let mut png = std::io::Cursor::new(Vec::new());
            img.write_to(&mut png, image::ImageFormat::Png).ok()?;
            Some(base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png.into_inner()))
        });
        let mut rows =
            vec![("Photographer", esc(name)), ("Contact", esc(contact)), ("AI training", format!("<strong>{}</strong>", esc(c.ai_training.describe()))), ("Trust", esc(r.trust().describe()))];
        if let Some(t) = &c.title {
            rows.insert(0, ("Title", esc(t)));
        }
        if let Some(cap) = &r.capture {
            rows.push(("Capture", esc(&cap.describe())));
        }
        for (k, v) in c.details.lines() {
            rows.push(("Detail", format!("{}: {}", esc(&k), esc(&v))));
        }
        rows.push(("Framed", esc(&r.framed_at)));
        rows.push(("Record ID", format!("<code>{}</code>", esc(&r.id))));
        rows.push(("Signature", if e.signed.verify().is_ok() { "valid".into() } else { "<strong>does not match: altered</strong>".into() }));
        rows.push((
            "Ledger",
            match &receipt {
                Some(rc) => format!("item {} of {} in the public ledger, checked against the log's signed root ({})", rc.leaf_index + 1, rc.tree_head.size, esc(&rc.tree_head.time)),
                None => "not in the ledger yet".into(),
            },
        ));
        if let Some(k) = &c.held_by {
            rows.push(("Key", format!("handed over to <code>{}…</code>", esc(k.get(..16).unwrap_or(k)))));
        }
        let table: String = rows.iter().map(|(k, v)| format!("<tr><th>{k}</th><td>{v}</td></tr>")).collect();
        let ask = format!("<p><a class=btn href=\"mailto:{}?subject={}\">Request permission</a></p>", esc(contact), esc(&format!("Permission to use photo {}", r.id)).replace(' ', "%20"));
        Some(format!(
            "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>Framed photo {id} · {name}</title>\
<style>body{{font:16px/1.5 system-ui,sans-serif;max-width:720px;margin:2rem auto;padding:0 16px;color:#1b1b1b;background:#fff}}@media(prefers-color-scheme:dark){{body{{color:#eee;background:#141414}}a{{color:#8cf}}}}\
img{{max-width:100%;border-radius:6px}}table{{border-collapse:collapse;width:100%}}th{{text-align:left;width:9em;vertical-align:top;padding:.35rem .5rem .35rem 0;font-weight:600}}td{{padding:.35rem 0}}tr+tr{{border-top:1px solid #8884}}.btn{{display:inline-block;padding:.5rem 1rem;border:1px solid currentColor;border-radius:6px;text-decoration:none}}</style>\
<h1>Framed photo</h1>{img}<table>{table}</table>{ask}<p><small>Checked by this registry. Anyone can check it again: the record is signed by the photographer's key, and the ledger receipt leads to a root signed by the log key <code>{log}</code>.</small></p></html>",
            id = esc(id),
            name = esc(name),
            img = thumb.map_or(String::new(), |b| format!("<p><img alt=\"thumbnail\" src=\"data:image/png;base64,{b}\"></p>")),
            log = esc(&self.log_key()),
        ))
    }
}

/// A stamped tree head, as `/v1/stamps` lists it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StampInfo {
    pub size: u64,
    pub root: String,
    pub time: String,
    /// The Bitcoin block it's in, once confirmed.
    pub bitcoin_block: Option<u64>,
    /// Calendars still waiting for Bitcoin.
    pub pending: usize,
}

impl Service {
    fn stamps_dir(&self) -> std::path::PathBuf {
        self.reg.dir.parent().unwrap_or(&self.reg.dir).join("stamps")
    }

    /// The stamped tree head of this size and its `.ots` proof.
    pub fn stamp_files(&self, size: u64) -> Option<(TreeHead, Vec<u8>)> {
        let d = self.stamps_dir();
        let head = serde_json::from_str(&std::fs::read_to_string(d.join(format!("{size:012}.json"))).ok()?).ok()?;
        Some((head, std::fs::read(d.join(format!("{size:012}.ots"))).ok()?))
    }

    /// Every stamped tree head, oldest first.
    pub fn stamps(&self) -> Vec<StampInfo> {
        let Ok(rd) = std::fs::read_dir(self.stamps_dir()) else { return Vec::new() };
        let mut sizes: Vec<u64> = rd.filter_map(|e| e.ok()).filter_map(|e| e.file_name().to_str()?.strip_suffix(".ots")?.parse().ok()).collect();
        sizes.sort_unstable();
        sizes
            .into_iter()
            .filter_map(|n| {
                let (head, ots) = self.stamp_files(n)?;
                let f = crate::ots::OtsFile::read(&ots).ok()?;
                let bitcoin_block = f.timestamp.all_attestations().into_iter().filter_map(|(_, a)| if let crate::ots::Attestation::Bitcoin(h) = a { Some(h) } else { None }).min();
                Some(StampInfo { size: n, root: head.root, time: head.time, bitcoin_block, pending: f.timestamp.pending().len() })
            })
            .collect()
    }

    /// Proof that a leaf is under a stamped tree head: the head, the inclusion proof and the
    /// `.ots`. With it, a photographer shows a record existed by that head's Bitcoin block.
    pub fn proof_under_stamp(&self, leaf_hex: &str, size: u64) -> Result<serde_json::Value, String> {
        let (head, ots) = self.stamp_files(size).ok_or("no stamp for that size")?;
        let leaf: crate::ledger::Hash = hex::decode(leaf_hex).ok().and_then(|v| v.try_into().ok()).ok_or("the leaf isn't 64 hex digits")?;
        let log = self.log.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let i = log.index_of(&leaf).ok_or("that item isn't in the ledger")?;
        if i >= size {
            return Err("that item came after this stamp".into());
        }
        let proof = log.inclusion(i, size).ok_or("the stamp is from another log")?;
        Ok(serde_json::json!({ "leaf_index": i, "proof": proof, "head": head, "ots": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, ots) }))
    }

    /// Stamp the ledger's current root with OpenTimestamps calendars, unless the last stamp
    /// already covers it. Returns the stamped size, if it stamped.
    #[cfg(feature = "sync")]
    pub fn stamp_now(&self, calendars: &[&str]) -> Result<Option<u64>, String> {
        let head = self.head()?;
        if head.size == 0 || self.stamps().last().is_some_and(|s| s.size == head.size) {
            return Ok(None);
        }
        let root = head.root_hash().ok_or("the tree head's root is damaged")?;
        let f = crate::ots::net::stamp(root, calendars)?;
        let d = self.stamps_dir();
        std::fs::create_dir_all(&d).map_err(|e| format!("can't create {}: {e}", d.display()))?;
        std::fs::write(d.join(format!("{:012}.ots", head.size)), f.write()).map_err(|e| e.to_string())?;
        write_json(d.join(format!("{:012}.json", head.size)), &head)?;
        Ok(Some(head.size))
    }

    /// Ask the calendars to complete every stamp still waiting for Bitcoin. Returns how many
    /// moved on.
    #[cfg(feature = "sync")]
    pub fn upgrade_stamps(&self, allowed: &[&str]) -> Result<usize, String> {
        let mut n = 0;
        for s in self.stamps().into_iter().filter(|s| s.bitcoin_block.is_none()) {
            let path = self.stamps_dir().join(format!("{:012}.ots", s.size));
            let mut f = crate::ots::OtsFile::read(&std::fs::read(&path).map_err(|e| e.to_string())?)?;
            if crate::ots::net::upgrade(&mut f, allowed)? > 0 {
                std::fs::write(&path, f.write()).map_err(|e| e.to_string())?;
                n += 1;
            }
        }
        Ok(n)
    }
}

impl Registry {
    /// Store an item uploaded to the public registry, after the checks the desktop applies to
    /// its own: a valid signature; a record's fingerprint matching it and its ID not taken by
    /// another record; an amendment only by a key that may amend the record at that time;
    /// nothing replacing what's already there. Uploading the same item again is fine.
    pub fn import(&self, u: &Upload) -> Result<(), String> {
        u.item.verify().map_err(|e| format!("{}: {e}", u.item.describe()))?;
        let same_or_new = |path: &std::path::Path, json: String| -> Result<bool, String> {
            match std::fs::read_to_string(path) {
                Ok(old) if serde_json::from_str::<serde_json::Value>(&old).ok() == serde_json::from_str::<serde_json::Value>(&json).ok() => Ok(false),
                Ok(_) => Err("something different is already registered in its place".into()),
                Err(_) => Ok(true),
            }
        };
        match &u.item {
            Item::Record(s) => {
                let r = &s.record;
                let id = u64::from_str_radix(&r.id, 16).map_err(|_| "the record ID isn't 16 hex digits")?;
                let f = u.fingerprint.as_ref().ok_or("a record needs its fingerprint")?;
                if f.hash() != r.fingerprint_sha256 {
                    return Err(format!("record {}: the fingerprint doesn't match the signed record", r.id));
                }
                if let Some(old) = self.get(id) {
                    return if old.signed.signature == s.signature { Ok(()) } else { Err(format!("record ID {} is already registered to another photo", r.id)) };
                }
                let thumb = u.thumbnail.clone().filter(|t| t.to_gray().is_some_and(|g| g.width.max(g.height) <= fp::THUMB as u32));
                self.put(id, &Entry { signed: s.clone(), fingerprint: f.clone(), thumbnail: thumb, secret: None, secret_from_words: false })
            }
            Item::Profile(p) => {
                p.data.validate()?;
                let path = self.profiles_dir(&p.data.public_key).join(format!("{:06}.json", p.data.version));
                if same_or_new(&path, serde_json::to_string(p).map_err(|e| e.to_string())?)? {
                    write_json(path, p)?;
                }
                Ok(())
            }
            Item::Amendment(a) => {
                let id = u64::from_str_radix(&a.data.record_id, 16).map_err(|_| "the record ID isn't 16 hex digits")?;
                let e = self.get(id).ok_or_else(|| format!("amendment to record {}: upload the record first", a.data.record_id))?;
                if !self.may_amend(&e.signed.record.public_key, &a.data.public_key, &a.data.amended_at) {
                    return Err(format!("amendment to record {}: that key can't change it", a.data.record_id));
                }
                let path = self.amendments_dir(&a.data.record_id).join(format!("{:06}.json", a.data.number));
                if same_or_new(&path, serde_json::to_string(a).map_err(|e| e.to_string())?)? {
                    write_json(path, a)?;
                }
                Ok(())
            }
            Item::Succession(s) => {
                if s.data.old_key == s.data.new_key {
                    return Err("a key can't be handed over to itself".into());
                }
                let path = self.succession_path(&s.data.old_key);
                if same_or_new(&path, serde_json::to_string(s).map_err(|e| e.to_string())?)? {
                    write_json(path, s)?;
                }
                Ok(())
            }
            Item::Takeover(t) => {
                chrono::DateTime::parse_from_rfc3339(&t.data.from).map_err(|_| "the takeover's date isn't valid")?;
                let short: String = t.data.new_key.chars().filter(char::is_ascii_hexdigit).take(8).collect();
                let path = self.takeovers_dir(&t.data.recovery_key).join(format!("{}-{short}.json", t.data.at.replace([':', '+'], "-")));
                if same_or_new(&path, serde_json::to_string(t).map_err(|e| e.to_string())?)? {
                    write_json(path, t)?;
                }
                Ok(())
            }
        }
    }
}

/// What Rakkan uploads from a photographer's registry: every signed item, records with their
/// fingerprints and thumbnails, and never a secret-mark seed. Items already synced (with a
/// receipt kept) are left out unless `all`.
pub fn uploads(reg: &Registry, all: bool) -> Vec<Upload> {
    let entries: std::collections::HashMap<String, Entry> = reg.all().into_iter().map(|e| (e.signed.record.id.clone(), e)).collect();
    reg.signed_items()
        .into_iter()
        .filter(|i| all || reg.receipt_for(i).is_none())
        .map(|item| {
            let e = match &item {
                Item::Record(s) => entries.get(&s.record.id),
                _ => None,
            };
            Upload { fingerprint: e.map(|e| e.fingerprint.clone()), thumbnail: e.and_then(|e| e.thumbnail.clone()), item }
        })
        .collect()
}

/// A search for a copy: its fingerprint and a grey copy at most 768 px long. The photo itself
/// never leaves the computer.
pub fn search_request(img: &image::RgbImage) -> SearchRequest {
    SearchRequest { fingerprint: StoredFingerprint::from_fp(&fp::fingerprint(img)), gray: Some(StoredThumb::from_gray(&fp::gray(img, 768))) }
}

/// Shrink a grey picture so its long side is at most `long` (area average).
fn shrink(g: &fp::Gray8, long: u32) -> fp::Gray8 {
    let (w, h) = (g.width.max(1), g.height.max(1));
    if w.max(h) <= long {
        return g.clone();
    }
    let k = long as f64 / w.max(h) as f64;
    let (nw, nh) = (((w as f64 * k).round() as u32).max(1), ((h as f64 * k).round() as u32).max(1));
    let mut data = vec![0u8; (nw * nh) as usize];
    for y in 0..nh {
        let (y0, y1) = ((y as f64 / k) as u32, (((y + 1) as f64 / k) as u32).clamp(1, h));
        for x in 0..nw {
            let (x0, x1) = ((x as f64 / k) as u32, (((x + 1) as f64 / k) as u32).clamp(1, w));
            let (mut s, mut n) = (0u64, 0u64);
            for yy in y0..y1.max(y0 + 1).min(h) {
                for xx in x0..x1.max(x0 + 1).min(w) {
                    s += g.data.get((yy * w + xx) as usize).copied().unwrap_or(0) as u64;
                    n += 1;
                }
            }
            if let Some(p) = data.get_mut((y * nw + x) as usize) {
                *p = (s / n.max(1)) as u8;
            }
        }
    }
    fp::Gray8 { width: nw, height: nh, data }
}

/// HTML-escape text.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}
