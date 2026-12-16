//! #5: `rakkan export` refuses a photo someone else has already framed, by its metadata, its
//! watermark or its fingerprint, and allows the photographer to re-frame their original (but not
//! a framed copy).

use image::{Rgb, RgbImage, imageops};
use std::path::{Path, PathBuf};
use std::process::Command;

fn rakkan(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_rakkan")).current_dir(dir).args(args).output().expect("run rakkan");
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// A textured test picture (blocks of varied brightness plus grain), different per seed.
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

fn scratch() -> PathBuf {
    let d = std::env::temp_dir().join(format!("rakkan-reframe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn already_framed_photos_are_refused_but_the_owner_may_reframe() {
    let d = scratch();
    let cam = rakkan::evidence::test_camera();
    rakkan::evidence::save_with_camera(&picture(1, 900, 640), &d.join("mine.png"), &cam).unwrap();
    rakkan::evidence::save_with_camera(&picture(2, 900, 640), &d.join("other.png"), &cam).unwrap();
    assert!(rakkan(&d, &["keygen", "--name", "Owner", "--contact", "owner@example.com", "--key", "owner.json"]).0);
    assert!(rakkan(&d, &["keygen", "--name", "Thief", "--contact", "thief@example.com", "--key", "thief.json"]).0);

    let (ok, out) = rakkan(&d, &["export", "mine.png", "framed.png", "--terms", "no", "--key", "owner.json"]);
    assert!(ok, "{out}");

    // the framed file itself (metadata intact): refused for someone else
    let (ok, out) = rakkan(&d, &["export", "framed.png", "stolen1.png", "--terms", "yes", "--key", "thief.json"]);
    assert!(!ok && out.contains("already framed by Owner") && out.contains("metadata"), "{out}");

    // a stripped, shrunk copy: refused by the watermark or the fingerprint
    let framed = image::open(d.join("framed.png")).unwrap().to_rgb8();
    imageops::resize(&framed, 630, 448, imageops::FilterType::Lanczos3).save(d.join("copy.png")).unwrap();
    let (ok, out) = rakkan(&d, &["export", "copy.png", "stolen2.png", "--terms", "yes", "--key", "thief.json"]);
    assert!(!ok && out.contains("already framed by Owner"), "{out}");

    // the owner may frame their own original again (new size or terms), but not a framed copy:
    // a second watermark on top would lower the quality
    let (ok, out) = rakkan(&d, &["export", "mine.png", "again.png", "--terms", "ask", "--key", "owner.json"]);
    assert!(ok && out.contains("you framed this photo before"), "{out}");
    let (ok, out) = rakkan(&d, &["export", "copy.png", "again2.png", "--terms", "ask", "--key", "owner.json"]);
    assert!(!ok && out.contains("Frame your original instead"), "{out}");

    // an unrelated photo is fine
    let (ok, out) = rakkan(&d, &["export", "other.png", "theirs.png", "--terms", "yes", "--key", "thief.json"]);
    assert!(ok, "{out}");
    let _ = std::fs::remove_dir_all(&d);
}
