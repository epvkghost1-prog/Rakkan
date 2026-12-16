//! #42: the evidence pack for a copy of a framed photo.

use image::{Rgb, RgbImage};
use rakkan::ops::{self, FrameOptions};
use rakkan::record::{AiTraining, Registry};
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
    let d = std::env::temp_dir().join(format!("rakkan-pack-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn a_copy_gets_a_pack_with_the_record_attached_and_never_the_original() {
    rakkan::wm::set_id_bits(64);
    let d = scratch("copy");
    rakkan::evidence::save_with_camera(&picture(11, 1000, 700), &d.join("mine.png"), &rakkan::evidence::test_camera()).unwrap();
    let key = ops::create_key(&d.join("key.json"), "Ngaio Example", "ngaio@example.com").unwrap();
    let reg = Registry::open(&d.join("registry")).unwrap();
    let f = ops::frame(
        &d.join("mine.png"),
        &d.join("mine-framed.jpg"),
        &key,
        &reg,
        &FrameOptions { terms: AiTraining::NotAllowed, title: Some("Harbour".into()), strength: rakkan::wm::STRENGTH, original: None, details: Default::default() },
    )
    .unwrap();
    let copies = ops::make_test_copies(&f.output, &d.join("copies")).unwrap();
    let social = &copies.iter().find(|(k, _)| k == "social media").unwrap().1;
    let mirrored = &copies.iter().find(|(k, _)| k == "mirrored").unwrap().1;

    for (copy, framed) in [(social, None), (mirrored, Some(f.output.as_path()))] {
        let pack = rakkan::pack::build(copy, &reg, framed, None).unwrap();
        let pdf = &pack.pdf;
        assert!(pdf.starts_with(b"%PDF-"));
        // the record, its terms and the attachments anyone can re-check
        for needle in [b"Ngaio Example".as_slice(), b"NOT ALLOWED", f.signed.record.id.as_bytes(), b"record.json", b"verify-report.txt"] {
            assert!(contains(pdf, needle), "{} missing from the pack of {}", String::from_utf8_lossy(needle), copy.display());
        }
        // the match is drawn: one stroked line per drawn pair joins the two pictures
        assert!(pack.verification.fingerprint.is_some_and(|(pts, ..)| pts >= rakkan::fp::MIN_INLIERS));
        assert!(pdf.windows(3).filter(|w| w == b" l\n").count() >= rakkan::fp::MIN_INLIERS);
        assert_eq!(pack.notes.iter().any(|n| n.contains("thumbnail")), framed.is_none());
    }

    // the original is never shown: neither its file nor a framed copy of another photo
    let err = rakkan::pack::build(social, &reg, Some(&d.join("mine.png")), None).err().unwrap();
    assert!(err.contains("never the original"), "{err}");
    // a photo with no Frame gets no pack
    picture(12, 1000, 700).save(d.join("other.png")).unwrap();
    assert!(rakkan::pack::build(&d.join("other.png"), &reg, None, None).err().unwrap().contains("no evidence pack"));
    // a failed Bitcoin check leaves the date out with a note instead of failing the pack
    let offline = |_: &rakkan::record::SignedRecord| -> Result<Option<(u64, u64)>, String> { Err("offline".into()) };
    let pack = rakkan::pack::build(social, &reg, None, Some(&offline)).unwrap();
    assert!(pack.notes.iter().any(|n| n.contains("Bitcoin date")));
    let _ = std::fs::remove_dir_all(&d);
}
