//! `rakkan`: export a photo with a Frame and verify copies (prototype).
//!
//! ```text
//! rakkan keygen  --name NAME --contact CONTACT [--key FILE]
//! rakkan export  IN OUT --terms no|ask|yes [--title TEXT] [--original RAW] [--key FILE] [--registry DIR] [--strength S]
//!                [--caption TEXT] [--place TEXT] [--licence TEXT] [--field LABEL=VALUE]...
//! rakkan verify  FILE... [--registry DIR]
//! rakkan evidence-pack COPY [--out FILE.pdf] [--framed FRAMED] [--bitcoin] [--key FILE] [--registry DIR]
//!                a PDF proving a copy is yours, for takedowns and disputes
//! rakkan profile [--name N] [--contact C] [--website URL] [--social S]... [--licence L] [--copyright C]
//!                [--field LABEL=VALUE]... [--clear-fields] [--key FILE] [--registry DIR]   show or update your details
//! rakkan amend   RECORD_ID [--terms no|ask|yes] [--title T] [--caption T] [--place T] [--licence L]
//!                [--field LABEL=VALUE]... [--key FILE] [--registry DIR]                   change a framed photo's record
//! rakkan new-key --new-key FILE [--key FILE] [--registry DIR]  hand your photos to a new key
//! rakkan recovery [--key FILE] [--registry DIR]               make your 24 recovery words (once)
//! rakkan backup  --to DIR [--key FILE] [--registry DIR]       encrypted backup of key and registry
//! rakkan restore --words "…" --backup FILE [--key FILE] [--registry DIR]   on a new computer
//! rakkan revoke  --words "…" [--from "2026-10-28 14:00"] [--key FILE] [--registry DIR]   stop a stolen key
//! rakkan sync    URL [--registry DIR]        send your signed records to a public registry, keep the receipts
//! rakkan receipt RECORD_ID [--bitcoin] [--registry DIR]  check a photo's ledger receipt (offline),
//!                                            and with --bitcoin its date from the Bitcoin stamp
//! rakkan terms   URL RECORD_ID               a photo's AI terms, from a public registry
//! rakkan search  URL COPY...                 find the photos copies show, in a public registry
//! rakkan strip   IN OUT          re-save the pixels only, as a platform does
//! rakkan raw-check RAW...        describe a raw file and run the camera-raw checks
//! rakkan fp-test DIR             fingerprint robustness and false-match test
//! rakkan fp-scan DIR             false-match scan over a large folder of photos
//! ```

use image::RgbImage;
use rakkan::ops::{self, FrameOptions};
use rakkan::profile::{Amendment, Details, Field, Profile, details_warnings, profile_warnings};
use rakkan::record::{AiTraining, KeyFile, Registry};
use rakkan::recovery::{self, Recovery};
use rakkan::{attacks, fp, wm};
use std::path::{Path, PathBuf};

const DEFAULT_KEY: &str = "rakkan-key.json";
const DEFAULT_REGISTRY: &str = "rakkan-registry";

fn load(p: &Path) -> Result<RgbImage, String> {
    ops::load(p)
}

/// Every `--flag value` from the arguments, removing them.
fn flags(args: &mut Vec<String>, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(v) = flag(args, name) {
        out.push(v);
    }
    out
}

/// `--flag` (no value) from the arguments, removing it.
fn switch(args: &mut Vec<String>, name: &str) -> bool {
    let Some(i) = args.iter().position(|a| a == name) else { return false };
    args.remove(i);
    true
}

/// `--field LABEL=VALUE` arguments as fields.
fn fields(args: &mut Vec<String>) -> Result<Vec<Field>, String> {
    flags(args, "--field").iter().map(|f| Field::parse(f).ok_or_else(|| format!("--field {f}: write it as LABEL=VALUE"))).collect()
}

fn warn(list: Vec<String>) {
    for w in list {
        println!("Careful: {w}. Everything here is public and travels with every copy of your photos.");
    }
}

