//! #4: verified frames from raw files. Synthetic raw files (written as DNGs) stand in for camera
//! originals: a sensor-like one passes the camera-raw checks; a JPEG wrapped as a raw, and an
//! already-developed (linear) DNG, fail them.
#![cfg(feature = "raw")]

use image::{Rgb, RgbImage};
use lightcraft_raw::{BlackLevel, Cfa, ColorData, DngWriteOptions, Metadata, OpcodeLists, Orientation, RawData, RawFormat, RawImage, Rect};
use rakkan::ops::{self, FrameOptions, Outcome};
use rakkan::record::{AiTraining, Registry, Trust};
use std::path::{Path, PathBuf};

const W: usize = 1800;
const H: usize = 1200;
const BLACK: f32 = 600.0;
const WHITE: f32 = 16383.0;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn gauss(&mut self) -> f64 {
        let (a, b) = (self.unit().max(1e-12), self.unit());
        (-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()
    }
}

/// A scene of colour blocks, fine grain on one half and a dark corner, different per seed.
fn scene(seed: u64) -> RgbImage {
    let mut r = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let blocks: Vec<(u32, u32, u32, u32, [u8; 3])> = (0..500)
        .map(|_| ((r.next() % W as u64) as u32, (r.next() % H as u64) as u32, 10 + (r.next() % 120) as u32, 10 + (r.next() % 80) as u32, [r.next() as u8, r.next() as u8, r.next() as u8]))
        .collect();
    RgbImage::from_fn(W as u32, H as u32, |x, y| {
        let mut c = [120u8, 110, 100];
        for (bx, by, bw, bh, col) in &blocks {
            if x >= *bx && x < bx + bw && y >= *by && y < by + bh {
                c = *col;
            }
        }
        // darker towards the bottom left, so there are shadows
        let k = (0.25 + 0.75 * ((x as f32 / W as f32) * 0.5 + (1.0 - y as f32 / H as f32) * 0.5)).min(1.0);
        // fine grain on the right half only: the left half has smooth areas, as photos do
        let g = if x as usize > W / 2 { ((x.wrapping_mul(7919) ^ y.wrapping_mul(104_729) ^ seed as u32) % 13) as f32 } else { 0.0 };
        Rgb(c.map(|v| ((v as f32 + g) * k).min(255.0) as u8))
    })
}

fn linear(v: u8) -> f32 {
    let s = v as f32 / 255.0;
    if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
}

fn raw_image(data: RawData, cpp: usize, cfa: Option<Cfa>) -> RawImage {
    let full = Rect::new(0, 0, W, H);
    RawImage {
        format: RawFormat::Dng,
        width: W,
        height: H,
        cpp,
        data,
        cfa,
        bits: 14,
        black: BlackLevel::uniform(BLACK),
        white: vec![WHITE],
        active_area: full,
        crop: full,
        orientation: Orientation::Normal,
        color: ColorData::default(),
        wb_multipliers: None,
        linearized: false,
        pixel_aspect: 1.0,
        opcodes: OpcodeLists::default(),
        metadata: Metadata { make: Some("Testcam".into()), model: Some("Testcam T1".into()), ..Default::default() },
        lens_metadata: Default::default(),
    }
}

/// A sensor-like RGGB raw of `img`: 14-bit, with shot noise and read noise. `noise: false`
/// spreads an 8-bit picture over 14 bits with no noise, as a JPEG wrapped as a raw would be.
fn bayer_dng(img: &RgbImage, noise: bool, seed: u64) -> Vec<u8> {
    let mut r = Rng(seed | 1);
    let mut data = vec![0u16; W * H];
    for y in 0..H {
        for x in 0..W {
            let ch = [[0, 1], [1, 2]][y % 2][x % 2];
            let lin = linear(img.get_pixel(x as u32, y as u32).0[ch]) as f64 * (WHITE - BLACK) as f64 * 0.9;
            let v = if noise { lin + (lin / 1.5 + 9.0).sqrt() * r.gauss() } else { lin };
            data[y * W + x] = (BLACK as f64 + v).round().clamp(0.0, WHITE as f64) as u16;
        }
    }
    let raw = raw_image(RawData::U16(data), 1, Cfa::bayer("RGGB"));
    lightcraft_raw::write_dng(&raw, &DngWriteOptions::default()).unwrap()
}

