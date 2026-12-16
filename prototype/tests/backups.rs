//! #40: incremental backups. A backup is a small manifest plus packs of the registry's big
//! files; a pack is written once, so a backup only writes what is new.

use rakkan::ops;
use rakkan::record::{KeyFile, Registry};
use rakkan::recovery::{self, Recovery};
use std::path::{Path, PathBuf};

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rakkan-backups-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A registry entry stands in as a big JSON file (the backup doesn't look inside).
fn big(reg: &Path, name: &str, fill: char) {
    std::fs::write(reg.join(name), format!("{{\"x\":\"{}\"}}", fill.to_string().repeat(40_000))).unwrap();
}

fn names(dir: &Path, ext: &str) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).filter(|n| n.ends_with(ext)).collect();
    v.sort();
    v
}

/// Every .json file under a folder, with its text.
fn tree(dir: &Path) -> Vec<(String, String)> {
    fn walk(d: &Path, base: &Path, out: &mut Vec<(String, String)>) {
        for e in std::fs::read_dir(d).unwrap().map(|e| e.unwrap().path()) {
            if e.is_dir() {
                walk(&e, base, out);
            } else if e.extension().is_some_and(|x| x == "json") {
                out.push((e.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"), std::fs::read_to_string(&e).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn setup(d: &Path) -> (PathBuf, PathBuf, String) {
    let (key_path, reg_dir) = (d.join("data/rakkan-key.json"), d.join("data/rakkan-registry"));
    let reg = Registry::open(&reg_dir).unwrap();
    ops::create_key(&key_path, "Owner", "owner@example.com").unwrap();
    let words = recovery::set_up(&key_path, &reg).unwrap();
    (key_path, reg_dir, words)
}

fn wait() {
    std::thread::sleep(std::time::Duration::from_millis(1100));
}

#[test]
fn a_backup_writes_only_what_is_new_and_restores_everything() {
    let d = scratch("incremental");
    let (key_path, reg_dir, words) = setup(&d);
    let dest = d.join("backups");
    big(&reg_dir, "0000000000000001.json", 'a');
    big(&reg_dir, "0000000000000002.json", 'b');
    recovery::back_up(&key_path, &reg_dir, &dest, 5).unwrap();
    let packs1 = names(&dest, ".fpk");
    assert_eq!(packs1.len(), 1);
    let first = std::fs::read(dest.join(&packs1[0])).unwrap();
    assert!(!String::from_utf8_lossy(&first).contains("aaaa"), "encrypted");

    // nothing new: no new pack
    wait();
    recovery::back_up(&key_path, &reg_dir, &dest, 5).unwrap();
    assert_eq!(names(&dest, ".fpk"), packs1);

    // one new entry and one changed: one new pack holding just those two; the first pack untouched
    wait();
    big(&reg_dir, "0000000000000003.json", 'c');
    big(&reg_dir, "0000000000000002.json", 'B');
    let newest = recovery::back_up(&key_path, &reg_dir, &dest, 5).unwrap();
    let packs2 = names(&dest, ".fpk");
    assert_eq!(packs2.len(), 2);
    assert_eq!(std::fs::read(dest.join(&packs1[0])).unwrap(), first, "a pack is never rewritten");
    let second = std::fs::metadata(dest.join(packs2.iter().find(|p| !packs1.contains(p)).unwrap())).unwrap().len();
    assert!(second < first.len() as u64 * 2, "the new pack holds two entries, not three");
    assert!(std::fs::metadata(&newest).unwrap().len() < 20_000, "the manifest is small");

    // restore from the newest manifest: exactly the registry as it is now
    let (key2, reg2) = (d.join("new/rakkan-key.json"), d.join("new/rakkan-registry"));
    let r = recovery::restore(&Recovery::from_words(&words).unwrap(), &newest, &key2, &reg2).unwrap();
    assert_eq!(tree(&reg2), tree(&reg_dir));
    assert_eq!(r.key.public, KeyFile::load(&key_path).unwrap().public);
    assert!(r.files >= 4, "{r:?}");
    // and from an older one: the registry as it was then (entry 2 unchanged, no entry 3)
    let older = dest.join(&names(&dest, ".fbk")[0]);
    let (key3, reg3) = (d.join("old/rakkan-key.json"), d.join("old/rakkan-registry"));
    recovery::restore(&Recovery::from_words(&words).unwrap(), &older, &key3, &reg3).unwrap();
    assert!(std::fs::read_to_string(reg3.join("0000000000000002.json")).unwrap().contains("bbbb"));
    assert!(!reg3.join("0000000000000003.json").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn old_backups_go_and_take_only_the_packs_nothing_needs() {
    let d = scratch("prune");
    let (key_path, reg_dir, words) = setup(&d);
    let dest = d.join("backups");
    big(&reg_dir, "0000000000000001.json", 'a');
    recovery::back_up(&key_path, &reg_dir, &dest, 2).unwrap();
    let pack_a = names(&dest, ".fpk");
    // the entry changes: its first pack is needed only by the first backup
    for fill in ['b', 'c'] {
        wait();
        big(&reg_dir, "0000000000000001.json", fill);
        big(&reg_dir, &format!("000000000000001{fill}.json"), fill);
        recovery::back_up(&key_path, &reg_dir, &dest, 2).unwrap();
    }
    assert_eq!(names(&dest, ".fbk").len(), 2);
    let packs = names(&dest, ".fpk");
    assert!(!packs.contains(&pack_a[0]), "the pack only the deleted backup needed is gone: {packs:?}");
    assert_eq!(packs.len(), 2, "{packs:?}");
    // both kept backups still restore
    for (i, m) in names(&dest, ".fbk").iter().enumerate() {
        let to = d.join(format!("r{i}"));
        recovery::restore(&Recovery::from_words(&words).unwrap(), &dest.join(m), &to.join("key.json"), &to.join("reg")).unwrap();
    }
    assert_eq!(tree(&d.join("r1/reg")), tree(&reg_dir));
    // a file that isn't a Rakkan pack is left alone
    std::fs::write(dest.join("rakkan-pack-holiday.fpk"), b"not ours").unwrap();
    wait();
    recovery::back_up(&key_path, &reg_dir, &dest, 2).unwrap();
    assert!(dest.join("rakkan-pack-holiday.fpk").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_missing_or_damaged_pack_stops_the_restore_before_anything_is_written() {
    let d = scratch("missing");
    let (key_path, reg_dir, words) = setup(&d);
    let dest = d.join("backups");
    big(&reg_dir, "0000000000000001.json", 'a');
    let m = recovery::back_up(&key_path, &reg_dir, &dest, 5).unwrap();
    let pack = dest.join(&names(&dest, ".fpk")[0]);
    let bytes = std::fs::read(&pack).unwrap();
    let w = Recovery::from_words(&words).unwrap();
    let (key2, reg2) = (d.join("new/rakkan-key.json"), d.join("new/rakkan-registry"));

    std::fs::remove_file(&pack).unwrap();
    let e = recovery::restore(&w, &m, &key2, &reg2).unwrap_err();
    assert!(e.contains("aren't there") && e.contains("rakkan-pack-"), "{e}");
    assert!(!key2.exists() && !reg2.exists(), "nothing written");

    let mut bad = bytes.clone();
    let n = bad.len();
    bad[n - 5] ^= 1;
    std::fs::write(&pack, &bad).unwrap();
    assert!(recovery::restore(&w, &m, &key2, &reg2).is_err());
    assert!(!key2.exists(), "no key without the whole registry");

    // put back: restores; and the next backup after a lost pack packs the entry again
    std::fs::write(&pack, &bytes).unwrap();
    recovery::restore(&w, &m, &d.join("ok/key.json"), &d.join("ok/reg")).unwrap();
    std::fs::remove_file(&pack).unwrap();
    wait();
    let m2 = recovery::back_up(&key_path, &reg_dir, &dest, 5).unwrap();
    recovery::restore(&w, &m2, &d.join("ok2/key.json"), &d.join("ok2/reg")).unwrap();
    assert_eq!(tree(&d.join("ok2/reg")), tree(&reg_dir));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn backups_in_the_first_format_still_restore_and_sit_beside_new_ones() {
    let d = scratch("first-format");
    let (key_path, reg_dir, words) = setup(&d);
    let dest = d.join("backups");
    big(&reg_dir, "0000000000000001.json", 'a');
    let old = recovery::back_up_first_format(&key_path, &reg_dir, &dest).unwrap();
    wait();
    big(&reg_dir, "0000000000000002.json", 'b');
    let new = recovery::back_up(&key_path, &reg_dir, &dest, 5).unwrap();
    assert!(old.exists(), "kept, within the count");
    let w = Recovery::from_words(&words).unwrap();
    recovery::restore(&w, &old, &d.join("a/key.json"), &d.join("a/reg")).unwrap();
    assert!(d.join("a/reg/0000000000000001.json").exists() && !d.join("a/reg/0000000000000002.json").exists());
    recovery::restore(&w, &new, &d.join("b/key.json"), &d.join("b/reg")).unwrap();
    assert_eq!(tree(&d.join("b/reg")), tree(&reg_dir));
    // other words open neither
    let other = Recovery::generate();
    for f in [&old, &new] {
        assert!(recovery::restore(&other, f, &d.join("c/key.json"), &d.join("c/reg")).unwrap_err().contains("don't open"));
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn packs_locked_with_other_words_are_kept_while_their_backups_are() {
    // two photographers (or old and new recovery words) sharing one backup folder
    let d = scratch("two-keys");
    let dest = d.join("backups");
    let (key_a, reg_a, words_a) = setup(&d.join("a"));
    let (key_b, reg_b, _) = setup(&d.join("b"));
    big(&reg_a, "0000000000000001.json", 'a');
    let m_a = recovery::back_up(&key_a, &reg_a, &dest, 5).unwrap();
    wait();
    big(&reg_b, "0000000000000002.json", 'b');
    recovery::back_up(&key_b, &reg_b, &dest, 5).unwrap();
    assert_eq!(names(&dest, ".fpk").len(), 2, "B's backup can't read A's manifest, so it keeps A's pack");
    recovery::restore(&Recovery::from_words(&words_a).unwrap(), &m_a, &d.join("r/key.json"), &d.join("r/reg")).unwrap();
    // once A's backups have aged out, A's pack goes too
    for i in 0..2 {
        wait();
        big(&reg_b, &format!("000000000000001{i}.json"), 'c');
        recovery::back_up(&key_b, &reg_b, &dest, 2).unwrap();
    }
    assert!(!m_a.exists());
    assert_eq!(names(&dest, ".fpk").len(), 3, "only B's three packs are left: {:?}", names(&dest, ".fpk"));
    let _ = std::fs::remove_dir_all(&d);
}