/// `--flag value` from the arguments, removing both.
fn flag(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    if i + 1 >= args.len() {
        return None;
    }
    let v = args.remove(i + 1);
    args.remove(i);
    Some(v)
}

fn keygen(mut args: Vec<String>) -> Result<(), String> {
    let name = flag(&mut args, "--name").ok_or("--name is required")?;
    let contact = flag(&mut args, "--contact").ok_or("--contact is required (email or website)")?;
    let path = PathBuf::from(flag(&mut args, "--key").unwrap_or(DEFAULT_KEY.into()));
    let k = ops::create_key(&path, &name, &contact)?;
    println!("Made a signing key for {name} in {}.", path.display());
    println!("Public key: {}", k.public);
    println!();
    println!("BACK THIS FILE UP. It is the only way to prove these photos are yours if you change");
    println!("computers, and anyone who gets a copy can sign photos as you. Keep it private.");
    Ok(())
}

fn export(mut args: Vec<String>) -> Result<(), String> {
    let terms = flag(&mut args, "--terms").ok_or("--terms no|ask|yes is required")?;
    let ai = AiTraining::parse(&terms).ok_or("--terms must be no, ask or yes")?;
    let title = flag(&mut args, "--title");
    let original = flag(&mut args, "--original").map(PathBuf::from);
    let key = KeyFile::load(Path::new(&flag(&mut args, "--key").unwrap_or(DEFAULT_KEY.into())))?;
    let reg = Registry::open(Path::new(&flag(&mut args, "--registry").unwrap_or(DEFAULT_REGISTRY.into())))?;
    let strength: f32 = flag(&mut args, "--strength").map(|s| s.parse().map_err(|_| "--strength must be a number")).transpose()?.unwrap_or(wm::STRENGTH);
    let details = Details { caption: flag(&mut args, "--caption"), place: flag(&mut args, "--place"), licence: flag(&mut args, "--licence"), fields: fields(&mut args)? };
    warn(details_warnings(&details, &key.contact));
    let [_, input, output] = args.as_slice() else {
        return Err("usage: rakkan export IN OUT --terms no|ask|yes".into());
    };
    if Path::new(input).is_dir() {
        // a whole folder, several photos at once (#14, #22)
        let photos = ops::photos_in(Path::new(input))?;
        if photos.is_empty() {
            return Err(format!("{input} holds no photos Rakkan can read"));
        }
        let out_dir = Path::new(output);
        std::fs::create_dir_all(out_dir).map_err(|e| format!("can't create {output}: {e}"))?;
        let pairs = ops::pair_originals(&photos);
        let inputs: Vec<PathBuf> = pairs.iter().map(|(p, _)| p.clone()).collect();
        let items: Vec<ops::BatchItem> =
            pairs.into_iter().zip(ops::batch_outputs(&inputs, out_dir, output.ends_with(".png"))).map(|((input, original), output)| ops::BatchItem { input, original, output }).collect();
        let t0 = std::time::Instant::now();
        let progress = |done: usize, n: usize, name: &str| eprintln!("  {done}/{n}  {name}");
        let opts = FrameOptions { terms: ai, title, strength, original: None, details };
        let results = ops::frame_batch(&items, &key, &reg, &opts, ops::scan_threads(), &progress, &std::sync::atomic::AtomicBool::new(false));
        let mut ok = 0;
        for (it, r) in items.iter().zip(&results) {
            match r {
                Ok(f) => {
                    ok += 1;
                    println!("framed   {} → {} (ID {})", it.input.display(), f.output.display(), f.signed.record.id);
                }
                Err(e) => println!("refused  {}: {e}", it.input.display()),
            }
        }
        println!("{ok} of {} framed in {:.0} s ({} at a time).", items.len(), t0.elapsed().as_secs_f64(), ops::scan_threads().min(items.len()));
        return Ok(());
    }
    let f = ops::frame(Path::new(input), Path::new(output), &key, &reg, &FrameOptions { terms: ai, title, strength, original, details })
        .map_err(|e| if e.starts_with("already") { format!("this photo is {e}") } else { e })?;
    if let Some(n) = &f.note {
        println!("Note: {n}.");
    }
    let r = &f.signed.record;
    println!("Framed {} → {}", f.input.display(), f.output.display());
    println!("  ID           {}", r.id);
    println!("  photographer {} ({})", r.photographer, r.contact);
    println!("  AI training  {}", ai.describe());
    println!("  registered   {}", reg.dir.join(format!("{}.json", r.id)).display());
    Ok(())
}

