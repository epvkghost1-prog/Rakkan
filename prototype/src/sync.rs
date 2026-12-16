//! Talking to a public registry (#8): sync a photographer's signed items to it and keep the
//! receipts, look up a photo's terms, search with a copy. The registry's log key is pinned the
//! first time (in the local registry's `public-registry.json`), so a registry that changes its key
//! (or an impostor) is caught: every receipt is checked against the pinned key before it's kept.

use crate::ledger::TreeHead;
use crate::record::Registry;
use crate::registry_api::{self, SearchHit, UploadResponse};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Items per upload request.
const CHUNK: usize = 200;
/// Largest response read.
const MAX_RESPONSE: u64 = 64 * 1024 * 1024;

/// The public registry this photographer syncs to, and its log key (pinned on first use).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pinned {
    pub url: String,
    pub log_key: String,
}

/// What a sync did.
#[derive(Debug, Default)]
pub struct SyncReport {
    /// Items logged now (with their receipts kept).
    pub logged: usize,
    /// Items the registry refused, with why.
    pub refused: Vec<(String, String)>,
    /// Items already synced before (not sent again).
    pub already: usize,
    pub tree_size: u64,
    pub log_key: String,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout(Duration::from_secs(120)).user_agent(concat!("rakkan/", env!("CARGO_PKG_VERSION"))).build()
}

fn base(url: &str) -> String {
    url.trim_end_matches('/').to_string()
}

fn read(resp: ureq::Response) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let mut out = Vec::new();
    resp.into_reader().take(MAX_RESPONSE).read_to_end(&mut out).map_err(|e| format!("the registry's answer was cut off: {e}"))?;
    Ok(out)
}

fn http_err(url: &str, e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, r) => {
            let body = r.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<serde_json::Value>(&body).ok().and_then(|v| v.get("error").and_then(|m| m.as_str()).map(str::to_string)).unwrap_or(body);
            format!("the registry at {url} said {code}: {msg}")
        }
        ureq::Error::Transport(t) => format!("can't reach the registry at {url}: {t}"),
    }
}

fn get_json<T: serde::de::DeserializeOwned>(url: &str) -> Result<T, String> {
    let r = agent().get(url).call().map_err(|e| http_err(url, e))?;
    serde_json::from_slice(&read(r)?).map_err(|e| format!("the registry at {url} sent something Rakkan doesn't understand: {e}"))
}

fn post_json<T: serde::de::DeserializeOwned>(url: &str, body: &impl Serialize) -> Result<T, String> {
    let bytes = serde_json::to_vec(body).map_err(|e| e.to_string())?;
    let r = agent().post(url).set("Content-Type", "application/json").send_bytes(&bytes).map_err(|e| http_err(url, e))?;
    serde_json::from_slice(&read(r)?).map_err(|e| format!("the registry at {url} sent something Rakkan doesn't understand: {e}"))
}

fn pin_path(reg: &Registry) -> std::path::PathBuf {
    reg.dir.join("public-registry.json")
}

/// The registry this photographer has synced to, if any.
pub fn pinned(reg: &Registry) -> Option<Pinned> {
    serde_json::from_str(&std::fs::read_to_string(pin_path(reg)).ok()?).ok()
}

