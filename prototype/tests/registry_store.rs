//! The local registry's storage (#40): counting without reading, replacing an entry in place,
//! holding readers' snapshots steady, and noticing damaged entries.

use rakkan::ops::{self, FrameOptions};
use rakkan::record::{AiTraining, Entry, Registry, SignedRecord};

#[test]
fn entries_are_counted_replaced_and_checked() {
    rakkan::wm::set_id_bits(64);
    let d = std::env::temp_dir().join(format!("rakkan-store-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let reg = Registry::open(&d.join("reg")).unwrap();
    let key = ops::create_key(&d.join("key.json"), "Ann Example", "ann@example.com").unwrap();
    rakkan::evidence::save_with_camera(
        &image::RgbImage::from_fn(640, 440, |x, y| image::Rgb([((x * 3) ^ (y * 7)) as u8, (x / 3) as u8, (y / 2) as u8])),
        &d.join("p.png"),
        &rakkan::evidence::test_camera(),
    )
    .unwrap();
    let opts = FrameOptions { terms: AiTraining::Ask, title: None, strength: rakkan::wm::STRENGTH, original: None, details: Default::default() };
    let f = ops::frame(&d.join("p.png"), &d.join("p.jpg"), &key, &reg, &opts).unwrap();
    let id = u64::from_str_radix(&f.signed.record.id, 16).unwrap();
    let e = reg.get(id).unwrap();
    assert_eq!((reg.count(), reg.all().len(), reg.indexed().len(), reg.layouts().len()), (1, 1, 1, 1));

    // a reader's snapshot stays as it was while entries are added
    let snapshot = reg.indexed();
    let sk = key.signing_key().unwrap();
    for i in 1..=20u64 {
        let mut r = e.signed.record.clone();
        r.id = format!("{i:016x}");
        reg.put(i, &Entry { signed: SignedRecord::sign(r, &sk), ..e.clone() }).unwrap();
    }
    assert_eq!(snapshot.len(), 1);
    assert_eq!((reg.count(), reg.indexed().len(), reg.layouts().len()), (21, 21, 21));

    // storing an entry again replaces it, on disk and in the caches
    let mut r = e.signed.record.clone();
    r.title = Some("Replaced".into());
    reg.put(id, &Entry { signed: SignedRecord::sign(r, &sk), ..e.clone() }).unwrap();
    assert_eq!((reg.count(), reg.indexed().len(), reg.layouts().len()), (21, 21, 21));
    assert_eq!(reg.get(id).unwrap().signed.record.title.as_deref(), Some("Replaced"));
    assert_eq!(reg.indexed().iter().filter(|(x, _)| x.signed.record.title.as_deref() == Some("Replaced")).count(), 1);
    assert!(std::fs::read_dir(&reg.dir).unwrap().all(|f| !f.unwrap().file_name().to_string_lossy().ends_with(".part")), "no temporary files left");

    // other files in the folder aren't entries; a cut-short entry is reported, not silently lost
    std::fs::write(reg.dir.join("public-registry.json"), "{}").unwrap();
    std::fs::write(reg.dir.join("00000000000000ff.json.part"), "half").unwrap();
    assert_eq!((reg.count(), reg.damaged().len()), (21, 0));
    let text = std::fs::read_to_string(reg.dir.join("0000000000000005.json")).unwrap();
    std::fs::write(reg.dir.join("0000000000000005.json"), &text[..text.len() / 2]).unwrap();
    assert_eq!(reg.damaged(), vec!["0000000000000005.json".to_string()]);
    assert_eq!(Registry::open(&reg.dir).unwrap().all().len(), 20);
    let _ = std::fs::remove_dir_all(&d);
}
