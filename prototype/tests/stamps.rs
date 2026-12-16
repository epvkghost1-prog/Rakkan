//! OpenTimestamps for the ledger (#32), offline: a fake calendar stands in for the public ones.
#![cfg(feature = "registry")]

use rakkan::ledger::{Item, check_dated};
use rakkan::ops::{self, FrameOptions};
use rakkan::ots::{Attestation, Op, Timestamp};
use rakkan::record::{AiTraining, Registry};
use rakkan::registry_api::{self, Service, UploadResponse};
use sha2::Digest;
use std::sync::{Arc, Mutex};

/// A calendar: /digest answers "append a nonce, SHA-256, pending at me"; /timestamp/<c> answers
/// "SHA-256, in Bitcoin block 900000". Remembers the block's Merkle root.
fn fake_calendar() -> (String, Arc<Mutex<Option<[u8; 32]>>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr().to_ip().unwrap());
    let root = Arc::new(Mutex::new(None));
    let (me, r2) = (url.clone(), root.clone());
    std::thread::spawn(move || {
        for mut req in server.incoming_requests() {
            let mut body = Vec::new();
            let _ = std::io::Read::read_to_end(req.as_reader(), &mut body);
            let path = req.url().to_string();
            let mut out = Vec::new();
            if path == "/digest" {
                let after_append = [body.as_slice(), &[7u8; 8]].concat();
                let commitment = sha2::Sha256::digest(&after_append).to_vec();
                let t = Timestamp {
                    msg: body.clone(),
                    attestations: vec![],
                    ops: vec![(
                        Op::Append(vec![7; 8]),
                        Timestamp {
                            msg: after_append,
                            attestations: vec![],
                            ops: vec![(Op::Sha256, Timestamp { msg: commitment, attestations: vec![Attestation::Pending(me.clone())], ops: vec![] })],
                        },
                    )],
                };
                t.write(&mut out);
            } else if let Some(c) = path.strip_prefix("/timestamp/") {
                let c = hex::decode(c).unwrap();
                let block: [u8; 32] = sha2::Sha256::digest(&c).into();
                *r2.lock().unwrap() = Some(block);
                Timestamp { msg: c, attestations: vec![], ops: vec![(Op::Sha256, Timestamp { msg: block.to_vec(), attestations: vec![Attestation::Bitcoin(900_000)], ops: vec![] })] }.write(&mut out);
            }
            let _ = req.respond(tiny_http::Response::from_data(out));
        }
    });
    (url, root)
}

#[test]
fn the_ledger_is_stamped_and_a_record_dated_by_bitcoin() {
    rakkan::wm::set_id_bits(64);
    let d = std::env::temp_dir().join(format!("rakkan-stamps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let reg = Registry::open(&d.join("mine")).unwrap();
    let key = ops::create_key(&d.join("key.json"), "Ann Example", "ann@example.com").unwrap();
    rakkan::evidence::save_with_camera(
        &image::RgbImage::from_fn(600, 420, |x, y| image::Rgb([((x * 5) ^ (y * 11)) as u8, (x / 2) as u8, (y / 3) as u8])),
        &d.join("p.png"),
        &rakkan::evidence::test_camera(),
    )
    .unwrap();
    let opts = FrameOptions { terms: AiTraining::NotAllowed, title: None, strength: rakkan::wm::STRENGTH, original: None, details: Default::default() };
    let f = ops::frame(&d.join("p.png"), &d.join("p.jpg"), &key, &reg, &opts).unwrap();

    let svc = Service::open(&d.join("server")).unwrap();
    let ups = registry_api::uploads(&reg, false);
    let resp: UploadResponse = serde_json::from_slice(&svc.handle("POST", "/v1/items", &serde_json::to_vec(&serde_json::json!({ "uploads": ups })).unwrap()).body).unwrap();
    assert!(resp.results.iter().all(|r| r.receipt.is_some()));

    let (cal, block_root) = fake_calendar();
    assert_eq!(svc.stamp_now(&[&cal]).unwrap(), Some(1));
    assert_eq!(svc.stamp_now(&[&cal]).unwrap(), None, "nothing new to stamp");
    assert!(svc.stamps()[0].bitcoin_block.is_none() && svc.stamps()[0].pending == 1);
    // a calendar not on the allowlist isn't asked
    assert_eq!(svc.upgrade_stamps(&["https://elsewhere.example"]).unwrap(), 0);
    assert_eq!(svc.upgrade_stamps(&[&cal]).unwrap(), 1);
    assert_eq!(svc.stamps()[0].bitcoin_block, Some(900_000));

    // the photographer's check: leaf → stamped head → .ots → the block's Merkle root
    let item = Item::Record(f.signed.clone());
    let v: serde_json::Value = serde_json::from_slice(&svc.handle("GET", &format!("/v1/proof?leaf={}&size=1", hex::encode(item.leaf_hash())), b"").body).unwrap();
    let head: rakkan::ledger::TreeHead = serde_json::from_value(v["head"].clone()).unwrap();
    let proof: Vec<String> = serde_json::from_value(v["proof"].clone()).unwrap();
    let ots = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, v["ots"].as_str().unwrap()).unwrap();
    let root = block_root.lock().unwrap().unwrap();
    let mut block = |h: u64| -> Result<([u8; 32], u64), String> { if h == 900_000 { Ok((root, 1_762_150_000)) } else { Err("no such block".into()) } };
    assert_eq!(check_dated(&item, 0, &proof, &head, &ots, &resp.log_key, &mut block).unwrap(), (900_000, 1_762_150_000));
    // another block's root, another log's key, or another item: no date
    let mut other = |_h: u64| -> Result<([u8; 32], u64), String> { Ok(([1; 32], 0)) };
    assert!(check_dated(&item, 0, &proof, &head, &ots, &resp.log_key, &mut other).is_err());
    assert!(check_dated(&item, 0, &proof, &head, &ots, &"11".repeat(32), &mut block).is_err());
    let mut changed = f.signed.clone();
    changed.record.title = Some("changed".into());
    assert!(check_dated(&Item::Record(changed), 0, &proof, &head, &ots, &resp.log_key, &mut block).is_err());
    let _ = std::fs::remove_dir_all(&d);
}
