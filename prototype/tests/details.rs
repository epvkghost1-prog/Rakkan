//! #28, #29, #30: extra fields, the secret mark, and details that change after framing.

use image::{Rgb, RgbImage};
use rakkan::evidence::{save_with_camera, test_camera};
use rakkan::ops::{self, FrameOptions, Outcome};
use rakkan::profile::{Amendment, Details, Field, Profile};
use rakkan::record::{AiTraining, KeyFile, Registry};
use rakkan::{attacks, wm};
use std::path::PathBuf;

/// A textured test picture, different per seed (as in tests/ops.rs).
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
    let d = std::env::temp_dir().join(format!("rakkan-details-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn opts(details: Details) -> FrameOptions {
    FrameOptions { terms: AiTraining::Ask, title: Some("Walls #3".into()), strength: wm::STRENGTH, original: None, details }
}

#[test]
fn details_profiles_and_amendments() {
    wm::set_id_bits(64);
    let d = scratch("flow");
    let reg = Registry::open(&d.join("registry")).unwrap();
    let key = ops::create_key(&d.join("key.json"), "Owner", "owner@example.com").unwrap();
    let other = ops::create_key(&d.join("other.json"), "Other", "other@example.com").unwrap();

    // a profile with open fields; the next frame uses its name
    let p = Profile {
        name: "Jo Owner".into(),
        contact: "owner@example.com".into(),
        website: Some("https://jo.example".into()),
        licence: Some("All rights reserved".into()),
        copyright: Some("© 2026 Jo Owner".into()),
        fields: vec![Field { label: "agency".into(), value: "none".into() }],
        ..Profile::from_key(&key)
    };
    assert_eq!(reg.update_profile(&key, p).unwrap().data.version, 1);

    // per-photo details, written into the record and the standard XMP fields
    save_with_camera(&picture(81, 900, 600), &d.join("IMG_0301.jpg"), &test_camera()).unwrap();
    let details = Details {
        caption: Some("Peeling paint on a <laneway> wall".into()),
        place: Some("Harbourtown, NSW".into()),
        licence: None,
        fields: vec![Field { label: "series".into(), value: "Walls".into() }, Field { label: "film".into(), value: "none (digital)".into() }],
    };
    let f = ops::frame(&d.join("IMG_0301.jpg"), &d.join("out/IMG_0301.jpg"), &key, &reg, &opts(details.clone())).unwrap();
    let r = &f.signed.record;
    assert_eq!(r.photographer, "Jo Owner");
    assert_eq!(r.details.as_ref(), Some(&details));
    let file = String::from_utf8_lossy(&std::fs::read(&f.output).unwrap()).to_string();
    for s in ["Peeling paint on a &lt;laneway&gt; wall", "Iptc4xmpCore:Location=\"Harbourtown, NSW\"", "xmpRights:WebStatement=\"https://jo.example\"", "© 2026 Jo Owner", "All rights reserved"] {
        assert!(file.contains(s), "missing {s} in the framed file's XMP");
    }
    // too many fields are refused before anything is framed
    let many = Details { fields: vec![Field { label: "a".into(), value: "b".into() }; 41], ..Default::default() };
    assert!(ops::frame(&d.join("IMG_0301.jpg"), &d.join("out/x.jpg"), &key, &reg, &opts(many)).unwrap_err().contains("at most"));

    // later: new details, and the terms of this photo changed by amendment
    let mut p2 = reg.latest_profile(&key.public).unwrap();
    p2.contact = "studio@jo.example".into();
    p2.socials = vec!["@jo.photos".into()];
    assert_eq!(reg.update_profile(&key, p2).unwrap().data.version, 2);
    let entry = reg.get(u64::from_str_radix(&r.id, 16).unwrap()).unwrap();
    let a = reg.amend(&key, &entry, Amendment { ai_training: Some(AiTraining::NotAllowed), ..Default::default() }).unwrap();
    assert_eq!(a.data.number, 1);
    // someone else's key can't
    assert!(reg.amend(&other, &entry, Amendment { ai_training: Some(AiTraining::Allowed), ..Default::default() }).unwrap_err().contains("another key"));
    // nor an empty change
    assert!(reg.amend(&key, &entry, Amendment::default()).unwrap_err().contains("nothing"));

    // Verify on a stripped copy shows the record as framed, plus what's true now
    let stripped = d.join("stripped.png");
    image::open(&f.output).unwrap().to_rgb8().save(&stripped).unwrap();
    let v = ops::verify(&stripped, &reg).unwrap();
    let text = v.text();
    assert!(matches!(v.outcome, Outcome::Framed { .. }), "{text}");
    for s in [
        "series        Walls",
        "place         Harbourtown, NSW",
        "contact       studio@jo.example",
        "@jo.photos",
        "AI training   NOT ALLOWED (changed; framed as ASK THE PHOTOGRAPHER FIRST)",
        "profile version 2",
    ] {
        assert!(text.contains(s), "missing “{s}” in:\n{text}");
    }
    let c = v.current.as_ref().unwrap();
    assert_eq!(c.ai_training, AiTraining::NotAllowed);
    assert_eq!(c.amendments.len(), 1);

    // a forged amendment file (signed by another key) is ignored
    let forged = rakkan::profile::Signed::sign(
        Amendment {
            record_id: r.id.clone(),
            public_key: other.public.clone(),
            number: 2,
            amended_at: "2026-11-01T12:00:00+08:00".into(),
            ai_training: Some(AiTraining::Allowed),
            ..Default::default()
        },
        &other,
    )
    .unwrap();
    let dir = reg.dir.join("amendments").join(&r.id);
    std::fs::write(dir.join("000002.json"), serde_json::to_string(&forged).unwrap()).unwrap();
    assert_eq!(reg.current(r).ai_training, AiTraining::NotAllowed);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_new_key_takes_over_and_the_old_one_stops() {
    wm::set_id_bits(64);
    let d = scratch("succession");
    let reg = Registry::open(&d.join("registry")).unwrap();
    let old = ops::create_key(&d.join("old.json"), "Owner", "owner@example.com").unwrap();
    save_with_camera(&picture(91, 900, 600), &d.join("IMG_0401.jpg"), &test_camera()).unwrap();
    let f = ops::frame(&d.join("IMG_0401.jpg"), &d.join("out/IMG_0401.jpg"), &old, &reg, &opts(Details::default())).unwrap();
    let entry = reg.get(u64::from_str_radix(&f.signed.record.id, 16).unwrap()).unwrap();

    let new = KeyFile::generate("Owner", "owner@example.com");
    reg.hand_over(&old, &new.public).unwrap();
    assert!(reg.hand_over(&old, &new.public).unwrap_err().contains("already"));
    assert_eq!(reg.holder(&old.public), new.public);
    // the new key can change the photo's record; the old one no longer can
    reg.amend(&new, &entry, Amendment { title: Some("Walls #3 (final)".into()), ..Default::default() }).unwrap();
    assert!(reg.amend(&old, &entry, Amendment { ai_training: Some(AiTraining::Allowed), ..Default::default() }).is_err());
    // an amendment the old key signs after the hand-over (forged by whoever took it) is ignored
    let late = rakkan::profile::Signed::sign(
        Amendment {
            record_id: entry.signed.record.id.clone(),
            public_key: old.public.clone(),
            number: 2,
            amended_at: "2999-01-01T00:00:00+00:00".into(),
            ai_training: Some(AiTraining::Allowed),
            ..Default::default()
        },
        &old,
    )
    .unwrap();
    std::fs::write(reg.dir.join("amendments").join(&entry.signed.record.id).join("000002.json"), serde_json::to_string(&late).unwrap()).unwrap();
    let c = reg.current(&entry.signed.record);
    assert_eq!(c.ai_training, AiTraining::Ask);
    assert_eq!(c.title.as_deref(), Some("Walls #3 (final)"));
    assert_eq!(c.held_by.as_deref(), Some(new.public.as_str()));
    let _ = std::fs::remove_dir_all(&d);
}

/// #29: each framed photo carries a secret mark only the registry can check. Removing the
/// public mark (anyone can: its key is public) leaves the secret one, found via the fingerprint.
#[test]
fn the_secret_mark_survives_removal_of_the_public_one() {
    wm::set_id_bits(64);
    let d = scratch("secret");
    let reg = Registry::open(&d.join("registry")).unwrap();
    let key = ops::create_key(&d.join("key.json"), "Owner", "owner@example.com").unwrap();
    save_with_camera(&picture(101, 1400, 950), &d.join("IMG_0501.jpg"), &test_camera()).unwrap();
    let f = ops::frame(&d.join("IMG_0501.jpg"), &d.join("out/IMG_0501.jpg"), &key, &reg, &opts(Details::default())).unwrap();
    let id = u64::from_str_radix(&f.signed.record.id, 16).unwrap();
    let entry = reg.get(id).unwrap();
    assert!(entry.secret.is_some(), "the registry keeps the seed");
    let file = String::from_utf8_lossy(&std::fs::read(&f.output).unwrap()).to_string();
    assert!(!file.contains(entry.secret.as_deref().unwrap()), "the seed never goes into the file");

    let v = ops::verify(&f.output, &reg).unwrap();
    assert!(v.secret.is_some_and(|z| z >= ops::SECRET_FOUND), "{}", v.text());

    // the subtraction attack: read the public ID and where its tile starts, embed the same
    // pattern there with the opposite sign
    let mut img = image::open(&f.output).unwrap().to_rgb8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let d0 = wm::detect(img.as_raw(), w, h);
    wm::embed_at(&mut img, w, h, d0.id.unwrap(), -wm::STRENGTH * wm::PUBLIC_SHARE, d0.tile_at);
    let attacked = d.join("attacked.png");
    img.save(&attacked).unwrap();
    let v = ops::verify(&attacked, &reg).unwrap();
    assert!(v.watermark.is_none(), "the public mark is gone: {}", v.text());
    assert!(matches!(&v.outcome, Outcome::Framed { how, .. } if how.contains("secret mark")), "{}", v.text());

    // and a shrunk, mirrored copy
    let small = attacks::mirror(&attacks::scale(&image::open(&f.output).unwrap().to_rgb8(), 0.6));
    small.save(d.join("small.png")).unwrap();
    let v = ops::verify(&d.join("small.png"), &reg).unwrap();
    assert!(v.secret.is_some_and(|z| z >= ops::SECRET_FOUND), "{}", v.text());

    // another photo's seed finds nothing in this one
    let mut wrong = entry.clone();
    wrong.secret = Some("0123456789abcdef".into());
    let copy = image::open(&f.output).unwrap().to_rgb8();
    let (m, mirrored) = ops::best_match(&copy, &entry.fingerprint.to_fp());
    let z = ops::secret_score(&copy, &m, mirrored, &wrong, 0x0123_4567_89ab_cdef).unwrap();
    assert!(z < 5.0, "wrong seed scored {z}");
    let _ = std::fs::remove_dir_all(&d);
}