/// Show or update the photographer's signed profile (#28, #30).
fn profile(mut args: Vec<String>) -> Result<(), String> {
    let key = KeyFile::load(Path::new(&flag(&mut args, "--key").unwrap_or(DEFAULT_KEY.into())))?;
    let reg = Registry::open(Path::new(&flag(&mut args, "--registry").unwrap_or(DEFAULT_REGISTRY.into())))?;
    let mut p = reg.latest_profile(&key.public).unwrap_or_else(|| Profile::from_key(&key));
    let before = p.clone();
    if let Some(v) = flag(&mut args, "--name") {
        p.name = v;
    }
    if let Some(v) = flag(&mut args, "--contact") {
        p.contact = v;
    }
    if let Some(v) = flag(&mut args, "--website") {
        p.website = Some(v);
    }
    let socials = flags(&mut args, "--social");
    if !socials.is_empty() {
        p.socials = socials;
    }
    if let Some(v) = flag(&mut args, "--licence") {
        p.licence = Some(v);
    }
    if let Some(v) = flag(&mut args, "--copyright") {
        p.copyright = Some(v);
    }
    if switch(&mut args, "--clear-fields") {
        p.fields.clear();
    }
    p.fields.extend(fields(&mut args)?);
    if args.len() > 1 {
        return Err(format!("unknown argument {}", args[1]));
    }
    if p != before || before.version == 0 {
        warn(profile_warnings(&p));
        let s = reg.update_profile(&key, p)?;
        println!("Saved version {} of your details. Verify shows them for every photo you framed, old ones too.", s.data.version);
        p = s.data;
    }
    println!("  name          {}", p.name);
    println!("  contact       {}", p.contact);
    for (k, v) in p.lines() {
        println!("  {k:<13} {v}");
    }
    Ok(())
}

/// Change a framed photo's record by a signed amendment (#30).
fn amend(mut args: Vec<String>) -> Result<(), String> {
    let key = KeyFile::load(Path::new(&flag(&mut args, "--key").unwrap_or(DEFAULT_KEY.into())))?;
    let reg = Registry::open(Path::new(&flag(&mut args, "--registry").unwrap_or(DEFAULT_REGISTRY.into())))?;
    let terms = flag(&mut args, "--terms").map(|t| AiTraining::parse(&t).ok_or("--terms must be no, ask or yes")).transpose()?;
    let title = flag(&mut args, "--title");
    let (caption, place, licence, extra) = (flag(&mut args, "--caption"), flag(&mut args, "--place"), flag(&mut args, "--licence"), fields(&mut args)?);
    let [_, id] = args.as_slice() else {
        return Err("usage: rakkan amend RECORD_ID [--terms no|ask|yes] [--title T] [--caption T] …".into());
    };
    let n = u64::from_str_radix(id.trim(), 16).map_err(|_| format!("{id} isn't a record ID (16 hex digits, as Verify shows)"))?;
    let entry = reg.get(n).ok_or(format!("record {id} isn't in this registry"))?;
    let details = if caption.is_some() || place.is_some() || licence.is_some() || !extra.is_empty() {
        let mut d = reg.current(&entry.signed.record).details;
        if caption.is_some() {
            d.caption = caption;
        }
        if place.is_some() {
            d.place = place;
        }
        if licence.is_some() {
            d.licence = licence;
        }
        d.fields.extend(extra);
        warn(details_warnings(&d, &key.contact));
        Some(d)
    } else {
        None
    };
    let a = reg.amend(&key, &entry, Amendment { ai_training: terms, title, details, ..Default::default() })?;
    println!("Saved change {} to record {}. Verify shows it for every copy of the photo.", a.data.number, entry.signed.record.id);
    Ok(())
}

