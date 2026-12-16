//! The operations the desktop app uses: frame, make test copies, verify them, and the
//! false-match scan with progress and cancel.

use image::{Rgb, RgbImage};
use rakkan::ops::{self, FrameOptions, Meta, Outcome};
use rakkan::record::{AiTraining, Registry};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// A textured test picture, different per seed (as in tests/reframe.rs).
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
    let d = std::env::temp_dir().join(format!("rakkan-ops-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn framed_photo_and_its_copies_verify() {
    rakkan::wm::set_id_bits(64);
    let d = scratch("verify");
    rakkan::evidence::save_with_camera(&picture(7, 1000, 700), &d.join("mine.png"), &rakkan::evidence::test_camera()).unwrap();
    let key = ops::create_key(&d.join("key.json"), "Owner", "owner@example.com").unwrap();
    // a second key at the same path is refused
    assert!(ops::create_key(&d.join("key.json"), "Owner", "owner@example.com").is_err());
    let reg = Registry::open(&d.join("registry")).unwrap();
    let f = ops::frame(
        &d.join("mine.png"),
        &d.join("out/mine-framed.jpg"),
        &key,
        &reg,
        &FrameOptions { terms: AiTraining::Ask, title: Some("Test".into()), strength: rakkan::wm::STRENGTH, original: None, details: Default::default() },
    )
    .unwrap();
    assert!(f.note.is_none());

    let v = ops::verify(&f.output, &reg).unwrap();
    assert_eq!(v.meta, Meta::Valid);
    assert!(v.pixels_identical && matches!(v.outcome, Outcome::Framed { .. }), "{}", v.text());

    let copies = ops::make_test_copies(&f.output, &d.join("copies")).unwrap();
    assert_eq!(copies.len(), ops::TEST_COPIES.len());
    for (kind, path) in &copies {
        if ["stripped", "social media", "white border, square", "crop 30%", "mirrored"].contains(&kind.as_str()) {
            let v = ops::verify(path, &reg).unwrap();
            assert!(matches!(v.outcome, Outcome::Framed { .. }), "{kind}: {}", v.text());
            assert_eq!(v.meta, Meta::Stripped, "{kind}");
            // the white square doesn't hide the watermark: it reads through the padding
            if kind == "white border, square" {
                assert!(v.watermark.is_some_and(|(id, ..)| format!("{id:016x}") == f.signed.record.id), "{}", v.text());
            }
        }
    }

    // an unrelated photo has no Frame; a raw file gets a clear error, not a crash
    picture(8, 1000, 700).save(d.join("other.png")).unwrap();
    assert!(matches!(ops::verify(&d.join("other.png"), &reg).unwrap().outcome, Outcome::NoFrame));
    std::fs::write(d.join("IMG_1.dng"), b"not really raw").unwrap();
    assert!(ops::verify(&d.join("IMG_1.dng"), &reg).unwrap_err().contains("raw"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn scan_reports_progress_and_can_be_cancelled() {
    let d = scratch("scan");
    for k in 0..3 {
        picture(20 + k, 640, 480).save(d.join(format!("p{k}.png"))).unwrap();
    }
    let calls = AtomicUsize::new(0);
    let r = ops::scan(
        &d,
        &|_, _| {
            calls.fetch_add(1, Ordering::Relaxed);
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(r.photos, 3);
    assert_eq!(r.comparisons, 3 * 2 * ops::SCAN_COPIES.len());
    assert_eq!(r.false_confirmed, 0, "{}", r.text());
    assert!(calls.load(Ordering::Relaxed) >= 6);
    assert!(ops::scan(&d, &|_, _| {}, &AtomicBool::new(true)).unwrap_err().contains("cancelled"));
    let _ = std::fs::remove_dir_all(&d);
}

/// #24: files with a raw camera file's name that really hold a JPEG (some exports and syncs keep
/// the original name) are read as the JPEG, framed self-declared with a note, verified, and
/// included in the scan; they can't stand in as a raw original.
#[test]
fn jpegs_named_as_raw_files_are_read_as_jpegs() {
    use rakkan::ops::Content;
    use rakkan::record::Trust;
    rakkan::wm::set_id_bits(64);
    // what the first bytes say
    assert_eq!(ops::sniff_bytes(&[0xFF, 0xD8, 0xFF, 0xE1, 0, 0]), Content::Jpeg);
    assert_eq!(ops::sniff_bytes(b"\x89PNG\r\n\x1a\n...."), Content::Png);
    assert_eq!(ops::sniff_bytes(b"RIFF\x10\0\0\0WEBPVP8 "), Content::Webp);
    assert_eq!(ops::sniff_bytes(b"\0\0\0\x18ftypheic\0\0\0\0"), Content::Heif);
    assert_eq!(ops::sniff_bytes(b"\0\0\0\x18ftypcrx \0\0\0\x01"), Content::Other, "a CR3 is a raw, not a HEIC");
    assert_eq!(ops::sniff_bytes(b"II*\0\x08\0\0\0"), Content::Other, "TIFF-based raws (NEF, DNG, CR2) stay raws");
    assert_eq!(ops::sniff_bytes(b"IIRO\x08\0\0\0"), Content::Other, "an ORF stays a raw");
    assert_eq!(ops::sniff_bytes(&[]), Content::Other);

    let d = scratch("disguised");
    let jpeg = rakkan::evidence::jpeg_with_camera(&picture(31, 1000, 700), &rakkan::evidence::test_camera()).unwrap();
    let dng = d.join("IMG_0042.DNG");
    std::fs::write(&dng, &jpeg).unwrap();
    std::fs::copy(&dng, d.join("P1010001.ORF")).unwrap();
    assert!(!ops::is_raw(&dng) && ops::has_raw_name(&dng));
    assert_eq!(ops::disguised_raw(&dng), Some(Content::Jpeg));
    assert!(ops::is_readable(&dng));
    assert_eq!(ops::load(&dng).unwrap().dimensions(), (1000, 700));

    // pairing doesn't treat it as a raw original
    let pairs = ops::pair_originals(std::slice::from_ref(&dng));
    assert_eq!(pairs, vec![(dng.clone(), None)]);

    let key = ops::create_key(&d.join("key.json"), "Owner", "owner@example.com").unwrap();
    let reg = Registry::open(&d.join("registry")).unwrap();
    let opts = |original: Option<PathBuf>| FrameOptions { terms: AiTraining::NotAllowed, title: None, strength: rakkan::wm::STRENGTH, original, details: Default::default() };
    let f = ops::frame(&dng, &d.join("out/IMG_0042-framed.jpg"), &key, &reg, &opts(None)).unwrap();
    assert_eq!(f.signed.record.trust(), Trust::SelfDeclared);
    let note = f.note.unwrap_or_default();
    assert!(note.contains("named .DNG but it's really a JPEG") && note.contains("self-declared"), "{note}");

    // verify reads it and says what it is
    let v = ops::verify(&dng, &reg).unwrap();
    assert!(v.warnings.iter().any(|w| w.contains("really a JPEG")), "{}", v.text());

    // it can't be given as the raw original of a photo
    let e = ops::frame(&d.join("out/IMG_0042-framed.jpg"), &d.join("out/again.jpg"), &key, &reg, &opts(Some(d.join("P1010001.ORF")))).unwrap_err();
    assert!(e.contains("really a JPEG") && e.contains("can't make a verified frame"), "{e}");

    // the scan counts them as photos instead of skipping them
    let files = ops::photos_in(&d).unwrap();
    assert!(files.contains(&dng) && files.contains(&d.join("P1010001.ORF")), "{files:?}");
    let _ = std::fs::remove_dir_all(&d);
}

/// #20: the evidence gate. Pictures with no camera details, screenshots and AI-marked files
/// aren't framed; a framed copy keeps the camera details (never GPS) and the signed record says
/// how the capture was established.
#[test]
fn only_pictures_with_evidence_of_a_camera_are_framed() {
    use rakkan::evidence::{self, Basis, CameraTags};
    rakkan::wm::set_id_bits(64);
    let d = scratch("evidence");
    let key = ops::create_key(&d.join("key.json"), "Owner", "owner@example.com").unwrap();
    let reg = Registry::open(&d.join("registry")).unwrap();
    let opts = FrameOptions { terms: AiTraining::NotAllowed, title: None, strength: rakkan::wm::STRENGTH, original: None, details: Default::default() };
    let frame = |name: &str| ops::frame(&d.join(name), &d.join(format!("out/{name}.jpg")), &key, &reg, &opts);

    // no metadata at all (an AI image saved plainly, a stripped download, a screen grab)
    picture(41, 900, 600).save(d.join("plain.png")).unwrap();
    let e = frame("plain.png").unwrap_err();
    assert!(e.contains("which camera"), "{e}");
    // a screenshot, by name, even with camera-like details
    let cam = CameraTags { make: Some("Apple".into()), model: Some("iPhone 15".into()), captured_at: Some("2026-09-02T18:04:11".into()), lens: Some("iPhone 15 back camera 6.86mm f/1.6".into()) };
    evidence::save_with_camera(&picture(42, 900, 600), &d.join("Screenshot 2026-09-02 at 18.04.11.png"), &cam).unwrap();
    assert!(frame("Screenshot 2026-09-02 at 18.04.11.png").unwrap_err().contains("screenshot"));
    // marked as AI-generated in its XMP
    let marked = record_xmp_with(&evidence::jpeg_with_camera(&picture(43, 900, 600), &cam).unwrap(), "trainedAlgorithmicMedia");
    std::fs::write(d.join("generated.jpg"), marked).unwrap();
    assert!(frame("generated.jpg").unwrap_err().contains("generated by AI"));
    // nothing was registered for the refused files
    assert!(reg.all().is_empty());

    // a camera photo is framed; the copy keeps its camera details
    evidence::save_with_camera(&picture(44, 900, 600), &d.join("IMG_0101.jpg"), &cam).unwrap();
    let f = frame("IMG_0101.jpg").unwrap();
    let c = f.signed.record.capture.clone().unwrap();
    assert_eq!((c.source_type.as_deref(), c.basis, c.model.as_deref()), (Some("digitalCapture"), Basis::CameraDetails, Some("iPhone 15")));
    let out = std::fs::read(&f.output).unwrap();
    let m = evidence::read(&out);
    assert_eq!((m.make.as_deref(), m.model.as_deref(), m.captured_at.as_deref()), (Some("Apple"), Some("iPhone 15"), Some("2026-09-02T18:04:11")));
    assert!(m.lens.as_deref().is_some_and(|l| l.contains("back camera")));
    assert_eq!(m.source_types, vec!["digitalCapture".to_string()]);
    assert!(!out.windows(3).any(|w| w == b"GPS"), "no GPS in a framed copy");
    let v = ops::verify(&f.output, &reg).unwrap();
    assert!(v.text().contains("camera photo · Apple iPhone 15"), "{}", v.text());
    let _ = std::fs::remove_dir_all(&d);
}

/// An XMP packet naming an IPTC digital source type, put into a JPEG.
fn record_xmp_with(jpeg: &[u8], source_type: &str) -> Vec<u8> {
    let xmp = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:Iptc4xmpExt="http://iptc.org/std/Iptc4xmpExt/2008-02-29/" Iptc4xmpExt:DigitalSourceType="http://cv.iptc.org/newscodes/digitalsourcetype/{source_type}"/></rdf:RDF></x:xmpmeta>"#
    );
    rakkan::record::insert_xmp(jpeg.to_vec(), &xmp).unwrap()
}

/// Phones save portraits sideways with an orientation tag: Rakkan turns them upright.
#[test]
fn photos_are_read_upright() {
    let d = scratch("orientation");
    let jpeg = rakkan::evidence::jpeg_with_camera(&picture(51, 300, 200), &rakkan::evidence::CameraTags::default()).unwrap();
    // EXIF with only Orientation = 6 (turn 90° clockwise to view)
    let mut tiff = b"II*\0\x08\0\0\0\x01\0".to_vec();
    tiff.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]);
    let file = rakkan::record::insert_exif(jpeg, &tiff).unwrap();
    std::fs::write(d.join("portrait.jpg"), file).unwrap();
    assert_eq!(ops::load(&d.join("portrait.jpg")).unwrap().dimensions(), (200, 300));
    let _ = std::fs::remove_dir_all(&d);
}

/// #23: what tells two near-identical pictures apart.
#[test]
fn burst_shots_are_told_apart_from_duplicates() {
    use rakkan::ops::{Shot, different_shots};
    let shot = |t: Option<&str>, f: &str| Shot { captured_at: t.map(String::from), file_name: Some(f.into()), raw_sha256: None };
    // close together: minutes apart, or nearby file numbers
    assert!(ops::taken_close_together(&shot(Some("2017-01-20T14:26:30.836"), "a.jpg"), &shot(Some("2017-01-20T14:27:47.836"), "b.jpg")));
    assert!(!ops::taken_close_together(&shot(Some("2017-01-20T14:26:30"), "a.jpg"), &shot(Some("2017-01-20T15:26:30"), "b.jpg")));
    assert!(ops::taken_close_together(&shot(None, "IMG_0042.jpg"), &shot(None, "IMG_0050.jpg")));
    // capture times to a fraction of a second
    assert!(different_shots(&shot(Some("2026-10-01T09:30:00.10"), "a.jpg"), &shot(Some("2026-10-01T09:30:00.40"), "b.jpg")).is_some_and(|w| w.contains("0.30 s")));
    assert_eq!(different_shots(&shot(Some("2026-10-01T09:30:00.10"), "IMG_1.jpg"), &shot(Some("2026-10-01T09:30:00.10"), "IMG_2.jpg")), None, "same instant: same shot");
    // whole seconds
    assert!(different_shots(&shot(Some("2026-10-01T09:30:00"), "a.jpg"), &shot(Some("2026-10-01T09:30:03"), "a.jpg")).is_some());
    // the same second without fractions: the file numbers decide
    assert!(different_shots(&shot(Some("2026-10-01T09:30:00"), "_DSC6299.JPG"), &shot(Some("2026-10-01T09:30:00"), "_DSC6300.JPG")).is_some_and(|w| w.contains("6299")));
    assert_eq!(different_shots(&shot(Some("2026-10-01T09:30:00"), "_DSC6299.jpg"), &shot(Some("2026-10-01T09:30:00"), "_DSC6299-Edit.jpg")), None, "an edit keeps the number");
    // no times: file numbers only
    assert!(different_shots(&shot(None, "IMG_0042.jpg"), &shot(None, "IMG_0043.jpg")).is_some());
    assert_eq!(different_shots(&shot(None, "IMG_0042.jpg"), &shot(None, "IMG_0042 copy.jpg")), None);
    assert_eq!(different_shots(&shot(None, "IMG_0042.jpg"), &shot(None, "DSC_0043.jpg")), None, "different cameras' counters say nothing");
    // the same raw file is the same shot, whatever the names say
    let raw = |f: &str| Shot { raw_sha256: Some("ab".into()), ..shot(None, f) };
    assert_eq!(different_shots(&raw("IMG_1.jpg"), &raw("IMG_2.jpg")), None);
}

/// #23: a photographer can frame every shot of a burst; the same shot again gets a note; another
/// photographer's near-identical shot is still refused.
#[test]
fn bursts_can_be_framed_by_their_photographer() {
    use rakkan::evidence::{CameraTags, save_with_camera};
    rakkan::wm::set_id_bits(64);
    let d = scratch("bursts");
    let owner = ops::create_key(&d.join("owner.json"), "Owner", "owner@example.com").unwrap();
    let other = ops::create_key(&d.join("other.json"), "Other", "other@example.com").unwrap();
    let reg = Registry::open(&d.join("registry")).unwrap();
    let opts = FrameOptions { terms: AiTraining::NotAllowed, title: None, strength: rakkan::wm::STRENGTH, original: None, details: Default::default() };
    let at = |t: &str| CameraTags { make: Some("Testcam".into()), model: Some("Testcam T1".into()), captured_at: Some(t.into()), lens: None };
    // three shots of a burst: the same scene, moved by a few pixels
    let scene = picture(61, 1060, 720);
    let shot = |dx: u32| image::imageops::crop_imm(&scene, dx, 4, 1000, 700).to_image();
    save_with_camera(&shot(0), &d.join("IMG_0101.jpg"), &at("2026-10-01T09:30:00.10")).unwrap();
    save_with_camera(&shot(3), &d.join("IMG_0102.jpg"), &at("2026-10-01T09:30:00.40")).unwrap();
    save_with_camera(&shot(6), &d.join("IMG_0103.jpg"), &at("2026-10-01T09:30:00.70")).unwrap();
    // a re-edit of the first shot: same capture, new name
    save_with_camera(&shot(0), &d.join("IMG_0101-Edit.jpg"), &at("2026-10-01T09:30:00.10")).unwrap();
    let frame = |name: &str, key: &rakkan::record::KeyFile| ops::frame(&d.join(name), &d.join(format!("out/{name}")), key, &reg, &opts);

    let first = frame("IMG_0101.jpg", &owner).unwrap();
    assert!(first.note.is_none());
    let second = frame("IMG_0102.jpg", &owner).unwrap();
    assert!(second.note.is_none(), "another shot of the burst is a new photo: {:?}", second.note);
    assert_eq!(second.signed.record.capture.as_ref().and_then(|c| c.captured_at.as_deref()), Some("2026-10-01T09:30:00.40"));
    let edit = frame("IMG_0101-Edit.jpg", &owner).unwrap();
    assert!(edit.note.as_deref().is_some_and(|n| n.contains("you framed this photo before")), "{:?}", edit.note);

    let e = frame("IMG_0103.jpg", &other).unwrap_err();
    assert!(e.contains("already framed by Owner") && e.contains("different shot") && e.contains("raw file"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// #23: the scan reports the same picture in two files (a duplicate, a burst) apart from false
/// matches between different photos.
#[test]
fn scan_reports_duplicates_and_bursts_apart() {
    use rakkan::evidence::{CameraTags, save_with_camera};
    let d = scratch("scan-dups");
    let at = |t: &str| CameraTags { make: Some("Testcam".into()), model: Some("Testcam T1".into()), captured_at: Some(t.into()), lens: None };
    let scene = picture(71, 700, 500);
    let crop = |dx: u32| image::imageops::crop_imm(&scene, dx, 2, 640, 480).to_image();
    save_with_camera(&crop(0), &d.join("IMG_0201.jpg"), &at("2026-10-02T10:00:00.20")).unwrap();
    save_with_camera(&crop(0), &d.join("IMG_0201 copy.jpg"), &at("2026-10-02T10:00:00.20")).unwrap();
    save_with_camera(&crop(4), &d.join("IMG_0202.jpg"), &at("2026-10-02T10:00:00.55")).unwrap();
    picture(72, 640, 480).save(d.join("unrelated.png")).unwrap();
    let r = ops::scan(&d, &|_, _| {}, &AtomicBool::new(false)).unwrap();
    assert_eq!(r.false_confirmed, 0, "{}", r.text());
    assert_eq!(r.same_picture.len(), 3, "{}", r.text());
    assert!(r.wrong_pairs.is_empty(), "{}", r.text());
    let dup = r.same_picture.iter().find(|p| p.kind == ops::SameKind::Duplicate).unwrap();
    assert!(dup.a.starts_with("IMG_0201") && dup.b.starts_with("IMG_0201") && dup.why.is_none(), "{dup:?}");
    assert_eq!(ops::same_picture_counts(&r.same_picture), (1, 2, 0), "{}", r.text());
    assert!(r.text().contains("1 duplicates or re-edits, 2 burst shots, 0 other shots"), "{}", r.text());
    let _ = std::fs::remove_dir_all(&d);
}

/// #22: a batch framed on several threads: every photo framed once, results in order, unique
/// output names even for photos with the same name, and its own dated folder.
#[test]
fn batches_frame_in_parallel_into_their_own_folder() {
    use rakkan::evidence::{save_with_camera, test_camera};
    rakkan::wm::set_id_bits(64);
    let d = scratch("batch");
    let key = ops::create_key(&d.join("key.json"), "Owner", "owner@example.com").unwrap();
    let reg = Registry::open(&d.join("registry")).unwrap();
    std::fs::create_dir_all(d.join("a")).unwrap();
    std::fs::create_dir_all(d.join("b")).unwrap();
    // two photos called IMG_0001 in different folders, and three others
    let inputs: Vec<PathBuf> = vec![d.join("a/IMG_0001.jpg"), d.join("b/IMG_0001.jpg"), d.join("a/IMG_0002.jpg"), d.join("a/IMG_0003.jpg"), d.join("plain.png")];
    for (k, p) in inputs.iter().enumerate().take(4) {
        save_with_camera(&picture(200 + k as u64, 700, 500), p, &test_camera()).unwrap();
    }
    picture(209, 700, 500).save(d.join("plain.png")).unwrap(); // no camera details: refused, batch goes on
    let folder = ops::batch_folder(&d.join("Framed photos"), "Street / test");
    assert!(folder.file_name().unwrap().to_string_lossy().ends_with(" Street test"), "{folder:?}");
    std::fs::create_dir_all(&folder).unwrap();
    assert_ne!(ops::batch_folder(&d.join("Framed photos"), "Street / test"), folder, "a second batch the same day gets (2)");
    let outputs = ops::batch_outputs(&inputs, &folder, false);
    assert_eq!(outputs[0].file_name().unwrap(), "IMG_0001-framed.jpg");
    assert_eq!(outputs[1].file_name().unwrap(), "IMG_0001-framed (2).jpg");
    let items: Vec<ops::BatchItem> = inputs.iter().cloned().zip(outputs).map(|(input, output)| ops::BatchItem { input, original: None, output }).collect();
    let opts = FrameOptions { terms: AiTraining::NotAllowed, title: None, strength: rakkan::wm::STRENGTH, original: None, details: Default::default() };
    let done = AtomicUsize::new(0);
    let results = ops::frame_batch(
        &items,
        &key,
        &reg,
        &opts,
        2,
        &|_, _, _| {
            done.fetch_add(1, Ordering::Relaxed);
        },
        &AtomicBool::new(false),
    );
    assert_eq!(results.len(), 5);
    assert_eq!(done.load(Ordering::Relaxed), 5);
    for (r, it) in results.iter().zip(&items).take(4) {
        let f = r.as_ref().unwrap();
        assert_eq!(f.input, it.input, "results in the batch's order");
        assert!(f.output.exists());
    }
    assert!(results[4].as_ref().unwrap_err().contains("which camera"));
    assert_eq!(reg.all().len(), 4);
    let ids: std::collections::HashSet<String> = results.iter().flatten().map(|f| f.signed.record.id.clone()).collect();
    assert_eq!(ids.len(), 4, "every photo its own record");
    // cancelled before starting: nothing framed
    let more: Vec<ops::BatchItem> =
        items.iter().take(2).map(|it| ops::BatchItem { input: it.input.clone(), original: None, output: folder.join(format!("x{}.jpg", it.output.display().to_string().len())) }).collect();
    let r = ops::frame_batch(&more, &key, &reg, &opts, 2, &|_, _, _| {}, &AtomicBool::new(true));
    assert!(r.iter().all(|x| x.as_ref().is_err_and(|e| e.contains("cancelled"))));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn redrawn_copies_are_found_by_their_layout() {
    // #29: a copy shrunk to 50 px and blown up again (about what an AI redraw keeps) loses the
    // feature points but keeps the arrangement of light and dark
    rakkan::wm::set_id_bits(64);
    let d = scratch("layout");
    rakkan::evidence::save_with_camera(&picture(11, 1000, 700), &d.join("mine.png"), &rakkan::evidence::test_camera()).unwrap();
    let key = ops::create_key(&d.join("key.json"), "Owner", "owner@example.com").unwrap();
    let reg = Registry::open(&d.join("registry")).unwrap();
    let opts = FrameOptions { terms: AiTraining::Ask, title: None, strength: rakkan::wm::STRENGTH, original: None, details: Default::default() };
    let f = ops::frame(&d.join("mine.png"), &d.join("out/mine-framed.jpg"), &key, &reg, &opts).unwrap();
    let framed = image::open(&f.output).unwrap().to_rgb8();
    let redraw = |img: &RgbImage| {
        let small = image::imageops::resize(&image::imageops::blur(img, 4.0), 50, 35, image::imageops::FilterType::Triangle);
        image::imageops::resize(&small, 1000, 700, image::imageops::FilterType::CatmullRom)
    };
    redraw(&framed).save(d.join("redrawn.png")).unwrap();
    let v = ops::verify(&d.join("redrawn.png"), &reg).unwrap();
    assert!(matches!(v.outcome, Outcome::Framed { .. }), "{}", v.text());
    assert!(v.layout.is_some_and(|l| l.2 >= ops::LAYOUT_AGREE), "{}", v.text());
    // the mirrored redraw too
    rakkan::attacks::mirror(&redraw(&framed)).save(d.join("mirrored.png")).unwrap();
    let v = ops::verify(&d.join("mirrored.png"), &reg).unwrap();
    assert!(matches!(v.outcome, Outcome::Framed { .. }) && v.layout.is_some_and(|l| l.1), "{}", v.text());
    // another picture, redrawn the same way, is not taken for it
    redraw(&picture(12, 1000, 700)).save(d.join("other.png")).unwrap();
    let v = ops::verify(&d.join("other.png"), &reg).unwrap();
    assert!(matches!(v.outcome, Outcome::NoFrame), "{}", v.text());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn framed_photos_carry_content_credentials() {
    // #36: a signed C2PA manifest with the AI terms, the photographer and the Rakkan record
    rakkan::wm::set_id_bits(64);
    let d = scratch("c2pa");
    rakkan::evidence::save_with_camera(&picture(21, 900, 600), &d.join("mine.png"), &rakkan::evidence::test_camera()).unwrap();
    let key = ops::create_key(&d.join("key.json"), "Ann Example", "ann@example.com").unwrap();
    let reg = Registry::open(&d.join("registry")).unwrap();
    for (terms, want, out) in [(AiTraining::NotAllowed, "notAllowed", "a.jpg"), (AiTraining::Ask, "constrained", "b.png"), (AiTraining::Allowed, "allowed", "c.jpg")] {
        let opts = FrameOptions { terms, title: Some("Walls".into()), strength: rakkan::wm::STRENGTH, original: None, details: Default::default() };
        let f = ops::frame(&d.join("mine.png"), &d.join(out), &key, &reg, &opts).unwrap();
        assert!(f.note.as_deref().is_none_or(|n| !n.contains("Content Credentials")), "{:?}", f.note);
        let bytes = std::fs::read(&f.output).unwrap();
        let c = rakkan::credentials::read(&bytes, rakkan::credentials::mime_from_bytes(&bytes).unwrap()).expect("credentials");
        assert_eq!(c.state, "valid", "{c:?}");
        assert_eq!(c.signer.as_deref(), Some("Ann Example"));
        assert_eq!(c.made_by.as_deref(), Some("Rakkan"));
        assert_eq!(c.generative_training.as_deref(), Some(want));
        assert_eq!(c.source_type.as_deref(), Some("digitalCapture"));
        assert_eq!(c.rakkan_record.as_deref(), Some(f.signed.record.id.as_str()));
        // the record, watermark and pixels are as before
        let v = ops::verify(&f.output, &reg).unwrap();
        assert!(v.pixels_identical && v.meta == Meta::Valid, "{}", v.text());
        assert!(v.text().contains("Content Credentials (C2PA): valid, signed by Ann Example (Rakkan)"), "{}", v.text());
    }
    // a changed byte in the picture breaks them; re-saving the pixels removes them
    let mut bytes = std::fs::read(d.join("a.jpg")).unwrap();
    let n = bytes.len();
    bytes[n - 100] ^= 0x55;
    let c = rakkan::credentials::read(&bytes, "image/jpeg").expect("still there");
    assert_eq!(c.state, "invalid", "{c:?}");
    let img = image::open(d.join("a.jpg")).unwrap().to_rgb8();
    img.save(d.join("resaved.png")).unwrap();
    let v = ops::verify(&d.join("resaved.png"), &reg).unwrap();
    assert!(v.credentials.is_none() && matches!(v.outcome, Outcome::Framed { .. }), "{}", v.text());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn content_credentials_carry_on_from_the_source() {
    // #36: a source with its own Content Credentials (here: a framed photo's) becomes the parent
    // ingredient of the new manifest, and the watermark is declared as an action
    rakkan::wm::set_id_bits(64);
    let d = scratch("c2pa-parent");
    rakkan::evidence::save_with_camera(&picture(31, 800, 560), &d.join("src.png"), &rakkan::evidence::test_camera()).unwrap();
    let key = ops::create_key(&d.join("key.json"), "Ann Example", "ann@example.com").unwrap();
    let reg = Registry::open(&d.join("registry")).unwrap();
    let opts = FrameOptions { terms: AiTraining::NotAllowed, title: None, strength: rakkan::wm::STRENGTH, original: None, details: Default::default() };
    let first = ops::frame(&d.join("src.png"), &d.join("one.png"), &key, &reg, &opts).unwrap();
    let bytes = std::fs::read(&first.output).unwrap();
    let json = rakkan::credentials::report(&bytes, "image/png").unwrap();
    assert!(json.contains("c2pa.watermarked.unbound") && json.contains("c2pa.created"), "{json}");
    // embedding again on top of a file with credentials keeps them as the parent
    let signed = first.signed.clone();
    let again = rakkan::credentials::embed(&bytes, "image/png", &signed, &key.signing_key().unwrap(), Some((&bytes, "image/png"))).unwrap();
    let json = rakkan::credentials::report(&again, "image/png").unwrap();
    assert!(json.contains("parentOf") && json.contains("c2pa.opened"), "{json}");
    assert_eq!(rakkan::credentials::read(&again, "image/png").unwrap().state, "valid");
    let _ = std::fs::remove_dir_all(&d);
}