/// An already-developed DNG (three values per pixel): what a converter writes from a JPEG.
fn linear_dng(img: &RgbImage) -> Vec<u8> {
    let rgb: Vec<f32> = img.as_raw().iter().map(|&v| linear(v)).collect();
    lightcraft_raw::write_rendered_dng(W, H, &rgb, &lightcraft_color::SRGB, &Metadata::default(), None).unwrap()
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rakkan-raw-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write(d: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let p = d.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

#[test]
fn camera_raw_checks_pass_a_sensor_raw_and_catch_wrapped_jpegs() {
    let d = scratch("checks");
    let img = scene(1);
    let real = rakkan::raw::inspect(&write(&d, "real.dng", &bayer_dng(&img, true, 1)), Some(800), false).unwrap();
    assert!(real.genuine(), "{:?}", real.checks);
    assert_eq!(real.original.width, W as u32);
    assert_eq!(real.original.model.as_deref(), Some("Testcam T1"));

    // an 8-bit JPEG spread over a 14-bit mosaic: few levels, no sensor noise
    let jpeg = image::load_from_memory(&{
        let mut b = std::io::Cursor::new(Vec::new());
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut b, 90).encode_image(&img).unwrap();
        b.into_inner()
    })
    .unwrap()
    .to_rgb8();
    let wrapped = rakkan::raw::inspect(&write(&d, "wrapped.dng", &bayer_dng(&jpeg, false, 2)), Some(800), false).unwrap();
    assert!(!wrapped.genuine(), "{:?}", wrapped.checks);
    let failed: Vec<&str> = wrapped.checks.iter().filter(|c| c.passed == Some(false)).map(|c| c.name).collect();
    assert!(failed.contains(&"sensor levels") && failed.contains(&"sensor noise"), "{failed:?}");

    // developed pixels in a DNG: no colour-filter data
    let developed = rakkan::raw::inspect(&write(&d, "linear.dng", &linear_dng(&img)), Some(800), false).unwrap();
    assert!(!developed.genuine() && developed.checks.iter().any(|c| c.name == "sensor data" && c.passed == Some(false)), "{:?}", developed.checks);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn verified_frames_record_the_original_and_settle_disputes() {
    rakkan::wm::set_id_bits(64);
    let d = scratch("frames");
    let raw = write(&d, "IMG_0001.dng", &bayer_dng(&scene(3), true, 3));
    // the photographer's edit: the raw developed, cropped a little and shrunk, saved as JPEG
    let dev = ops::load(&raw).unwrap();
    let edit = image::imageops::resize(&image::imageops::crop_imm(&dev, 60, 40, 1600, 1100).to_image(), 1200, 825, image::imageops::FilterType::Lanczos3);
    let export = d.join("IMG_0001-edit.jpg");
    // an editor's export keeps the camera details
    rakkan::evidence::save_with_camera(&edit, &export, &rakkan::evidence::test_camera()).unwrap();

    let owner = ops::create_key(&d.join("owner.json"), "Owner", "owner@example.com").unwrap();
    let thief = ops::create_key(&d.join("thief.json"), "Thief", "thief@example.com").unwrap();
    let reg = Registry::open(&d.join("registry")).unwrap();
    let opts = |original: Option<PathBuf>| FrameOptions { terms: AiTraining::NotAllowed, title: None, strength: rakkan::wm::STRENGTH, original, details: Default::default() };

    // a different photo can't be passed off as made from this raw
    let other = d.join("other.jpg");
    rakkan::evidence::save_with_camera(&image::imageops::resize(&scene(4), 1200, 800, image::imageops::FilterType::Triangle), &other, &rakkan::evidence::test_camera()).unwrap();
    let e = ops::frame(&other, &d.join("other-framed.jpg"), &owner, &reg, &opts(Some(raw.clone()))).unwrap_err();
    assert!(e.contains("doesn't look like it was made from"), "{e}");

    // a thief frames the published JPEG first: self-declared
    let stolen = ops::frame(&export, &d.join("stolen.jpg"), &thief, &reg, &opts(None)).unwrap();
    assert_eq!(stolen.signed.record.trust(), Trust::SelfDeclared);
    // the owner, with the raw, is refused but told they outrank it
    let e = ops::frame(&export, &d.join("mine.jpg"), &owner, &reg, &opts(Some(raw.clone()))).unwrap_err();
    assert!(e.contains("already framed by Thief") && e.contains("outranks"), "{e}");
    // and Verify on the raw says the same
    let v = ops::verify(&raw, &reg).unwrap();
    let ev = v.raw.as_ref().unwrap();
    assert!(!ev.is_recorded_original && ev.finding.as_deref().is_some_and(|f| f.contains("outranks")), "{}", v.text());

    // in a fresh registry the owner's verified frame records the original
    let reg2 = Registry::open(&d.join("registry2")).unwrap();
    let mine = ops::frame(&export, &d.join("mine.jpg"), &owner, &reg2, &opts(Some(raw.clone()))).unwrap();
    let r = &mine.signed.record;
    assert_eq!(r.trust(), Trust::VerifiedOriginal);
    let c = r.capture.as_ref().unwrap();
    assert_eq!(c.basis, rakkan::evidence::Basis::RawFile);
    assert!(c.describe().starts_with("camera photo · Testcam T1"), "{}", c.describe());
    let o = r.original.as_ref().unwrap();
    assert_eq!(o.sha256, rakkan::raw::sha256_hex(&std::fs::read(&raw).unwrap()));
    assert!(o.export_agreement.is_some_and(|a| a >= 50), "{o:?}");
    assert!(mine.signed.verify().is_ok());
    // the framed copy verifies as a verified original; the raw is recognised as its original
    let v = ops::verify(&mine.output, &reg2).unwrap();
    assert!(matches!(&v.outcome, Outcome::Framed { signed, .. } if signed.record.trust() == Trust::VerifiedOriginal), "{}", v.text());
    let v = ops::verify(&raw, &reg2).unwrap();
    assert!(v.raw.as_ref().unwrap().is_recorded_original, "{}", v.text());
    // nobody else can frame from the same raw
    let e = ops::frame(&raw, &d.join("again.jpg"), &thief, &reg2, &opts(None)).unwrap_err();
    assert!(e.contains("already framed by Owner"), "{e}");

    // framing straight from the raw also makes a verified frame
    let reg3 = Registry::open(&d.join("registry3")).unwrap();
    let direct = ops::frame(&raw, &d.join("direct.jpg"), &owner, &reg3, &opts(None)).unwrap();
    assert_eq!(direct.signed.record.trust(), Trust::VerifiedOriginal);
    assert_eq!(direct.signed.record.width, W as u32);

    // a wrapped JPEG can't make a verified frame
    let fake = write(&d, "fake.dng", &bayer_dng(&dev, false, 9));
    let e = ops::frame(&fake, &d.join("fake.jpg"), &owner, &reg3, &opts(None)).unwrap_err();
    assert!(e.contains("camera-raw checks"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// A processed raw as a phone writes it (Apple ProRAW: #24): developed 16-bit RGB in a DNG, no
/// colour-filter data, with the phone's make and model.
fn processed_dng(img: &RgbImage, camera: bool) -> Vec<u8> {
    let data: Vec<u16> = img.as_raw().iter().map(|&v| (BLACK + linear(v) * (WHITE - BLACK) * 0.9).round() as u16).collect();
    let mut raw = raw_image(RawData::U16(data), 3, None);
    raw.metadata = if camera { Metadata { make: Some("Phonemaker".into()), model: Some("Phone 9 Pro".into()), ..Default::default() } } else { Metadata::default() };
    lightcraft_raw::write_dng(&raw, &DngWriteOptions::default()).unwrap()
}

#[test]
fn processed_raws_frame_self_declared_and_never_as_verified_originals() {
    rakkan::wm::set_id_bits(64);
    let d = scratch("processed");
    let key = ops::create_key(&d.join("key.json"), "Owner", "owner@example.com").unwrap();
    let reg = Registry::open(&d.join("registry")).unwrap();
    let opts = |original: Option<PathBuf>| FrameOptions { terms: AiTraining::NotAllowed, title: None, strength: rakkan::wm::STRENGTH, original, details: Default::default() };

    // a phone's processed raw frames, self-declared, labelled a computational capture by that phone
    let pro = write(&d, "IMG_3191.DNG", &processed_dng(&scene(5), true));
    let f = ops::frame(&pro, &d.join("pro.jpg"), &key, &reg, &opts(None)).unwrap();
    assert_eq!(f.signed.record.trust(), Trust::SelfDeclared);
    assert!(f.signed.record.original.is_none());
    let c = f.signed.record.capture.clone().unwrap();
    assert_eq!((c.source_type.as_deref(), c.model.as_deref()), (Some("computationalCapture"), Some("Phone 9 Pro")));
    assert!(f.note.as_deref().is_some_and(|n| n.contains("processed raw")), "{:?}", f.note);
    // checked in Verify, it's the framed photo's raw but not evidence of a camera original
    let v = ops::verify(&pro, &reg).unwrap();
    assert!(matches!(v.outcome, Outcome::Framed { .. }));
    assert!(v.raw.as_ref().and_then(|r| r.finding.as_deref()).is_some_and(|f| f.contains("processed raw")), "{}", v.text());
    // it is never accepted as the raw original behind an export
    let export = d.join("export.jpg");
    rakkan::evidence::save_with_camera(&ops::load(&pro).unwrap(), &export, &rakkan::evidence::test_camera()).unwrap();
    assert!(ops::frame(&export, &d.join("export-framed.jpg"), &key, &Registry::open(&d.join("registry2")).unwrap(), &opts(Some(pro.clone()))).unwrap_err().contains("camera-raw checks"));

    // floating-point developed data (a merged or converted DNG) counts as processed too
    let merged = write(&d, "merged.dng", &{
        let rgb: Vec<f32> = scene(6).as_raw().iter().map(|&v| linear(v)).collect();
        lightcraft_raw::write_rendered_dng(W, H, &rgb, &lightcraft_color::SRGB, &Metadata { make: Some("Testcam".into()), model: Some("Testcam T1".into()), ..Default::default() }, None).unwrap()
    });
    assert_eq!(ops::frame(&merged, &d.join("merged.jpg"), &key, &reg, &opts(None)).unwrap().signed.record.trust(), Trust::SelfDeclared);

    // with no camera recorded, there's no evidence of a photo: refused as before (#20)
    let anon = write(&d, "anon.dng", &processed_dng(&scene(7), false));
    assert!(ops::frame(&anon, &d.join("anon.jpg"), &key, &reg, &opts(None)).unwrap_err().contains("camera-raw checks"));
    let _ = std::fs::remove_dir_all(&d);
}