/// Hand everything framed with this key to a new key (#30).
fn new_key(mut args: Vec<String>) -> Result<(), String> {
    let old = KeyFile::load(Path::new(&flag(&mut args, "--key").unwrap_or(DEFAULT_KEY.into())))?;
    let reg = Registry::open(Path::new(&flag(&mut args, "--registry").unwrap_or(DEFAULT_REGISTRY.into())))?;
    let path = PathBuf::from(flag(&mut args, "--new-key").ok_or("--new-key FILE is required (where to write the new key)")?);
    let profile = reg.latest_profile(&old.public).unwrap_or_else(|| Profile::from_key(&old));
    let mut new = ops::create_key(&path, &profile.name, &profile.contact)?;
    // the same recovery words still apply to the new key
    new.recovery_public = old.recovery_public.clone();
    new.mark_key = old.mark_key.clone();
    new.backup_key = old.backup_key.clone();
    new.save(&path)?;
    reg.hand_over(&old, &new.public)?;
    reg.update_profile(&new, profile)?;
    println!("Made a new key in {} and handed everything framed with the old key to it.", path.display());
    println!("Use the new key from now on. Keep the old one too: it signed the hand-over.");
    Ok(())
}

/// Make the recovery words (#9).
fn recovery_words(mut args: Vec<String>) -> Result<(), String> {
    let key_path = PathBuf::from(flag(&mut args, "--key").unwrap_or(DEFAULT_KEY.into()));
    let reg = Registry::open(Path::new(&flag(&mut args, "--registry").unwrap_or(DEFAULT_REGISTRY.into())))?;
    let words = recovery::set_up(&key_path, &reg)?;
    println!("Your recovery words (save them in your password manager now; Rakkan never stores them):\n");
    for (i, w) in words.split(' ').enumerate() {
        print!("{:>2}. {w:<12}", i + 1);
        if i % 4 == 3 {
            println!();
        }
    }
    println!("\nWith them you can restore your key, your registry and your photos' secret marks on a new");
    println!("computer (`rakkan restore`), or stop a stolen key (`rakkan revoke`). Back up with `rakkan backup`.");
    Ok(())
}

fn backup(mut args: Vec<String>) -> Result<(), String> {
    let key_path = PathBuf::from(flag(&mut args, "--key").unwrap_or(DEFAULT_KEY.into()));
    let reg = PathBuf::from(flag(&mut args, "--registry").unwrap_or(DEFAULT_REGISTRY.into()));
    let to = PathBuf::from(flag(&mut args, "--to").ok_or("--to DIR is required (a folder off this computer is best, e.g. iCloud Drive)")?);
    let p = recovery::back_up(&key_path, &reg, &to, 5)?;
    println!("Backed up to {} (encrypted: only your recovery words open it).", p.display());
    Ok(())
}

fn restore(mut args: Vec<String>) -> Result<(), String> {
    let key_path = PathBuf::from(flag(&mut args, "--key").unwrap_or(DEFAULT_KEY.into()));
    let reg = PathBuf::from(flag(&mut args, "--registry").unwrap_or(DEFAULT_REGISTRY.into()));
    let words = Recovery::from_words(&flag(&mut args, "--words").ok_or("--words \"your 24 words\" is required")?)?;
    let file = PathBuf::from(flag(&mut args, "--backup").ok_or("--backup FILE is required (a rakkan-backup-….fbk)")?);
    let r = recovery::restore(&words, &file, &key_path, &reg)?;
    println!("Restored the key and {} registry files from the backup made {}.", r.files, r.made_at);
    Ok(())
}

