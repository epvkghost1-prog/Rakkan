//! The public registry service (#8) and its ledger (#15), in-process: sync a photographer's
//! registry, check the receipts, look up terms, search with a copy, show the certificate.

use image::{Rgb, RgbImage};
use rakkan::ledger::{Item, Receipt, verify_consistency};
use rakkan::ops::{self, FrameOptions};
use rakkan::record::{AiTraining, Registry};
use rakkan::registry_api::{self, Service, UploadResponse};
use std::path::PathBuf;

fn picture(seed: u64, w: u32, h: u32) -> RgbImage {
    let mut s = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let blocks: Vec<(u32, u32, u32, u32, u8)> =
        (0..260).map(|_| ((next() % w as u64) as u32, (next() % h as u64) as u32, 6 + (next() % 60) as u32, 6 + (next() % 40) as u32, (next() % 256) as u8)).collect();
    RgbImage::from_fn(w, h, |x, y| {
        let mut v = 120u8;
        for (bx, by, bw, bh, c) in &blocks {
            if x >= *bx && x < bx + bw && y >= *by && y < by + bh {
                v = *c;
            }
        }
        let g = ((x.wrapping_mul(7919) ^ y.wrapping_mul(104_729) ^ seed as u32) % 17) as u8;
        Rgb([v.saturating_add(g), v.saturating_add(g / 2), v.saturating_sub(g / 2)])
    })
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rakkan-registry-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn post(svc: &Service, path: &str, body: &impl serde::Serialize) -> serde_json::Value {
    let r = svc.handle("POST", path, &serde_json::to_vec(body).unwrap());
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    serde_json::from_slice(&r.body).unwrap()
}

#[test]
fn sync_receipts_terms_search_and_certificate() {
    rakkan::wm::set_id_bits(64);
    let d = scratch("sync");
    let reg = Registry::open(&d.join("mine")).unwrap();
    let key = ops::create_key(&d.join("key.json"), "Ann Example", "ann@example.com").unwrap();
    let mut ids = Vec::new();
    for (i, terms) in [(41u64, AiTraining::NotAllowed), (42, AiTraining::Ask)] {
        let src = d.join(format!("p{i}.png"));
        rakkan::evidence::save_with_camera(&picture(i, 900, 620), &src, &rakkan::evidence::test_camera()).unwrap();
        let opts = FrameOptions { terms, title: Some(format!("Walls {i}")), strength: rakkan::wm::STRENGTH, original: None, details: Default::default() };
        ids.push(ops::frame(&src, &d.join(format!("out/p{i}.jpg")), &key, &reg, &opts).unwrap());
    }
    // a later change of terms on the second photo
    let e2 = reg.get(u64::from_str_radix(&ids[1].signed.record.id, 16).unwrap()).unwrap();
    reg.amend(&key, &e2, rakkan::profile::Amendment { ai_training: Some(AiTraining::NotAllowed), ..Default::default() }).unwrap();

    // sync: every item gets a receipt the photographer can check with the log key alone
    let svc = Service::open(&d.join("server")).unwrap();
    let uploads = registry_api::uploads(&reg, false);
    assert_eq!(uploads.len(), 3, "two records and an amendment");
    assert!(uploads.iter().all(|u| !serde_json::to_string(&u).unwrap().contains("secret")), "no seeds leave the computer");
    let resp: UploadResponse = serde_json::from_value(post(&svc, "/v1/items", &serde_json::json!({ "uploads": uploads }))).unwrap();
    assert_eq!(resp.log_key, svc.log_key());
    for (u, r) in uploads.iter().zip(&resp.results) {
        let receipt = r.receipt.as_ref().unwrap_or_else(|| panic!("{}: {:?}", r.item, r.error));
        receipt.verify(&u.item, &resp.log_key).unwrap();
        reg.keep_receipt(&u.item, receipt, &resp.log_key).unwrap();
        // a receipt for one item doesn't vouch for another, nor under another log's key
        assert!(receipt.verify(&uploads[(uploads.iter().position(|x| x.item.leaf_hash() == u.item.leaf_hash()).unwrap() + 1) % 3].item, &resp.log_key).is_err());
        assert!(receipt.verify(&u.item, &"00".repeat(32)).is_err());
    }
    assert!(registry_api::uploads(&reg, false).is_empty(), "synced items aren't sent again");
    // Verify shows the receipt once the registry's key is pinned
    std::fs::write(reg.dir.join("public-registry.json"), serde_json::json!({ "url": "http://test", "log_key": resp.log_key }).to_string()).unwrap();
    let v = ops::verify(&ids[0].output, &reg).unwrap();
    assert!(v.text().contains("in the public ledger as item"), "{}", v.text());
    // sending them again changes nothing in the log
    let size = svc.head().unwrap().size;
    post(&svc, "/v1/items", &serde_json::json!({ "uploads": registry_api::uploads(&reg, true) }));
    assert_eq!(svc.head().unwrap().size, size);

    // terms for crawlers, with the amendment applied
    let one = svc.handle("GET", &format!("/v1/terms/{}", ids[1].signed.record.id), b"");
    assert!(String::from_utf8_lossy(&one.body).contains("notAllowed"));
    let bulk = post(&svc, "/v1/terms", &serde_json::json!({ "ids": [ids[0].signed.record.id, "0123456789abcdef"] }));
    assert_eq!(bulk["terms"][&ids[0].signed.record.id], "notAllowed");
    assert!(bulk["terms"]["0123456789abcdef"].is_null());

    // search with a re-shared copy (no watermark needed, no photo sent)
    let copy = rakkan::attacks::scale(&image::open(&ids[0].output).unwrap().to_rgb8(), 0.6);
    let hits = post(&svc, "/v1/search", &registry_api::search_request(&copy));
    assert_eq!(hits["hits"][0]["record_id"], ids[0].signed.record.id.as_str(), "{hits}");
    assert_eq!(hits["hits"][0]["by"], "fingerprint");
    let stranger = post(&svc, "/v1/search", &registry_api::search_request(&picture(99, 900, 620)));
    assert!(stranger["hits"].as_array().unwrap().is_empty(), "{stranger}");

    // the check page (#43): a grey copy alone, as the browser makes it, finds the photo and says
    // whose it is; a stranger finds nothing; a copy too big to be a grey copy is refused
    let grey = |img: &RgbImage, long: u32| serde_json::json!({ "gray": rakkan::record::StoredThumb::from_gray(&rakkan::fp::gray(img, long)) });
    let found = post(&svc, "/v1/check", &grey(&copy, registry_api::CHECK_LONG));
    assert_eq!(found["hits"][0]["record_id"], ids[0].signed.record.id.as_str(), "{found}");
    assert_eq!(found["hits"][0]["photographer"], "Ann Example");
    assert_eq!(found["hits"][0]["certificate"], format!("/r/{}", ids[0].signed.record.id));
    assert!(post(&svc, "/v1/check", &grey(&picture(99, 900, 620), registry_api::CHECK_LONG))["hits"].as_array().unwrap().is_empty());
    let wide = rakkan::fp::Gray8 { width: registry_api::CHECK_LONG + 1, height: 40, data: vec![128; (registry_api::CHECK_LONG as usize + 1) * 40] };
    let big = svc.handle("POST", "/v1/check", &serde_json::to_vec(&serde_json::json!({ "gray": rakkan::record::StoredThumb::from_gray(&wide) })).unwrap());
    assert_eq!(big.status, 400, "{}", String::from_utf8_lossy(&big.body));
    let page = String::from_utf8(svc.handle("GET", "/check", b"").body).unwrap();
    assert!(page.contains("/v1/check") && page.contains(&format!("const LONG = {};", registry_api::CHECK_LONG)), "the page and the service agree on the grey copy's size");

    // the record, as it stands now, and its certificate page
    let rec = svc.handle("GET", &format!("/v1/records/{}", ids[1].signed.record.id), b"");
    let v: serde_json::Value = serde_json::from_slice(&rec.body).unwrap();
    assert_eq!(v["now"]["ai_training"], "notAllowed");
    let receipt: Receipt = serde_json::from_value(v["receipt"].clone()).unwrap();
    receipt.verify(&Item::Record(ids[1].signed.clone()), &svc.log_key()).unwrap();
    let page = String::from_utf8(svc.handle("GET", &format!("/r/{}", ids[0].signed.record.id), b"").body).unwrap();
    assert!(page.contains("Ann Example") && page.contains("NOT ALLOWED") && page.contains("in the public ledger") && page.contains("data:image/png"), "{page}");

    // the log only grew: a consistency proof from the first size checks out
    let head1 = svc.head().unwrap();
    let e1 = reg.get(u64::from_str_radix(&ids[0].signed.record.id, 16).unwrap()).unwrap();
    reg.amend(&key, &e1, rakkan::profile::Amendment { title: Some("Walls 41 (final)".into()), ..Default::default() }).unwrap();
    post(&svc, "/v1/items", &serde_json::json!({ "uploads": registry_api::uploads(&reg, false) }));
    let c: serde_json::Value = serde_json::from_slice(&svc.handle("GET", &format!("/v1/consistency?from={}", head1.size), b"").body).unwrap();
    let proof: Vec<[u8; 32]> = c["proof"].as_array().unwrap().iter().map(|h| hex::decode(h.as_str().unwrap()).unwrap().try_into().unwrap()).collect();
    let head2: rakkan::ledger::TreeHead = serde_json::from_value(c["head"].clone()).unwrap();
    assert!(head2.size > head1.size);
    assert!(verify_consistency(head1.size, head2.size, &head1.root_hash().unwrap(), &head2.root_hash().unwrap(), &proof));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_registry_refuses_forgeries() {
    rakkan::wm::set_id_bits(64);
    let d = scratch("forgery");
    let reg = Registry::open(&d.join("mine")).unwrap();
    let key = ops::create_key(&d.join("key.json"), "Ann Example", "ann@example.com").unwrap();
    let other = ops::create_key(&d.join("other.json"), "Mallory", "m@example.com").unwrap();
    rakkan::evidence::save_with_camera(&picture(51, 800, 560), &d.join("p.png"), &rakkan::evidence::test_camera()).unwrap();
    let opts = FrameOptions { terms: AiTraining::NotAllowed, title: None, strength: rakkan::wm::STRENGTH, original: None, details: Default::default() };
    let f = ops::frame(&d.join("p.png"), &d.join("p.jpg"), &key, &reg, &opts).unwrap();
    let svc = Service::open(&d.join("server")).unwrap();
    let mut ups = registry_api::uploads(&reg, false);
    let good = ups.remove(0);

    let errors = |ups: Vec<registry_api::Upload>| -> Vec<String> {
        let r: UploadResponse = serde_json::from_value(post(&svc, "/v1/items", &serde_json::json!({ "uploads": ups }))).unwrap();
        r.results.into_iter().map(|r| r.error.unwrap_or_default()).collect()
    };
    // an altered record (terms flipped after signing)
    let mut altered = good.clone();
    if let Item::Record(s) = &mut altered.item {
        s.record.ai_training = AiTraining::Allowed;
    }
    // a record with someone else's fingerprint
    let mut wrong_fp = good.clone();
    wrong_fp.fingerprint = Some(rakkan::record::StoredFingerprint::from_fp(&rakkan::fp::fingerprint(&picture(52, 800, 560))));
    let errs = errors(vec![altered, wrong_fp]);
    assert!(errs[0].to_lowercase().contains("signature"), "{errs:?}");
    assert!(errs[1].contains("fingerprint"), "{errs:?}");
    assert_eq!(svc.head().unwrap().size, 0, "nothing was logged");

    // the real one goes in; then another photo can't take its ID, and a stranger can't amend it
    assert_eq!(errors(vec![good.clone()]), vec![String::new()]);
    let mut theft = f.signed.record.clone();
    theft.photographer = "Mallory".into();
    theft.public_key = other.public.clone();
    let stolen = rakkan::record::SignedRecord::sign(theft, &other.signing_key().unwrap());
    let am = rakkan::profile::Signed::sign(
        rakkan::profile::Amendment {
            record_id: f.signed.record.id.clone(),
            public_key: other.public.clone(),
            number: 1,
            amended_at: "2026-11-03T12:00:00+08:00".into(),
            ai_training: Some(AiTraining::Allowed),
            ..Default::default()
        },
        &other,
    )
    .unwrap();
    let errs = errors(vec![registry_api::Upload { item: Item::Record(stolen), ..good.clone() }, registry_api::Upload { item: Item::Amendment(am), fingerprint: None, thumbnail: None }]);
    assert!(errs[0].contains("already registered"), "{errs:?}");
    assert!(errs[1].contains("can't change it"), "{errs:?}");
    // and the terms are still the photographer's
    assert!(String::from_utf8_lossy(&svc.handle("GET", &format!("/v1/terms/{}", f.signed.record.id), b"").body).contains("notAllowed"));
    // bad requests get errors, not crashes
    assert_eq!(svc.handle("POST", "/v1/items", b"{not json").status, 400);
    assert_eq!(svc.handle("GET", "/v1/records/zz", b"").status, 404);
    assert_eq!(svc.handle("GET", "/v1/consistency?from=999", b"").status, 400);
    assert_eq!(svc.handle("GET", "/nowhere", b"").status, 404);
    let _ = std::fs::remove_dir_all(&d);
}