/// Upload every signed item not yet synced and keep the receipts. The first sync pins the
/// registry's log key; later syncs refuse a registry whose key changed.
pub fn sync(reg: &Registry, url: &str) -> Result<SyncReport, String> {
    let url = base(url);
    let head: TreeHead = get_json(&format!("{url}/v1/head"))?;
    let log_key = match pinned(reg) {
        Some(p) if p.url == url && !p.log_key.eq_ignore_ascii_case(&head.log_key) => {
            return Err(format!(
                "the registry at {url} now signs with a different log key ({}… instead of {}…): Rakkan won't trust it until you check why",
                head.log_key.get(..16).unwrap_or(""),
                p.log_key.get(..16).unwrap_or("")
            ));
        }
        Some(p) if p.url == url => p.log_key,
        _ => {
            head.verify(&head.log_key)?;
            let p = Pinned { url: url.clone(), log_key: head.log_key.clone() };
            std::fs::write(pin_path(reg), serde_json::to_string_pretty(&p).map_err(|e| e.to_string())?).map_err(|e| format!("can't write {}: {e}", pin_path(reg).display()))?;
            p.log_key
        }
    };
    let all = reg.signed_items().len();
    let ups = registry_api::uploads(reg, false);
    let mut report = SyncReport { already: all.saturating_sub(ups.len()), log_key: log_key.clone(), tree_size: head.size, ..Default::default() };
    for chunk in ups.chunks(CHUNK) {
        let resp: UploadResponse = post_json(&format!("{url}/v1/items"), &serde_json::json!({ "uploads": chunk }))?;
        if !resp.log_key.eq_ignore_ascii_case(&log_key) {
            return Err("the registry answered with a different log key: nothing kept".into());
        }
        for (u, r) in chunk.iter().zip(resp.results) {
            match (r.receipt, r.error) {
                (Some(receipt), _) => match reg.keep_receipt(&u.item, &receipt, &log_key) {
                    Ok(()) => {
                        report.logged += 1;
                        report.tree_size = report.tree_size.max(receipt.tree_head.size);
                    }
                    Err(e) => report.refused.push((u.item.describe(), format!("the receipt didn't check out: {e}"))),
                },
                (None, e) => report.refused.push((u.item.describe(), e.unwrap_or_else(|| "no reason given".into()))),
            }
        }
    }
    Ok(report)
}

/// A photo's AI-training terms from the registry ("notAllowed", "constrained", "allowed").
pub fn terms(url: &str, record_id: &str) -> Result<String, String> {
    let v: serde_json::Value = get_json(&format!("{}/v1/terms/{record_id}", base(url)))?;
    v.get("ai_training").and_then(|t| t.as_str()).map(str::to_string).ok_or_else(|| "no terms in the answer".into())
}

/// Search the registry for the photo a copy shows (its fingerprint and a small grey copy are
/// sent; the photo isn't).
pub fn search(url: &str, img: &image::RgbImage) -> Result<Vec<SearchHit>, String> {
    #[derive(Deserialize)]
    struct Hits {
        hits: Vec<SearchHit>,
    }
    let h: Hits = post_json(&format!("{}/v1/search", base(url)), &registry_api::search_request(img))?;
    Ok(h.hits)
}

/// When a synced item existed by, from the registry's Bitcoin-confirmed stamps (#32): the
/// earliest confirmed stamp after the item, its proof, checked against the pinned log key and a
/// block explorer. (block height, block time in Unix seconds), or None while no stamp after the
/// item is confirmed yet (a few hours after it was logged).
pub fn dated(reg: &Registry, item: &crate::ledger::Item) -> Result<Option<(u64, u64)>, String> {
    let p = pinned(reg).ok_or("not synced to a public registry yet")?;
    let receipt = reg.receipt_for(item).ok_or("no receipt for it: sync first")?;
    let stamps: serde_json::Value = get_json(&format!("{}/v1/stamps", p.url))?;
    let sizes: Vec<u64> = stamps
        .get("stamps")
        .and_then(|s| s.as_array())
        .map(|a| a.iter().filter(|s| s.get("bitcoin_block").is_some_and(|b| !b.is_null())).filter_map(|s| s.get("size").and_then(|n| n.as_u64())).filter(|n| *n > receipt.leaf_index).collect())
        .unwrap_or_default();
    let Some(size) = sizes.into_iter().min() else { return Ok(None) };
    let v: serde_json::Value = get_json(&format!("{}/v1/proof?leaf={}&size={size}", p.url, hex::encode(item.leaf_hash())))?;
    let head: TreeHead = serde_json::from_value(v.get("head").cloned().unwrap_or_default()).map_err(|e| e.to_string())?;
    let proof: Vec<String> = serde_json::from_value(v.get("proof").cloned().unwrap_or_default()).map_err(|e| e.to_string())?;
    let ots = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, v.get("ots").and_then(|o| o.as_str()).unwrap_or("")).map_err(|e| e.to_string())?;
    let index = v.get("leaf_index").and_then(|i| i.as_u64()).ok_or("no leaf index in the answer")?;
    let r = crate::ledger::check_dated(item, index, &proof, &head, &ots, &p.log_key, &mut crate::ots::net::merkle_root_at)?;
    // keep the proof with the receipts, so it can be shown again later
    let dir = reg.dir.join("stamps");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(format!("{}.json", hex::encode(item.leaf_hash()))), serde_json::to_string_pretty(&v).unwrap_or_default());
    Ok(Some(r))
}