fn revoke(mut args: Vec<String>) -> Result<(), String> {
    let key_path = PathBuf::from(flag(&mut args, "--key").unwrap_or(DEFAULT_KEY.into()));
    let reg = Registry::open(Path::new(&flag(&mut args, "--registry").unwrap_or(DEFAULT_REGISTRY.into())))?;
    let words = Recovery::from_words(&flag(&mut args, "--words").ok_or("--words \"your 24 words\" is required")?)?;
    let from = match flag(&mut args, "--from") {
        None => chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        Some(t) => chrono::NaiveDateTime::parse_from_str(&t, "%Y-%m-%d %H:%M")
            .ok()
            .and_then(|d| d.and_local_timezone(chrono::Local).earliest())
            .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, false))
            .ok_or(format!("--from {t}: write it as \"2026-10-28 14:00\""))?,
    };
    let (new, kept) = recovery::revoke_and_replace(&words, &key_path, &reg, &from)?;
    println!("Stopped the old key from {from}. A new key ({}…) now holds all your photos.", new.public.get(..16).unwrap_or(&new.public));
    println!("The old key file is kept as {}.", kept.display());
    Ok(())
}

fn verify(mut args: Vec<String>) -> Result<(), String> {
    let key_path = PathBuf::from(flag(&mut args, "--key").unwrap_or(DEFAULT_KEY.into()));
    let reg = Registry::open(Path::new(&flag(&mut args, "--registry").unwrap_or(DEFAULT_REGISTRY.into())))?;
    // your own photos' secret marks (#9) need your secret-mark key
    reg.set_mark_key(KeyFile::load(&key_path).ok().and_then(|k| k.mark_key()));
    for f in args.iter().skip(1) {
        println!("{}", ops::verify(Path::new(f), &reg)?.text());
    }
    Ok(())
}

/// #42: a PDF proving a copy is the photographer's, for a takedown request or a dispute.
fn evidence_pack(mut args: Vec<String>) -> Result<(), String> {
    let key_path = PathBuf::from(flag(&mut args, "--key").unwrap_or(DEFAULT_KEY.into()));
    let reg = Registry::open(Path::new(&flag(&mut args, "--registry").unwrap_or(DEFAULT_REGISTRY.into())))?;
    reg.set_mark_key(KeyFile::load(&key_path).ok().and_then(|k| k.mark_key()));
    let out = flag(&mut args, "--out").map(PathBuf::from);
    let framed = flag(&mut args, "--framed").map(PathBuf::from);
    let bitcoin = switch(&mut args, "--bitcoin");
    let copy = PathBuf::from(args.get(1).ok_or("usage: rakkan evidence-pack COPY [--out FILE.pdf] [--framed FRAMED] [--bitcoin] [--key FILE] [--registry DIR]")?);
    let check = |s: &rakkan::record::SignedRecord| bitcoin_date(&reg, s);
    let pack = rakkan::pack::build(&copy, &reg, framed.as_deref(), bitcoin.then_some(&check as rakkan::pack::DateCheck))?;
    let out = out.unwrap_or_else(|| {
        let stem = copy.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "copy".into());
        copy.with_file_name(format!("{stem}-evidence.pdf"))
    });
    std::fs::write(&out, &pack.pdf).map_err(|e| format!("can't write {}: {e}", out.display()))?;
    println!("{}", pack.verification.headline());
    println!("Evidence pack written to {}", out.display());
    for n in &pack.notes {
        println!("  note: {n}");
    }
    Ok(())
}

/// A record's Bitcoin date, checked online (#32).
#[cfg(feature = "sync")]
fn bitcoin_date(reg: &Registry, s: &rakkan::record::SignedRecord) -> Result<Option<(u64, u64)>, String> {
    rakkan::sync::dated(reg, &rakkan::ledger::Item::Record(s.clone()))
}

#[cfg(not(feature = "sync"))]
fn bitcoin_date(_reg: &Registry, _s: &rakkan::record::SignedRecord) -> Result<Option<(u64, u64)>, String> {
    Err("this build of Rakkan can't reach a registry".into())
}

