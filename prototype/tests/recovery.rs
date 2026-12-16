//! #9: recovery words. Lose the computer, restore from the words and a backup; lose the key to a
//! thief, revoke it from a date and keep going.

use image::{Rgb, RgbImage};
use rakkan::evidence::{save_with_camera, test_camera};
use rakkan::ops::{self, FrameOptions, Outcome};
use rakkan::profile::{Amendment, Profile, Signed};
use rakkan::record::{AiTraining, KeyFile, Registry};
use rakkan::recovery::{self, Recovery};
use rakkan::wm;
use std::path::{Path, PathBuf};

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
    let d = std::env::temp_dir().join(format!("rakkan-recovery-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn opts() -> FrameOptions {
    FrameOptions { terms: AiTraining::NotAllowed, title: None, strength: wm::STRENGTH, original: None, details: Default::default() }
}

fn frame(d: &Path, seed: u64, name: &str, key: &KeyFile, reg: &Registry) -> ops::Framed {
    save_with_camera(&picture(seed, 1200, 800), &d.join(name), &test_camera()).unwrap();
    ops::frame(&d.join(name), &d.join(format!("out/{name}")), key, reg, &opts()).unwrap()
}

#[test]
fn lose_the_computer_and_restore_from_the_words() {
    wm::set_id_bits(64);
    let d = scratch("restore");
    let (key_path, reg_dir) = (d.join("data/rakkan-key.json"), d.join("data/rakkan-registry"));
    let reg = Registry::open(&reg_dir).unwrap();
    ops::create_key(&key_path, "Owner", "owner@example.com").unwrap();
    let words = recovery::set_up(&key_path, &reg).unwrap();
    assert!(recovery::set_up(&key_path, &reg).is_err(), "only once");
    let key = KeyFile::load(&key_path).unwrap();
    assert!(key.mark_key().is_some() && key.backup_key().is_some());
    assert!(!std::fs::read_to_string(&key_path).unwrap().contains(&words), "the words are never stored");

    // a photo framed now: its secret mark's seed comes from the words, not stored
    let f = frame(&d, 11, "IMG_0601.jpg", &key, &reg);
    let entry = reg.get(u64::from_str_radix(&f.signed.record.id, 16).unwrap()).unwrap();
    assert!(entry.secret.is_none() && entry.secret_from_words);
    let v = ops::verify(&f.output, &reg).unwrap();
    assert!(v.secret.is_some_and(|z| z >= ops::SECRET_FOUND), "{}", v.text());

    // the automatic backup
    let backups = d.join("iCloud Drive/Rakkan backups");
    for _ in 0..3 {
        recovery::back_up(&key_path, &reg_dir, &backups, 2).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
    }
    let names: Vec<String> = std::fs::read_dir(&backups).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert_eq!(names.iter().filter(|n| n.ends_with(".fbk")).count(), 2, "keeps the newest: {names:?}");
    assert_eq!(names.iter().filter(|n| n.ends_with(".fpk")).count(), 1, "the photo's entry is packed once: {names:?}");
    let backup = recovery::latest_backup(&backups).unwrap();
    assert!(!String::from_utf8_lossy(&std::fs::read(&backup).unwrap()).contains("Owner"), "encrypted");

    // the computer dies: a new one, an empty data folder, the words from the password manager
    let (key2, reg2_dir) = (d.join("new/rakkan-key.json"), d.join("new/rakkan-registry"));
    let other = Recovery::generate();
    assert!(recovery::restore(&other, &backup, &key2, &reg2_dir).unwrap_err().contains("don't open"));
    let r = recovery::restore(&Recovery::from_words(&words.to_uppercase()).unwrap(), &backup, &key2, &reg2_dir).unwrap();
    assert_eq!(r.key.public, key.public, "the same key comes back");
    assert!(r.files >= 2);
    let reg2 = Registry::open(&reg2_dir).unwrap();
    reg2.set_mark_key(KeyFile::load(&key2).unwrap().mark_key());
    let v = ops::verify(&f.output, &reg2).unwrap();
    assert!(matches!(v.outcome, Outcome::Framed { .. }) && v.secret.is_some_and(|z| z >= ops::SECRET_FOUND), "{}", v.text());

    // even with no backup at all, the words alone give the secret mark back
    let words_only = Registry::open(&d.join("bare")).unwrap();
    words_only.set_mark_key(Some(Recovery::from_words(&words).unwrap().mark_key()));
    assert_eq!(words_only.seed_of(&entry), reg.seed_of(&entry));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_stolen_key_is_revoked_from_a_date() {
    wm::set_id_bits(64);
    let d = scratch("stolen");
    let (key_path, reg_dir) = (d.join("rakkan-key.json"), d.join("rakkan-registry"));
    let reg = Registry::open(&reg_dir).unwrap();
    ops::create_key(&key_path, "Owner", "owner@example.com").unwrap();
    let words = Recovery::from_words(&recovery::set_up(&key_path, &reg).unwrap()).unwrap();
    let stolen = KeyFile::load(&key_path).unwrap();
    let f = frame(&d, 21, "IMG_0701.jpg", &stolen, &reg);
    let entry = reg.get(u64::from_str_radix(&f.signed.record.id, 16).unwrap()).unwrap();

    // the thief, holding the daily key, tries to swap the recovery key and hand everything over
    let thief = KeyFile::generate("Thief", "thief@example.com");
    let p = Profile { recovery_key: Some(Recovery::generate().recovery_public()), ..reg.latest_profile(&stolen.public).unwrap() };
    reg.update_profile(&stolen, p).unwrap();
    assert_eq!(reg.recovery_key_for(&stolen.public), Some(words.recovery_public()), "the recovery key can't be replaced");
    reg.hand_over(&stolen, &thief.public).unwrap();
    assert_eq!(reg.holder(&stolen.public), thief.public);

    // the owner revokes the stolen key from the moment it was taken (after the photo was framed)
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let taken = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let (new, kept) = recovery::revoke_and_replace(&words, &key_path, &reg, &taken).unwrap();
    assert!(kept.exists());
    assert_eq!(reg.holder(&stolen.public), new.public, "the recovery key outranks the thief's hand-over");
    assert_eq!(reg.recovery_key_for(&new.public), Some(words.recovery_public()));

    // the owner's new key can change the photo; the stolen key's later changes don't count
    reg.amend(&new, &entry, Amendment { title: Some("mine".into()), ..Default::default() }).unwrap();
    let forged = Signed::sign(
        Amendment {
            record_id: entry.signed.record.id.clone(),
            public_key: stolen.public.clone(),
            number: 9,
            amended_at: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            ai_training: Some(AiTraining::Allowed),
            ..Default::default()
        },
        &stolen,
    )
    .unwrap();
    std::fs::write(reg.dir.join("amendments").join(&entry.signed.record.id).join("000009.json"), serde_json::to_string(&forged).unwrap()).unwrap();
    let c = reg.current(&entry.signed.record);
    assert_eq!((c.ai_training, c.title.as_deref()), (AiTraining::NotAllowed, Some("mine")));

    // a photo the thief frames with the stolen key now is flagged
    let late = frame(&d, 22, "IMG_0702.jpg", &stolen, &reg);
    let v = ops::verify(&late.output, &reg).unwrap();
    assert!(v.warnings.iter().any(|w| w.contains("after it was revoked")), "{}", v.text());
    // the photo framed before the theft still verifies cleanly
    let v = ops::verify(&f.output, &reg).unwrap();
    assert!(v.warnings.is_empty(), "{}", v.text());

    // and wrong words can't revoke anything
    assert!(recovery::revoke_and_replace(&Recovery::generate(), &key_path, &reg, &taken).is_err());
    let _ = std::fs::remove_dir_all(&d);
}
