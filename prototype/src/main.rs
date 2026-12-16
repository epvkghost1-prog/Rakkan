use image::{DynamicImage, RgbImage};
use rakkan::{attacks::*, wm};
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // wmproto mark <in> <out.png> <id-hex> [strength]   |   wmproto read <file>...
    // (set WM_ID_BITS=64 for 64-bit IDs, for both marking and reading)
    if args[1] == "mark" {
        let mut img = image::open(&args[2]).unwrap().to_rgb8();
        let (w, h) = (img.width() as usize, img.height() as usize);
        let id = u64::from_str_radix(args[4].trim_start_matches("0x"), 16).unwrap();
        let s = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(wm::STRENGTH);
        wm::embed(&mut img, w, h, id, s);
        img.save(&args[3]).unwrap();
        return;
    }
    if args[1] == "read" {
        for f in &args[2..] {
            let img = image::open(f).unwrap().to_rgb8();
            let d = wm::detect(img.as_raw(), img.width() as usize, img.height() as usize);
            println!("{f}: {:?}", d);
        }
        return;
    }
    let dir = Path::new(&args[1]);
    let out = Path::new(&args[2]);
    let strength: f32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(3.0);
    std::fs::create_dir_all(out).unwrap();
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "png" || x == "jpg")).collect();
    files.sort();
    // WM_ATTACKS="social,crop 30" runs only the attacks whose names contain one of the words
    let atks: Vec<_> = match std::env::var("WM_ATTACKS") {
        Ok(f) => attacks().into_iter().filter(|(n, _)| f.split(',').any(|w| n.contains(w.trim()))).collect(),
        Err(_) => attacks(),
    };
    let mut ok = vec![0u32; atks.len()];
    let mut zs = vec![0f32; atks.len()];
    let mut false_pos = 0;
    println!("strength {strength}");
    for (fi, f) in files.iter().enumerate() {
        let orig = image::open(f).unwrap().to_rgb8();
        let (w, h) = (orig.width() as usize, orig.height() as usize);
        // false positives: the unmarked original
        let d0 = wm::detect(orig.as_raw(), w, h);
        if d0.id.is_some() {
            false_pos += 1;
        }
        let id: u64 = if wm::id_bits() == 64 { 0x0123_4567_89AB_CDEF ^ (fi as u64 * 0x9E37_79B9) } else { 0x00C0_FFEE ^ (fi as u64 * 7919) };
        let mut marked = orig.clone();
        // WM_WITH_SECRET=1: both marks, as Rakkan embeds them since #29
        let mask = if std::env::var_os("WM_WITH_SECRET").is_some() {
            wm::embed_with_secret(&mut marked, w, h, id, strength, 0x5ec2_e7ee_d000_0000 ^ fi as u64)
        } else {
            wm::embed(&mut marked, w, h, id, strength)
        };
        let p = psnr(&orig, &marked);
        println!("\n{}  id {id:#x}  PSNR {p:.1} dB  mean strength {mask:.2}  (unmarked: z {:.1} → {:?})", f.file_name().unwrap().to_string_lossy(), d0.sync_z, d0.id);
        marked.save(out.join(format!("marked-{fi}.png"))).unwrap();
        if fi == 0 {
            // difference ×20 around mid-grey, to see where the pattern went
            let mut diff = RgbImage::new(w as u32, h as u32);
            for (o, (a, b)) in diff.pixels_mut().zip(orig.pixels().zip(marked.pixels())) {
                for c in 0..3 {
                    o.0[c] = (128.0 + (b.0[c] as f32 - a.0[c] as f32) * 20.0).clamp(0.0, 255.0) as u8;
                }
            }
            diff.save(out.join("difference-x20.png")).unwrap();
            orig.save(out.join("original-0.png")).unwrap();
        }
        for (ai, (name, atk)) in atks.iter().enumerate() {
            let a = atk(&marked);
            let d = wm::detect(a.as_raw(), a.width() as usize, a.height() as usize);
            let good = d.id == Some(id);
            if good {
                ok[ai] += 1;
            }
            zs[ai] += d.sync_z;
            println!(
                "  {:<38} {:>4}×{:<4} {}  z {:5.1}  scale {:.3}  angle {:5.1}°  fixed {}",
                name,
                a.width(),
                a.height(),
                if good {
                    "✔"
                } else if d.id.is_some() {
                    "✘ WRONG ID"
                } else {
                    "✘"
                },
                d.sync_z,
                d.scale,
                d.angle,
                d.corrected
            );
            let _ = DynamicImage::ImageRgb8(a);
        }
    }
    let n = files.len() as f32;
    println!("\n=== summary over {} photos (strength {strength}) ===", files.len());
    for (ai, (name, _)) in atks.iter().enumerate() {
        println!("{:<38} {}/{}  mean z {:.1}", name, ok[ai], files.len(), zs[ai] / n);
    }
    println!("false positives on unmarked originals: {false_pos}/{}", files.len());
}