/// #20: would Rakkan frame these files? Prints the evidence it finds, or why it would refuse.
fn evidence(args: Vec<String>) -> Result<(), String> {
    if args.len() < 2 {
        return Err("usage: rakkan evidence FILE...".into());
    }
    let (mut yes, mut no) = (0, 0);
    for f in args.iter().skip(1) {
        let p = Path::new(f);
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if ops::is_raw(p) {
            println!("raw  {name}: framed from the raw file (see `rakkan raw-check`)");
            yes += 1;
            continue;
        }
        let bytes = match std::fs::read(p) {
            Ok(b) => b,
            Err(e) => {
                println!("no   {name}: can't read it: {e}");
                no += 1;
                continue;
            }
        };
        match rakkan::evidence::assess(p, &rakkan::evidence::read(&bytes)) {
            Ok(c) => {
                println!("yes  {name}: {}", c.describe());
                yes += 1;
            }
            Err(e) => {
                println!("no   {e}");
                no += 1;
            }
        }
    }
    println!("\n{yes} would be framed, {no} refused");
    Ok(())
}

/// Re-save the pixels only, dropping all metadata, as a social platform does.
fn strip(args: Vec<String>) -> Result<(), String> {
    let [_, input, output] = args.as_slice() else {
        return Err("usage: rakkan strip IN OUT".into());
    };
    let img = load(Path::new(input))?;
    img.save(output).map_err(|e| format!("{output}: {e}"))?;
    println!("Saved the pixels of {input} as {output}, without metadata.");
    Ok(())
}

/// Fingerprint robustness and false-match test over a folder of photos.
fn fp_test(dir: &Path) -> Result<(), String> {
    let mut files: Vec<_> = std::fs::read_dir(dir).map_err(|e| e.to_string())?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| ops::is_readable(p)).collect();
    files.sort();
    let imgs: Vec<RgbImage> = files.iter().map(|f| load(f)).collect::<Result<_, _>>()?;
    let name = |k: usize| files[k].file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let t0 = std::time::Instant::now();
    let fps: Vec<fp::Fingerprint> = imgs.iter().map(fp::reference).collect();
    println!("fingerprinted {} photos in {:.2} s; points per photo: {:?}", imgs.len(), t0.elapsed().as_secs_f64(), fps.iter().map(|f| f.points.len()).collect::<Vec<_>>());
    let (mut worst_false, mut false_same) = (0, 0);
    for i in 0..fps.len() {
        let fi = fp::fingerprint(&imgs[i]);
        for (j, fj) in fps.iter().enumerate() {
            if i != j {
                let m = fp::compare(&fi, fj);
                worst_false = worst_false.max(m.inliers);
                false_same += m.is_same() as usize;
            }
        }
    }
    let atks = attacks::fingerprint_attacks();
    let mut ok = vec![0; atks.len()];
    let (mut worst_attacked_false, mut attacked_same, mut attacked_pairs) = (0, 0, 0);
    for (k, img) in imgs.iter().enumerate() {
        println!("\n{}", name(k));
        for (ai, (aname, atk)) in atks.iter().enumerate() {
            let a = atk(img);
            let (m, mirrored) = ops::best_match(&a, &fps[k]);
            if m.is_same() {
                ok[ai] += 1;
            }
            let fa = fp::fingerprint(&a);
            for (j, f) in fps.iter().enumerate() {
                if j != k {
                    let fm = fp::compare(&fa, f);
                    if fm.inliers >= 10 {
                        println!("    ! {aname} copy vs {}: {} of {}, {} cells", name(j), fm.inliers, fm.candidates, fm.cells);
                    }
                    worst_attacked_false = worst_attacked_false.max(fm.inliers);
                    attacked_same += fm.is_same() as usize;
                    attacked_pairs += 1;
                }
            }
            println!(
                "  {:<38} {} score {:4} of {:3} pairs  {:2} cells  scale {:.2}  turn {:6.1}°{}",
                aname,
                if m.is_same() { "✔" } else { "✘" },
                m.inliers,
                m.candidates,
                m.cells,
                m.scale(),
                m.angle(),
                if mirrored { "  (mirrored)" } else { "" }
            );
        }
    }
    println!("\n=== summary over {} photos ===", imgs.len());
    for (ai, (aname, _)) in atks.iter().enumerate() {
        println!("{:<38} {}/{}", aname, ok[ai], imgs.len());
    }
    println!("unrelated pairs: originals highest score {worst_false}, wrongly the same {false_same}/{}", fps.len() * fps.len().saturating_sub(1));
    println!("attacked copies vs other photos: highest score {worst_attacked_false}, wrongly the same {attacked_same}/{attacked_pairs}");
    println!("(same photo = at least {} agreeing points over at least {} of 64 cells)", fp::MIN_INLIERS, fp::MIN_CELLS);
    Ok(())
}

/// False-match scan over a large folder of photos (#6); see [`ops::scan`].
fn fp_scan(dir: &Path) -> Result<(), String> {
    let last = std::sync::Mutex::new(String::new());
    let progress = |_: f32, msg: &str| {
        let mut l = last.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // one line per stage on stderr, not per photo
        let stage = msg.split(' ').next().unwrap_or("").to_string();
        if *l != stage {
            eprintln!("{msg}…");
            *l = stage;
        }
    };
    let report = ops::scan(dir, &progress, &std::sync::atomic::AtomicBool::new(false))?;
    print!("{}", report.text());
    Ok(())
}

/// Describe and check raw files as a verified frame would (#4).
fn raw_check(args: Vec<String>) -> Result<(), String> {
    #[cfg(feature = "raw")]
    {
        for f in args.iter().skip(1) {
            let t = std::time::Instant::now();
            let insp = rakkan::raw::inspect(Path::new(f), Some(1600), false)?;
            println!("{f}");
            println!("  {}", insp.original.describe());
            println!("  SHA-256 {}", insp.original.sha256);
            for c in &insp.checks {
                let mark = match c.passed {
                    Some(true) => "✔",
                    Some(false) => "✘",
                    None => "–",
                };
                println!("    {mark} {:<15} {}", c.name, c.detail);
            }
            println!("  → {} ({:.1} s)", if insp.genuine() { "passes the camera-raw checks" } else { "FAILS the camera-raw checks" }, t.elapsed().as_secs_f64());
            if let Some(out) = std::env::var_os("RAKKAN_RAW_RENDER") {
                insp.image.save(&out).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
    #[cfg(not(feature = "raw"))]
    {
        let _ = args;
        Err("this build of Rakkan doesn't read raw files".into())
    }
}

/// Send every signed item to a public registry and keep the receipts (#8).
fn sync(mut args: Vec<String>) -> Result<(), String> {
    let reg = Registry::open(Path::new(&flag(&mut args, "--registry").unwrap_or(DEFAULT_REGISTRY.into())))?;
    let url = args.get(1).ok_or("usage: rakkan sync URL [--registry DIR]")?;
    #[cfg(feature = "sync")]
    {
        let r = rakkan::sync::sync(&reg, url)?;
        println!("Logged {} item(s) in the public ledger at {url} ({} already there; the ledger holds {}).", r.logged, r.already, r.tree_size);
        println!("Receipts are kept in {} and checked against the log key {}…", reg.dir.join("receipts").display(), r.log_key.get(..16).unwrap_or(""));
        for (item, why) in &r.refused {
            println!("  refused: {item}: {why}");
        }
        Ok(())
    }
    #[cfg(not(feature = "sync"))]
    {
        let _ = (reg, url);
        Err("this build of Rakkan can't reach a registry".into())
    }
}

/// Check a photo's kept ledger receipt, with no network (#8, #15).
fn receipt(mut args: Vec<String>) -> Result<(), String> {
    let reg = Registry::open(Path::new(&flag(&mut args, "--registry").unwrap_or(DEFAULT_REGISTRY.into())))?;
    let id = args.get(1).ok_or("usage: rakkan receipt RECORD_ID [--registry DIR]")?;
    let e = reg.get(u64::from_str_radix(id, 16).map_err(|_| "a record ID is 16 hex digits")?).ok_or(format!("record {id} isn't in {}", reg.dir.display()))?;
    let item = rakkan::ledger::Item::Record(e.signed);
    let r = reg.receipt_for(&item).ok_or("no receipt: sync first (rakkan sync URL)")?;
    let key = std::fs::read_to_string(reg.dir.join("public-registry.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("log_key").and_then(|k| k.as_str()).map(str::to_string))
        .ok_or("no pinned registry key: sync first")?;
    r.verify(&item, &key)?;
    println!("{id}: in the public ledger as item {} of {}, under a tree head signed {}.", r.leaf_index + 1, r.tree_head.size, r.tree_head.time);
    println!("  leaf {}  root {}", r.leaf_hash, r.tree_head.root);
    println!("  checked: the record hashes to the leaf, {} proof hash(es) lead to the root, the log key signed it.", r.proof.len());
    #[cfg(feature = "sync")]
    if args.iter().any(|a| a == "--bitcoin") {
        match rakkan::sync::dated(&reg, &item)? {
            Some((height, time)) => {
                let when = chrono::DateTime::from_timestamp(time as i64, 0).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M %Z").to_string()).unwrap_or_default();
                println!("  existed by Bitcoin block {height} ({when}): the ledger's stamped root, checked against the block's Merkle root.");
            }
            None => println!("  not yet in a Bitcoin-confirmed stamp: stamps are made daily and confirm a few hours later."),
        }
    }
    Ok(())
}

/// A photo's AI terms, or the photos copies show, from a public registry.
fn lookup(args: Vec<String>, search: bool) -> Result<(), String> {
    let url = args.get(1).ok_or(if search { "usage: rakkan search URL COPY..." } else { "usage: rakkan terms URL RECORD_ID" })?;
    #[cfg(feature = "sync")]
    {
        if !search {
            let id = args.get(2).ok_or("usage: rakkan terms URL RECORD_ID")?;
            println!("{id}: AI training {}", rakkan::sync::terms(url, id)?);
            return Ok(());
        }
        for f in args.iter().skip(2) {
            let hits = rakkan::sync::search(url, &load(Path::new(f))?)?;
            if hits.is_empty() {
                println!("{f}: no registered photo matches");
            }
            for h in hits {
                println!(
                    "{f}: record {} by its {} ({} points{}), AI training {}",
                    h.record_id,
                    h.by,
                    h.points,
                    h.agreement.map_or(String::new(), |a| format!(", pictures agree {:.0} %", a * 100.0)),
                    h.ai_training
                );
            }
        }
        Ok(())
    }
    #[cfg(not(feature = "sync"))]
    {
        let _ = (url, search);
        Err("this build of Rakkan can't reach a registry".into())
    }
}

fn main() {
    // Rakkan uses 64-bit watermark IDs
    wm::set_id_bits(64);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("keygen") => keygen(args),
        Some("export") => export(args),
        Some("verify") => verify(args),
        Some("profile") => profile(args),
        Some("amend") => amend(args),
        Some("new-key") => new_key(args),
        Some("recovery") => recovery_words(args),
        Some("backup") => backup(args),
        Some("restore") => restore(args),
        Some("revoke") => revoke(args),
        Some("sync") => sync(args),
        Some("receipt") => receipt(args),
        Some("terms") => lookup(args, false),
        Some("search") => lookup(args, true),
        Some("strip") => strip(args),
        Some("raw-check") => raw_check(args),
        Some("evidence") => evidence(args),
        Some("evidence-pack") => evidence_pack(args),
        Some("fp-scan") => args.get(1).ok_or("usage: rakkan fp-scan DIR".to_string()).and_then(|d| fp_scan(Path::new(d))),
        Some("fp-test") => args.get(1).ok_or("usage: rakkan fp-test DIR".to_string()).and_then(|d| fp_test(Path::new(d))),
        _ => Err(
            "usage: rakkan keygen | export | verify | profile | amend | new-key | recovery | backup | restore | revoke | sync | receipt | terms | search | evidence | strip | fp-test (see the README)"
                .into(),
        ),
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
