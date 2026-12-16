//! The Rakkan operations the command-line tool and the desktop app share: framing a photo,
//! verifying a copy, the already-framed check, test copies and the false-match scan. Each returns
//! a structured result; long ones report progress and can be cancelled.

use crate::record::{self, AiTraining, Entry, KeyFile, Original, Record, Registry, SignedRecord, StoredFingerprint, StoredThumb, Trust};
use crate::{attacks, evidence, fp, wm};
use image::RgbImage;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// File extensions Rakkan reads as ordinary pictures.
pub const READABLE: [&str; 6] = ["jpg", "jpeg", "png", "tif", "tiff", "webp"];

/// Raw camera file extensions.
pub const RAW: [&str; 16] = ["dng", "cr2", "cr3", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2", "pef", "srw", "erf", "mef", "mrw"];

fn ext_in(p: &Path, list: &[&str]) -> bool {
    p.extension().is_some_and(|e| list.contains(&e.to_string_lossy().to_ascii_lowercase().as_str()))
}

/// Whether Rakkan can open `p`: ordinary pictures, raw files (with the `raw` feature) and, on a
/// Mac, HEIC. A file whose name says raw or HEIC but which is really a JPEG, PNG or WebP is
/// readable anywhere.
pub fn is_readable(p: &Path) -> bool {
    if ext_in(p, &READABLE) {
        return true;
    }
    let content = sniff(p);
    let plain = matches!(content, Content::Jpeg | Content::Png | Content::Webp);
    let heif_ok = cfg!(target_os = "macos");
    if has_raw_name(p) {
        return plain || (content == Content::Heif && heif_ok) || (cfg!(feature = "raw") && content != Content::Heif);
    }
    is_heic(p) && (plain || heif_ok)
}

/// What a file really holds, judged by its first bytes: names can lie (#24). Photos exported or
/// synced by some apps keep a raw file's name (`IMG_0042.DNG`) while holding a JPEG.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Content {
    Jpeg,
    Png,
    Webp,
    /// HEIC/HEIF (an ISO media file with an image brand)
    Heif,
    /// anything else, raw files included
    Other,
}

impl Content {
    pub fn name(self) -> &'static str {
        match self {
            Content::Jpeg => "JPEG",
            Content::Png => "PNG",
            Content::Webp => "WebP",
            Content::Heif => "HEIC",
            Content::Other => "other",
        }
    }
}

/// Classify the first bytes of a file.
pub fn sniff_bytes(head: &[u8]) -> Content {
    const HEIF_BRANDS: [&[u8; 4]; 8] = [b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"mif1", b"msf1"];
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Content::Jpeg
    } else if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Content::Png
    } else if head.get(0..4) == Some(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        Content::Webp
    } else if head.get(4..8) == Some(b"ftyp") && head.get(8..12).is_some_and(|b| HEIF_BRANDS.iter().any(|h| h.as_slice() == b)) {
        Content::Heif
    } else {
        Content::Other
    }
}

/// What the file at `p` holds (see `Content`). Remembered per path, size and modification time,
/// so the app's file list can ask on every repaint without reading the disk each time.
pub fn sniff(p: &Path) -> Content {
    use std::collections::HashMap;
    use std::io::Read;
    use std::sync::{Mutex, OnceLock, PoisonError};
    type Key = (PathBuf, u64, Option<std::time::SystemTime>);
    static MEMO: OnceLock<Mutex<HashMap<Key, Content>>> = OnceLock::new();
    let Ok(md) = std::fs::metadata(p) else { return Content::Other };
    let key = (p.to_path_buf(), md.len(), md.modified().ok());
    let memo = MEMO.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(c) = memo.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return *c;
    }
    let mut head = Vec::with_capacity(16);
    let c = match std::fs::File::open(p) {
        Ok(f) => match f.take(16).read_to_end(&mut head) {
            Ok(_) => sniff_bytes(&head),
            Err(_) => Content::Other,
        },
        Err(_) => Content::Other,
    };
    let mut m = memo.lock().unwrap_or_else(PoisonError::into_inner);
    if m.len() > 20_000 {
        m.clear();
    }
    m.insert(key, c);
    c
}

/// A raw camera file's name (by extension), whatever it holds.
pub fn has_raw_name(p: &Path) -> bool {
    ext_in(p, &RAW)
}

/// A file named as a raw (`.DNG`, `.ORF`, …) that really holds an ordinary picture: what it
/// holds. Such a file is read as that picture and can only make a self-declared frame.
pub fn disguised_raw(p: &Path) -> Option<Content> {
    if !has_raw_name(p) {
        return None;
    }
    let c = sniff(p);
    (c != Content::Other).then_some(c)
}

/// The explanation shown for a disguised raw file.
pub fn disguised_note(p: &Path, really: Content) -> String {
    let ext = p.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    format!("named .{ext} but it's really a {}, not a raw file from a camera", really.name())
}

/// A raw camera file: a raw file's name, and not an ordinary picture inside.
pub fn is_raw(p: &Path) -> bool {
    has_raw_name(p) && disguised_raw(p).is_none()
}

/// An HEIC/HEIF photo (iPhones save these).
pub fn is_heic(p: &Path) -> bool {
    ext_in(p, &["heic", "heif", "hif"])
}

/// Whether the raw reader is built in.
pub const READS_RAW: bool = cfg!(feature = "raw");

/// Open a photo as RGB. Raw files are developed at full size with a neutral rendering.
pub fn load(p: &Path) -> Result<RgbImage, String> {
    if is_raw(p) {
        #[cfg(feature = "raw")]
        {
            let bytes = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let raw = lightcraft_raw::decode(&bytes).map_err(|e| format!("{name}: can't read this raw file: {e}"))?;
            return crate::raw::render(&raw, None, false);
        }
        #[cfg(not(feature = "raw"))]
        return Err(format!("{}: this build of Rakkan doesn't read raw files", p.display()));
    }
    let content = sniff(p);
    if content == Content::Heif || (is_heic(p) && content == Content::Other) {
        return load_heic(p);
    }
    // by content, not by name: a JPEG named .DNG or .heic, or a PNG named .jpg, still opens
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", p.display());
    let reader = image::ImageReader::open(p).map_err(|e| err(&e))?.with_guessed_format().map_err(|e| err(&e))?;
    // turned upright as the camera's orientation tag says (phones save portraits sideways)
    let mut decoder = reader.into_decoder().map_err(|e| err(&e))?;
    let orientation = image::ImageDecoder::orientation(&mut decoder).unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder).map_err(|e| err(&e))?;
    img.apply_orientation(orientation);
    Ok(img.to_rgb8())
}

/// HEIC needs an HEVC decoder, and there's no pure-Rust one yet; macOS has one built in, which
/// its `sips` tool exposes. Elsewhere, export a JPEG first.
fn load_heic(p: &Path) -> Result<RgbImage, String> {
    // phones and uploads often hand over a JPEG that kept the .heic name
    if let Ok(img) = std::fs::read(p).map_err(|e| e.to_string()).and_then(|b| image::load_from_memory(&b).map_err(|e| e.to_string())) {
        return Ok(img.to_rgb8());
    }
    if !cfg!(target_os = "macos") {
        return Err(format!("{}: HEIC photos can only be read on a Mac for now; export or save it as a JPEG first", p.display()));
    }
    let tmp = std::env::temp_dir().join(format!("rakkan-heic-{}-{}.png", std::process::id(), rand_core::RngCore::next_u32(&mut rand_core::OsRng)));
    let out = std::process::Command::new("sips").args(["-s", "format", "png"]).arg(p).arg("--out").arg(&tmp).output().map_err(|e| format!("{}: couldn't run sips to read HEIC: {e}", p.display()))?;
    let img = if out.status.success() {
        image::open(&tmp).map(|i| i.to_rgb8()).map_err(|e| format!("{}: {e}", p.display()))
    } else {
        Err(format!("{}: sips couldn't convert it: {}", p.display(), String::from_utf8_lossy(&out.stderr).trim()))
    };
    let _ = std::fs::remove_file(&tmp);
    img
}

/// Pair photos with the raw files they were exported from, so they make verified frames: a raw
/// in the list, or next to the photo on disk, whose name the photo's name starts with
/// (`_DSC6299.NEF` → `_DSC6299.jpg`, `_DSC6299-Edit.jpg`). Raw files left over are framed
/// straight from the raw. Returns (photo, original) in the order given.
pub fn pair_originals(files: &[PathBuf]) -> Vec<(PathBuf, Option<PathBuf>)> {
    let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let made_from = |photo: &Path, raw: &Path| {
        let (ps, rs) = (stem(photo), stem(raw));
        !rs.is_empty() && (ps == rs || ps.strip_prefix(&rs).is_some_and(|rest| rest.starts_with(['-', '_', ' ', '.', '('])))
    };
    let raws: Vec<&PathBuf> = files.iter().filter(|p| is_raw(p)).collect();
    let mut used: Vec<PathBuf> = Vec::new();
    let mut out = Vec::new();
    for f in files.iter().filter(|p| !is_raw(p)) {
        let listed = raws.iter().find(|r| made_from(f, r)).map(|r| (*r).clone());
        let beside = || {
            let dir = f.parent()?;
            let mut v: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|r| is_raw(r) && made_from(f, r)).collect();
            v.sort();
            v.into_iter().next()
        };
        let original = if READS_RAW { listed.or_else(beside) } else { None };
        if let Some(o) = &original {
            used.push(o.clone());
        }
        out.push((f.clone(), original));
    }
    for r in raws {
        if !used.contains(r) {
            out.push((r.clone(), None));
        }
    }
    out
}

/// One check of a raw file (see `raw::checks`).
#[derive(Clone, Debug)]
pub struct RawCheck {
    pub name: &'static str,
    /// `None`: couldn't be judged; not counted against the file.
    pub passed: Option<bool>,
    pub detail: String,
}

/// Where the app keeps the key and the registry: the platform's per-user app-data folder.
pub fn default_data_dir() -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support").join("Rakkan")
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or(home).join("Rakkan")
    } else {
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local").join("share")).join("rakkan")
    }
}

/// Create a signing key at `path`, refusing to overwrite one.
pub fn create_key(path: &Path, name: &str, contact: &str) -> Result<KeyFile, String> {
    if name.trim().is_empty() || contact.trim().is_empty() {
        return Err("a name and a contact (email or website) are both needed".into());
    }
    if path.exists() {
        return Err(format!("{} already exists: refusing to overwrite a key (photos signed with it would lose their proof)", path.display()));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
    }
    let k = KeyFile::generate(name.trim(), contact.trim());
    std::fs::write(path, serde_json::to_string_pretty(&k).map_err(|e| e.to_string())?).map_err(|e| format!("can't write {}: {e}", path.display()))?;
    Ok(k)
}

/// Best fingerprint match of a copy against a stored fingerprint, trying the copy mirrored too.
pub fn best_match(copy: &RgbImage, of: &fp::Fingerprint) -> (fp::Match, bool) {
    let m = fp::compare(&fp::fingerprint(copy), of);
    if m.is_same() && m.inliers >= STRONG_MATCH {
        return (m, false);
    }
    let mm = fp::compare(&fp::fingerprint(&attacks::mirror(copy)), of);
    if (mm.is_same(), mm.inliers) > (m.is_same(), m.inliers) { (mm, true) } else { (m, false) }
}

/// Agreeing points above which a fingerprint match is taken as it is; below it, the mirror image
/// is tried too and the better match kept (a mirrored copy can match weakly unmirrored, with a
/// wrong map: #29).
const STRONG_MATCH: usize = 60;

/// A confirmed registry match: the fingerprint match, whether the copy was mirrored, the picture
/// agreement, and the entry.
pub struct Registered {
    pub m: fp::Match,
    pub mirrored: bool,
    pub agreement: Option<f32>,
    pub entry: Entry,
}

/// The best confirmed registry match for a copy: the fingerprint must match and, where the entry
/// has a thumbnail, the pictures must agree pixel for pixel (see `fp::confirmed`).
pub fn find_registered(img: &RgbImage, reg: &Registry) -> Option<Registered> {
    registered_matches(img, reg).into_iter().next()
}

/// Threads busy with whole photos right now (a batch being framed, a scan, several files being
/// checked): each registers itself with [`worker`], so work inside one photo shares the cores
/// with the others instead of every photo starting a full set of threads of its own.
static WORKERS: AtomicUsize = AtomicUsize::new(0);

/// Held by a thread working through whole photos, for as long as it does.
pub struct Worker(());

/// Register the calling thread as working through whole photos (see [`WORKERS`]).
pub fn worker() -> Worker {
    WORKERS.fetch_add(1, Ordering::Relaxed);
    Worker(())
}

impl Drop for Worker {
    fn drop(&mut self) {
        WORKERS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// How many threads a registry search may use: the cores (at most 8) shared among the photo
/// workers running now, and one for a small registry (threads would cost more than they save).
fn search_threads(entries: usize) -> usize {
    if entries < 64 {
        return 1;
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8);
    (cores / WORKERS.load(Ordering::Relaxed).max(1)).clamp(1, entries)
}

/// Every confirmed registry match for a copy, most agreeing points first (a burst of shots can
/// match several registered photos: #23).
pub fn registered_matches(img: &RgbImage, reg: &Registry) -> Vec<Registered> {
    let indexed = reg.indexed();
    if indexed.is_empty() {
        return Vec::new();
    }
    // the copy's fingerprint (and its mirror image's, if needed) once, not once per entry (#22)
    let q = fp::fingerprint(img);
    let mirror = std::sync::OnceLock::new();
    let qm = || mirror.get_or_init(|| fp::fingerprint(&attacks::mirror(img)));
    let small = std::sync::OnceLock::new();
    let small_m = std::sync::OnceLock::new();
    let k = fp::CANON as f64 / img.width().max(img.height()).max(1) as f64;
    let cc = (((img.width() as f64 * k).round() as u32).max(1), ((img.height() as f64 * k).round() as u32).max(1));
    let check = |(e, rf): &(Entry, fp::Fingerprint)| -> Option<Registered> {
        let m = fp::compare(&q, rf);
        // a weak match may be a mirrored copy matching by chance: the mirror image decides
        let (m, mirrored) = if m.is_same() && m.inliers >= STRONG_MATCH {
            (m, false)
        } else {
            let mm = fp::compare(qm(), rf);
            if (mm.is_same(), mm.inliers) > (m.is_same(), m.inliers) { (mm, true) } else { (m, false) }
        };
        if !m.is_same() {
            return None;
        }
        let thumb = e.thumbnail.as_ref().and_then(|t| t.to_gray());
        let copy = if mirrored { small_m.get_or_init(|| fp::gray(&attacks::mirror(img), 768)) } else { small.get_or_init(|| fp::gray(img, 768)) };
        let agreement = thumb.and_then(|t| fp::picture_agreement(copy, cc, &m, &t, (rf.width, rf.height)));
        fp::confirmed(&m, agreement).then_some(Registered { m, mirrored, agreement, entry: e.clone() })
    };
    // every entry is compared on its own, so a big registry is searched on several cores (#40):
    // contiguous chunks, joined in order, give the same list whatever the number of threads
    let threads = search_threads(indexed.len());
    let mut out: Vec<Registered> = if threads <= 1 {
        indexed.iter().filter_map(check).collect()
    } else {
        let per = indexed.len().div_ceil(threads).max(1);
        let check = &check;
        std::thread::scope(|sc| {
            let hs: Vec<_> = indexed.chunks(per).map(|c| sc.spawn(move || c.iter().filter_map(check).collect::<Vec<_>>())).collect();
            hs.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
        })
    };
    out.sort_by_key(|r| std::cmp::Reverse(r.m.inliers));
    out
}

/// What tells one shot from another when two pictures look the same (#23): the capture time
/// (to a fraction of a second when the camera records it), the file's number, and the raw file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shot {
    /// `YYYY-MM-DDTHH:MM:SS[.ff]`
    pub captured_at: Option<String>,
    pub file_name: Option<String>,
    pub raw_sha256: Option<String>,
}

impl Shot {
    /// The shot a framed record describes.
    pub fn of_record(r: &Record) -> Shot {
        let c = r.capture.as_ref();
        let o = r.original.as_ref();
        Shot {
            captured_at: c.and_then(|c| c.captured_at.clone()).or_else(|| o.and_then(|o| o.captured_at.as_deref().and_then(evidence::xmp_time))),
            file_name: c.and_then(|c| c.source_file.clone()).or_else(|| o.map(|o| o.file_name.clone())),
            raw_sha256: o.map(|o| o.sha256.clone()),
        }
    }
}

/// A camera file name's counter: `_DSC6299-Edit.jpg` → ("_dsc", 6299). Edits and copies keep
/// the number; the next shot gets the next one.
fn file_number(name: &str) -> Option<(String, u64)> {
    let stem = Path::new(name).file_stem()?.to_string_lossy().to_lowercase();
    let start = stem.find(|c: char| c.is_ascii_digit())?;
    let digits: String = stem.get(start..)?.chars().take_while(char::is_ascii_digit).take(12).collect();
    Some((stem.get(..start)?.to_string(), digits.parse().ok()?))
}

/// Two shots taken close together: capture times at most ten minutes apart, or (without times)
/// file numbers at most 20 apart. Used by the scan to call a match "another shot of the same
/// scene" rather than a false match (#23).
pub fn taken_close_together(a: &Shot, b: &Shot) -> bool {
    if let (Some(x), Some(y)) = (a.captured_at.as_deref().and_then(evidence::parse_time), b.captured_at.as_deref().and_then(evidence::parse_time)) {
        return (x - y).num_seconds().abs() <= 600;
    }
    match (a.file_name.as_deref().and_then(file_number), b.file_name.as_deref().and_then(file_number)) {
        (Some(na), Some(nb)) => na.0 == nb.0 && na.1.abs_diff(nb.1) <= 20,
        _ => false,
    }
}

/// Whether two near-identical pictures are different shots (a burst), and why; None when they
/// look like the same shot (a duplicate, a re-edit or a re-export of one capture).
pub fn different_shots(a: &Shot, b: &Shot) -> Option<String> {
    if let (Some(x), Some(y)) = (&a.raw_sha256, &b.raw_sha256)
        && x == y
    {
        return None;
    }
    if let (Some(x), Some(y)) = (&a.captured_at, &b.captured_at)
        && let (Some(tx), Some(ty)) = (evidence::parse_time(x), evidence::parse_time(y))
    {
        let gap = (tx - ty).num_milliseconds().unsigned_abs();
        let fractions = x.contains('.') && y.contains('.');
        if gap >= 1000 || (fractions && gap > 0) {
            let secs = gap as f64 / 1000.0;
            let when = if secs < 60.0 {
                format!("{secs:.2} s")
            } else if secs < 7200.0 {
                format!("{:.0} min", secs / 60.0)
            } else {
                format!("{:.0} h", secs / 3600.0)
            };
            return Some(format!("taken {when} apart"));
        }
        if fractions {
            return None; // the same instant, to a fraction of a second: the same shot
        }
    }
    let (na, nb) = (a.file_name.as_deref().and_then(file_number)?, b.file_name.as_deref().and_then(file_number)?);
    (na.0 == nb.0 && na.1 != nb.1 && na.1.abs_diff(nb.1) <= 1000).then(|| format!("file numbers {} and {}", nb.1, na.1))
}

/// Straighten a copy into the registered photo's frame using the fingerprint's perspective map,
/// then read the watermark there (slanted phone shots the reader can't undo on its own).
pub fn straighten_and_read(copy: &RgbImage, m: &fp::Match, e: &Entry) -> Option<u64> {
    let (out, _) = straighten(copy, m, e.signed.record.width, e.signed.record.height, e.fingerprint.width, 2600)?;
    wm::detect(out.as_raw(), out.width() as usize, out.height() as usize).id
}

/// A copy redrawn into the registered photo's frame (`reg_w` × `reg_h`, shrunk to at most
/// `max_long` px) with the fingerprint match's perspective map, and which pixels the copy covers.
pub fn straighten(copy: &RgbImage, m: &fp::Match, reg_w: u32, reg_h: u32, fp_width: u32, max_long: u32) -> Option<(RgbImage, Vec<bool>)> {
    let (cw, ch) = (copy.width() as f64, copy.height() as f64);
    if cw < 2.0 || ch < 2.0 {
        return None;
    }
    let kc = fp::CANON as f64 / cw.max(ch);
    let (ew, eh) = (reg_w.max(1), reg_h.max(1));
    let kr = fp_width as f64 / ew as f64;
    let inv = fp::invert_homography(&m.homography)?;
    let out_k = (max_long as f64 / ew.max(eh) as f64).min(1.0);
    let (ow, oh) = ((((ew as f64) * out_k).round() as u32).max(1), (((eh as f64) * out_k).round() as u32).max(1));
    let mut out = RgbImage::new(ow, oh);
    let mut covered = vec![false; (ow * oh) as usize];
    for (x, y, px) in out.enumerate_pixels_mut() {
        let (rx, ry) = ((x as f64 + 0.5) / out_k * kr, (y as f64 + 0.5) / out_k * kr);
        let wd = inv[6] * rx + inv[7] * ry + 1.0;
        if wd.abs() < 1e-9 {
            continue;
        }
        let (qx, qy) = ((inv[0] * rx + inv[1] * ry + inv[2]) / wd / kc - 0.5, (inv[3] * rx + inv[4] * ry + inv[5]) / wd / kc - 0.5);
        if qx < 0.0 || qy < 0.0 || qx > cw - 1.0 || qy > ch - 1.0 {
            continue;
        }
        if let Some(c) = covered.get_mut((y * ow + x) as usize) {
            *c = true;
        }
        let (x0, y0) = (qx.floor() as u32, qy.floor() as u32);
        let (x1, y1) = ((x0 + 1).min(copy.width() - 1), (y0 + 1).min(copy.height() - 1));
        let (fx, fy) = (qx - x0 as f64, qy - y0 as f64);
        for c in 0..3 {
            let g = |a: u32, b: u32| copy.get_pixel(a, b).0[c] as f64;
            let v = (g(x0, y0) * (1.0 - fx) + g(x1, y0) * fx) * (1.0 - fy) + (g(x0, y1) * (1.0 - fx) + g(x1, y1) * fx) * fy;
            px.0[c] = v.round().clamp(0.0, 255.0) as u8;
        }
    }
    Some((out, covered))
}

/// Check a copy for a registered photo's secret mark (#29), given the fingerprint match that
/// found it (on the mirrored copy when `mirrored`). The z-score; 6 or more is a find.
pub fn secret_score(copy: &RgbImage, m: &fp::Match, mirrored: bool, e: &Entry, seed: u64) -> Option<f32> {
    let flipped;
    let c = if mirrored {
        flipped = attacks::mirror(copy);
        &flipped
    } else {
        copy
    };
    let (out, covered) = straighten(c, m, e.signed.record.width, e.signed.record.height, e.fingerprint.width, 2600)?;
    Some(wm::secret_z(out.as_raw(), out.width() as usize, out.height() as usize, Some(&covered), e.signed.record.width as usize, e.signed.record.height as usize, seed))
}

/// Picture agreement (after the layout match's placement is fine-tuned) at or above which a
/// layout match counts on its own (#29).
pub const LAYOUT_AGREE: f32 = 0.6;

/// How far (in secret-mark cells) the secret-mark reader searches around a layout placement,
/// which is rougher than a fingerprint match's.
const LAYOUT_REACH: f32 = 4.0;

/// A registered photo found by its layout fingerprint (#29): the copy so changed (redrawn, heavily
/// blurred, shrunk to a thumbnail) that the feature points no longer match, but the arrangement
/// of light and dark still does.
pub struct LayoutFound {
    pub entry: Entry,
    pub m: crate::layout::LayoutMatch,
    /// Picture agreement after fine-tuning the placement.
    pub agreement: f32,
    /// The secret mark's score at that placement, when the registry holds the photo's seed.
    pub secret: Option<f32>,
}

impl LayoutFound {
    /// Whether the match counts: the pictures agree, or the photo's secret mark is there.
    pub fn confirmed(&self) -> bool {
        self.agreement >= LAYOUT_AGREE || self.secret.is_some_and(|z| z >= SECRET_FOUND)
    }
}

/// The registered photo a copy shows, found by its layout fingerprint (the finder of last resort,
/// after the watermark and the feature-point fingerprint). Candidates are the photos whose layout
/// code is within `layout::CANDIDATE` bits; each is checked by picture agreement and, where the
/// seed is known, by the secret mark. The best confirmed one, or None.
pub fn find_by_layout(img: &RgbImage, reg: &Registry) -> Option<LayoutFound> {
    let refs = reg.layouts();
    if refs.is_empty() {
        return None;
    }
    let g = fp::gray(img, fp::THUMB as u32);
    let q = crate::layout::query(&g);
    let mut cands: Vec<(&crate::record::LayoutRef, crate::layout::LayoutMatch)> =
        refs.iter().filter_map(|r| crate::layout::compare(&q, &r.layout).filter(|m| m.distance <= crate::layout::CANDIDATE).map(|m| (r, m))).collect();
    cands.sort_by_key(|c| c.1.distance);
    let indexed = reg.indexed();
    let mut best: Option<LayoutFound> = None;
    for (r, m) in cands.into_iter().take(8) {
        let Some((agreement, placed)) = crate::layout::agreement(&g, &r.thumb, &m) else { continue };
        let Some(entry) = indexed.iter().find(|(e, _)| e.signed.record.id == r.id).map(|(e, _)| e.clone()) else { continue };
        let (rw, rh) = (entry.signed.record.width, entry.signed.record.height);
        let secret = reg.seed_of(&entry).and_then(|seed| {
            let (out, covered) = straighten_layout(img, m.in_copy, placed, m.mirrored, rw, rh, 2600)?;
            Some(wm::secret_z_reach(out.as_raw(), out.width() as usize, out.height() as usize, Some(&covered), rw as usize, rh as usize, seed, LAYOUT_REACH))
        });
        let f = LayoutFound { entry, m: crate::layout::LayoutMatch { in_reference: placed, ..m }, agreement, secret };
        let key = |f: &LayoutFound| (f.confirmed(), f.secret.unwrap_or(0.0).max(f.agreement * 10.0));
        if f.confirmed() && best.as_ref().is_none_or(|b| key(&f) > key(b)) {
            best = Some(f);
        }
    }
    best
}

/// A copy redrawn into the registered photo's frame from a layout-fingerprint placement (#29):
/// `in_copy` (normalised) of the copy shows `in_reference` (normalised) of the registered photo
/// (`reg_w` × `reg_h`, shrunk to at most `max_long`). And which pixels the copy covers.
pub fn straighten_layout(copy: &RgbImage, in_copy: (f32, f32, f32, f32), in_reference: (f32, f32, f32, f32), mirrored: bool, reg_w: u32, reg_h: u32, max_long: u32) -> Option<(RgbImage, Vec<bool>)> {
    let (cw, ch) = (copy.width() as f32, copy.height() as f32);
    let (rx, ry, rw, rh) = in_reference;
    let (qx, qy, qw, qh) = in_copy;
    if cw < 2.0 || ch < 2.0 || rw <= 0.0 || rh <= 0.0 {
        return None;
    }
    let k = (max_long as f32 / reg_w.max(reg_h).max(1) as f32).min(1.0);
    let (ow, oh) = (((reg_w as f32 * k).round() as u32).max(1), ((reg_h as f32 * k).round() as u32).max(1));
    let mut out = RgbImage::new(ow, oh);
    let mut covered = vec![false; (ow * oh) as usize];
    for (x, y, px) in out.enumerate_pixels_mut() {
        let (u, v) = (((x as f32 + 0.5) / ow as f32 - rx) / rw, ((y as f32 + 0.5) / oh as f32 - ry) / rh);
        if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
            continue;
        }
        let mut fx = qx + u * qw;
        if mirrored {
            fx = 1.0 - fx;
        }
        let (sx, sy) = (fx * cw - 0.5, (qy + v * qh) * ch - 0.5);
        if sx < 0.0 || sy < 0.0 || sx > cw - 1.0 || sy > ch - 1.0 {
            continue;
        }
        if let Some(c) = covered.get_mut((y * ow + x) as usize) {
            *c = true;
        }
        let (x0, y0) = (sx as u32, sy as u32);
        let (x1, y1) = ((x0 + 1).min(copy.width() - 1), (y0 + 1).min(copy.height() - 1));
        let (ax, ay) = (sx - x0 as f32, sy - y0 as f32);
        for c in 0..3 {
            let g = |a: u32, b: u32| copy.get_pixel(a, b).0[c] as f32;
            let val = (g(x0, y0) * (1.0 - ax) + g(x1, y0) * ax) * (1.0 - ay) + (g(x0, y1) * (1.0 - ax) + g(x1, y1) * ax) * ay;
            px.0[c] = val.round().clamp(0.0, 255.0) as u8;
        }
    }
    Some((out, covered))
}

/// A secret-mark z-score at or above this is a find (#29).
pub const SECRET_FOUND: f32 = 6.0;

/// Refuse to frame a photo someone has already framed (#5): a validly signed record in its
/// metadata, a Frame watermark in its pixels, or a registered photo its fingerprint matches.
/// The photographer's own earlier frame (same key) is allowed: `Ok(Some(note))`. An unsigned or
/// altered record in the metadata is ignored, so a forged record can't block the real owner.
pub fn check_not_framed(bytes: &[u8], img: &RgbImage, reg: &Registry, key: &KeyFile, with_original: bool) -> Result<Option<String>, String> {
    check_not_framed_with(bytes, img, reg, key, with_original, true, &Shot::default())
}

/// [`check_not_framed`]; `look_for_watermark: false` skips the watermark search (a raw file's
/// development: a camera original can't carry one, and the search is slow at full size).
///
/// `shot` describes the photo being framed. A photo that only *looks* like a registered one (no
/// record or watermark of its own) but is a different shot of a burst (#23) is the
/// photographer's own new photo; from another photographer it is still refused, because capture
/// times can be edited, unless both frames come from different raw files.
fn check_not_framed_with(bytes: &[u8], img: &RgbImage, reg: &Registry, key: &KeyFile, with_original: bool, look_for_watermark: bool, shot: &Shot) -> Result<Option<String>, String> {
    // `marked`: found by the file's own record or watermark, so this file is a framed copy
    let refuse = |who: &SignedRecord, how: &str, marked: bool| -> Result<Option<String>, String> {
        let r = &who.record;
        if r.public_key == key.public {
            if marked {
                return Err(format!(
                    "this is already a framed copy (your record {}, framed {}; found by {how}). Frame your original instead: a second watermark on top would lower the picture's quality and damage both marks.",
                    r.id, r.framed_at
                ));
            }
            return Ok(Some(format!("you framed this photo before (record {}, {}, found by {how}); framed it again", r.id, r.framed_at)));
        }
        let level = r.trust();
        let claim = if with_original && level < Trust::VerifiedOriginal {
            " Their frame is only self-declared and you hold the camera original, which outranks it: keep the raw file safe and check it in Verify copies to see the evidence for a dispute."
        } else {
            " If it is yours, the dispute process with your original raw file is the way to claim it."
        };
        Err(format!("already framed by {} (record {}, framed {}, {}; found by {how}). Rakkan won't frame another photographer's photo.{claim}", r.photographer, r.id, r.framed_at, level.describe()))
    };
    let mut note = None;
    if let Some(s) = record::extract_record(bytes) {
        if s.verify().is_ok() {
            return refuse(&s, "the signed record in its metadata", true);
        }
        note = Some("the file carried a Frame record whose signature doesn't check; it was ignored".to_string());
    }
    // read on a copy reduced to at most 2,600 px: the reader finds the pattern at any scale, and
    // a full-size search of a large photo is slow (#22)
    let d = if look_for_watermark {
        let long = img.width().max(img.height());
        if long > 2600 {
            let k = 2600.0 / long as f64;
            let small = attacks::scale(img, k);
            wm::detect_quick(small.as_raw(), small.width() as usize, small.height() as usize)
        } else {
            wm::detect_quick(img.as_raw(), img.width() as usize, img.height() as usize)
        }
    } else {
        wm::Detection::default()
    };
    if let Some(id) = d.id {
        return match reg.get(id) {
            Some(e) => refuse(&e.signed, "its watermark", true),
            None => Err(format!("already framed elsewhere: it carries a Frame watermark (ID {id:016x}) that isn't in this registry.")),
        };
    }
    let mut own_same: Option<SignedRecord> = None;
    let mut notes: Vec<String> = note.into_iter().collect();
    for r in registered_matches(img, reg) {
        let rec = &r.entry.signed.record;
        let burst = different_shots(shot, &Shot::of_record(rec));
        if rec.public_key == key.public {
            // a different shot of a burst is a new photo; the same shot again gets a note
            if burst.is_none() && own_same.is_none() {
                own_same = Some(r.entry.signed.clone());
            }
            continue;
        }
        let other_raw = rec.original.as_ref().map(|o| o.sha256.as_str());
        if let (Some(mine), Some(theirs)) = (shot.raw_sha256.as_deref(), other_raw)
            && mine != theirs
        {
            notes.push(format!(
                "looks nearly the same as {}'s verified frame (record {}, framed {}), but comes from a different raw file{}: framed as your own photo",
                rec.photographer,
                rec.id,
                rec.framed_at,
                burst.map(|b| format!(" ({b})")).unwrap_or_default()
            ));
            continue;
        }
        let refused = refuse(&r.entry.signed, "its fingerprint", false);
        return match (refused, burst) {
            (Err(e), Some(b)) => Err(format!(
                "{e} It looks like a different shot ({b}), but capture times and file names can be edited, so a near-identical photo framed by someone else is refused unless you frame it from its raw file."
            )),
            (other, _) => other,
        };
    }
    if let Some(s) = own_same
        && let Ok(Some(n)) = refuse(&s, "its fingerprint", false)
    {
        notes.push(n);
    }
    Ok((!notes.is_empty()).then(|| notes.join("; ")))
}

/// What to frame with.
#[derive(Clone, Debug)]
pub struct FrameOptions {
    pub terms: AiTraining,
    pub title: Option<String>,
    /// Watermark strength (luma levels; `wm::STRENGTH` by default).
    pub strength: f32,
    /// The camera original (raw file) the input was exported from: makes a verified frame.
    /// Not needed when the input is itself a raw file.
    pub original: Option<PathBuf>,
    /// Caption, place, licence and open fields for the photo (#28).
    pub details: crate::profile::Details,
}

/// A framed photo.
#[derive(Clone, Debug)]
pub struct Framed {
    pub input: PathBuf,
    pub output: PathBuf,
    pub signed: SignedRecord,
    /// A note for the photographer (e.g. "you framed this photo before").
    pub note: Option<String>,
}

/// Frame `input` into `output` (`.jpg` or `.png`) and register it.
pub fn frame(input: &Path, output: &Path, key: &KeyFile, reg: &Registry, opts: &FrameOptions) -> Result<Framed, String> {
    let jpeg = match output.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("jpg" | "jpeg") => true,
        Some("png") => false,
        _ => return Err("the output must end in .jpg or .png".into()),
    };
    // RAKKAN_PROFILE=1: time each stage on stderr (#22)
    let prof = std::env::var_os("RAKKAN_PROFILE").is_some();
    let t0 = std::time::Instant::now();
    let lap = |what: &str| {
        if prof {
            eprintln!("  {:>6.2} s  {what}", t0.elapsed().as_secs_f64());
        }
    };
    let details = opts.details.cleaned();
    details.validate()?;
    let bytes = std::fs::read(input).map_err(|e| format!("{}: {e}", input.display()))?;
    let (mut img, original, processed) = if is_raw(input) {
        let f = framed_from_raw(input)?;
        (f.image, f.original, f.processed)
    } else {
        let img = load(input)?;
        let original = match &opts.original {
            Some(o) => Some(check_export_against(&img, o)?),
            None => None,
        };
        (img, original, None)
    };
    if let Some(o) = &original {
        // the same raw framed before?
        if let Some((e, _)) = reg.indexed().iter().find(|(e, _)| e.signed.record.original.as_ref().is_some_and(|x| x.sha256 == o.sha256)) {
            let r = &e.signed.record;
            if r.public_key != key.public {
                return Err(format!("already framed by {} (record {}, framed {}) from this same raw file ({}): Rakkan won't frame it twice.", r.photographer, r.id, r.framed_at, o.file_name));
            }
        }
    }
    lap("read");
    let name = input.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let meta = if is_raw(input) { evidence::Metadata::default() } else { evidence::read(&bytes) };
    let shot = Shot {
        captured_at: original
            .as_ref()
            .and_then(|o| o.captured_at.as_deref().and_then(evidence::xmp_time))
            .or_else(|| processed.as_ref().and_then(|p| p.capture.captured_at.clone()))
            .or_else(|| meta.captured_at.clone()),
        file_name: Some(name.clone()),
        raw_sha256: original.as_ref().map(|o| o.sha256.clone()),
    };
    let note = check_not_framed_with(&bytes, &img, reg, key, original.is_some(), !is_raw(input), &shot)?;
    lap("already-framed check");
    // a JPEG wearing a raw file's name: framed as the picture it is, and said so (#24)
    let self_declared = disguised_raw(input).map(|c| disguised_note(input, c) + ", so this is a self-declared frame").or_else(|| processed.as_ref().map(|p| p.note.clone()));
    let mut note = match (self_declared, note) {
        (Some(d), Some(n)) => Some(format!("{d}; {n}")),
        (d, n) => d.or(n),
    };
    // #20: only a picture with evidence of being a photo is framed (after the already-framed
    // check, whose refusal says more about a copy of someone's framed photo)
    let capture = if let Some(o) = &original {
        // backed by the raw; the photo itself still mustn't be marked as AI-made or a screenshot
        let declared = evidence::check_markers(&name, &meta)?;
        evidence::Capture {
            source_type: Some(declared.unwrap_or_else(|| "digitalCapture".into())),
            make: o.make.clone(),
            model: o.model.clone(),
            lens: o.lens.clone().or(meta.lens.clone()),
            captured_at: shot.captured_at.clone(),
            basis: evidence::Basis::RawFile,
            source_file: Some(name.clone()),
        }
    } else if let Some(p) = &processed {
        // a processed raw (#24): the camera details come from the raw file; still refused if
        // it's marked as AI-made
        evidence::check_markers(&name, &meta)?;
        p.capture.clone()
    } else {
        evidence::assess(input, &meta)?
    };
    lap("evidence");
    let (w, h) = (img.width() as usize, img.height() as usize);
    let id = reg.new_id();
    // the secret mark's seed (#29): from the recovery words' secret-mark key and the ID when the
    // photographer made the words (#9), else random and kept in the registry
    let mark_key = key.mark_key();
    let seed = match &mark_key {
        Some(k) => crate::recovery::seed_for(k, &format!("{id:016x}")),
        None => rand_core::RngCore::next_u64(&mut rand_core::OsRng),
    };
    wm::embed_with_secret(&mut img, w, h, id, opts.strength, seed);
    lap("watermark");
    let fingerprint = StoredFingerprint::from_fp(&fp::reference(&img));
    lap("fingerprint");
    // encode first: the record commits to the pixels as they come out of the file (JPEG changes
    // them slightly), and the metadata added afterwards doesn't touch them
    let mut buf = std::io::Cursor::new(Vec::new());
    if jpeg {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 92).encode_image(&img).map_err(|e| e.to_string())?;
    } else {
        img.write_to(&mut buf, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    }
    let encoded = buf.into_inner();
    let decoded = image::load_from_memory(&encoded).map_err(|e| e.to_string())?.to_rgb8();
    lap("encode and decode");
    // the photographer's latest signed profile names them, if they made one (#30)
    let profile = reg.latest_profile(&key.public);
    let rec = Record {
        version: 1,
        id: format!("{id:016x}"),
        photographer: profile.as_ref().map_or_else(|| key.name.clone(), |p| p.name.clone()),
        contact: profile.as_ref().map_or_else(|| key.contact.clone(), |p| p.contact.clone()),
        public_key: key.public.clone(),
        framed_at: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        title: opts.title.clone().filter(|t| !t.trim().is_empty()),
        ai_training: opts.terms,
        iptc_data_mining: opts.terms.iptc().into(),
        width: w as u32,
        height: h as u32,
        pixels_sha256: record::pixels_sha256(decoded.as_raw()),
        fingerprint_sha256: fingerprint.hash(),
        trust: Some(if original.is_some() { Trust::VerifiedOriginal } else { Trust::SelfDeclared }),
        original,
        capture: Some(capture.clone()),
        details: Some(details).filter(|d| !d.is_empty()),
    };
    let signed = SignedRecord::sign(rec, &key.signing_key()?);
    // the camera details go into the framed copy too (never GPS), so it still carries its evidence
    let file = record::insert_exif(record::insert_xmp(encoded, &record::xmp_with(&signed, profile.as_ref()))?, &evidence::exif_tiff(&(&capture).into()))?;
    // Content Credentials (#36) go in last: their hash covers every other byte of the file. If
    // they can't be made, the photo is still framed (watermark, fingerprint and record) and the
    // note says so.
    // the source's own Content Credentials (a signing camera, an editor's export) carry on as
    // the parent, so the chain of provenance continues
    let parent = if is_raw(input) { None } else { crate::credentials::mime_from_bytes(&bytes).map(|m| (bytes.as_slice(), m)) };
    let file = match crate::credentials::embed(&file, if jpeg { "image/jpeg" } else { "image/png" }, &signed, &key.signing_key()?, parent) {
        Ok(f) => f,
        Err(e) => {
            let msg = format!("framed without Content Credentials ({e})");
            note = Some(match note {
                Some(n) => format!("{n}; {msg}"),
                None => msg,
            });
            file
        }
    };
    lap("content credentials");
    if let Some(dir) = output.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
    }
    std::fs::write(output, file).map_err(|e| format!("can't write {}: {e}", output.display()))?;
    reg.put(
        id,
        &Entry {
            signed: signed.clone(),
            fingerprint,
            thumbnail: Some(StoredThumb::from_gray(&fp::thumbnail(&decoded))),
            secret: mark_key.is_none().then(|| format!("{seed:016x}")),
            secret_from_words: mark_key.is_some(),
        },
    )?;
    reg.set_mark_key(mark_key);
    Ok(Framed { input: input.to_path_buf(), output: output.to_path_buf(), signed, note })
}

/// A raw file framed directly: the full-size neutral development, and either the original (a
/// verified frame) or, for a processed raw, the camera details for a self-declared frame.
struct FromRaw {
    image: RgbImage,
    original: Option<Original>,
    processed: Option<Processed>,
}

/// A processed raw (#24): a camera's raw file that holds developed pixels instead of the
/// sensor's mosaic, as Apple ProRAW does (the phone merges several shots). It can't be a
/// verified original, but it is the camera's own file: framed self-declared, labelled as a
/// computational capture.
struct Processed {
    capture: evidence::Capture,
    /// Said to the photographer.
    note: String,
}

/// Framing straight from a raw file.
fn framed_from_raw(raw: &Path) -> Result<FromRaw, String> {
    #[cfg(feature = "raw")]
    {
        let insp = crate::raw::inspect(raw, None, true)?;
        if insp.genuine() {
            return Ok(FromRaw { image: insp.image, original: Some(insp.original), processed: None });
        }
        let name = insp.original.file_name.clone();
        let Some(capture) = processed_capture(&insp) else {
            return Err(format!("{name} doesn't pass the camera-raw checks ({}), so it can't make a verified frame", insp.failures()));
        };
        let note = format!("{name} is a processed raw file (its pixels were developed in the camera, as Apple ProRAW does), so this is a self-declared frame, not a verified original");
        Ok(FromRaw { image: insp.image, original: None, processed: Some(Processed { capture, note }) })
    }
    #[cfg(not(feature = "raw"))]
    Err(format!("{}: this build of Rakkan doesn't read raw files", raw.display()))
}

/// The capture of a processed raw (see [`Processed`]): only when it holds developed pixels
/// rather than a mosaic (ProRAW's 16-bit RGB, or the floating-point data of a merged or
/// converted DNG), and the camera's make and model are recorded. A mosaic raw that fails the
/// level or noise checks gets no such pass: that is what a forged raw looks like.
#[cfg(feature = "raw")]
fn processed_capture(insp: &crate::raw::Inspected) -> Option<evidence::Capture> {
    if !insp.checks.iter().any(|c| c.name == "sensor data" && c.passed == Some(false)) {
        return None;
    }
    let o = &insp.original;
    let (make, model) = (o.make.clone().filter(|s| !s.is_empty())?, o.model.clone().filter(|s| !s.is_empty())?);
    Some(evidence::Capture {
        source_type: Some("computationalCapture".into()),
        make: Some(make),
        model: Some(model),
        lens: o.lens.clone(),
        captured_at: o.captured_at.as_deref().and_then(evidence::xmp_time),
        basis: evidence::Basis::CameraDetails,
        source_file: Some(o.file_name.clone()),
    })
}

/// Check that `export` was made from the raw file `raw` (same picture; not larger) and describe
/// the original for a verified frame.
pub fn check_export_against(export: &RgbImage, raw: &Path) -> Result<Original, String> {
    if let Some(really) = disguised_raw(raw) {
        let name = raw.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        return Err(format!("{name} is {}, so it can't make a verified frame", disguised_note(raw, really)));
    }
    #[cfg(feature = "raw")]
    {
        let insp = crate::raw::inspect(raw, Some(1600), false)?;
        let name = &insp.original.file_name;
        if !insp.genuine() {
            return Err(format!("{name} doesn't pass the camera-raw checks ({}), so it can't make a verified frame", insp.failures()));
        }
        let (ow, oh) = (insp.original.width.max(insp.original.height) as f64, insp.original.width.min(insp.original.height) as f64);
        let (ew, eh) = (export.width().max(export.height()) as f64, export.width().min(export.height()) as f64);
        if ew > ow * 1.05 || eh > oh * 1.05 {
            return Err(format!(
                "the export ({} × {}) is larger than {name} ({} × {}): an enlarged export can't be checked against its raw",
                export.width(),
                export.height(),
                insp.original.width,
                insp.original.height
            ));
        }
        let agreement = picture_matches(export, &insp.image).ok_or_else(|| format!("this photo doesn't look like it was made from {name}: the two pictures don't match"))?;
        let mut o = insp.original;
        o.export_agreement = agreement.map(|a| (a * 100.0).round().clamp(0.0, 100.0) as u32);
        Ok(o)
    }
    #[cfg(not(feature = "raw"))]
    {
        let _ = export;
        Err(format!("{}: this build of Rakkan doesn't read raw files", raw.display()))
    }
}

/// Whether `copy` shows the same picture as `of` (fingerprint, confirmed by the pictures where
/// they can be judged): `Some(agreement)` when it does.
pub fn picture_matches(copy: &RgbImage, of: &RgbImage) -> Option<Option<f32>> {
    let rf = fp::reference(of);
    let (m, mirrored) = best_match(copy, &rf);
    if !m.is_same() {
        return None;
    }
    let src = if mirrored { attacks::mirror(copy) } else { copy.clone() };
    let k = fp::CANON as f64 / src.width().max(src.height()).max(1) as f64;
    let cc = (((src.width() as f64 * k).round() as u32).max(1), ((src.height() as f64 * k).round() as u32).max(1));
    let agreement = fp::picture_agreement(&fp::gray(&src, 768), cc, &m, &fp::thumbnail(of), (rf.width, rf.height));
    fp::confirmed(&m, agreement).then_some(agreement)
}

/// The metadata found in a copy.
#[derive(Clone, Debug, PartialEq)]
pub enum Meta {
    Stripped,
    Valid,
    Invalid,
}

/// The verdict on a copy.
#[derive(Clone, Debug)]
pub enum Outcome {
    /// A registered framed photo, found by `how`.
    Framed {
        signed: SignedRecord,
        how: String,
    },
    /// Only the file's metadata names a record, and it isn't in this registry.
    MetadataOnly {
        signed: SignedRecord,
    },
    /// Carries a Frame's watermark but isn't that photo.
    NotGenuine,
    NoFrame,
}

/// Everything `verify` found about one copy.
#[derive(Clone, Debug)]
pub struct Verification {
    pub path: PathBuf,
    pub meta: Meta,
    /// Watermark ID read directly, its sync strength and angle.
    pub watermark: Option<(u64, f32, f64)>,
    pub watermark_in_registry: bool,
    /// Fingerprint: agreeing points, areas, mirrored, picture agreement.
    pub fingerprint: Option<(usize, usize, bool, Option<f32>)>,
    /// Watermark read after straightening with the fingerprint's map.
    pub straightened: Option<u64>,
    pub pixels_identical: bool,
    pub outcome: Outcome,
    pub warnings: Vec<String>,
    /// When the file checked is a raw file: what it is, and how it relates to the frame found.
    pub raw: Option<RawEvidence>,
    /// The photo's secret mark (#29): its score when the registry holds the photo's seed.
    pub secret: Option<f32>,
    /// Layout fingerprint (#29), when it found the photo: bits apart, mirrored, picture agreement.
    pub layout: Option<(u32, bool, f32)>,
    /// Content Credentials (C2PA) in the file, by Rakkan or anyone else (#36).
    pub credentials: Option<crate::credentials::Credentials>,
    /// The record's receipt from the public ledger, when it was synced and the receipt checks
    /// out: (leaf index, tree size, tree head time) (#8).
    pub ledger: Option<(u64, u64, String)>,
    /// The record as it stands now, with amendments and the latest profile (#30).
    pub current: Option<crate::profile::Current>,
}

/// A raw file checked in Verify: the camera original's details, the raw-file checks, and
/// whether it is the very file a frame recorded.
#[derive(Clone, Debug)]
pub struct RawEvidence {
    pub original: Original,
    pub checks: Vec<RawCheck>,
    /// Its hash is the one the frame recorded: it is that frame's camera original.
    pub is_recorded_original: bool,
    /// What it means for a dispute, in a sentence.
    pub finding: Option<String>,
}

impl Verification {
    /// A one-line verdict.
    pub fn headline(&self) -> String {
        match &self.outcome {
            Outcome::Framed { signed, .. } if self.raw.as_ref().is_some_and(|r| r.is_recorded_original) => format!("The camera original of {}'s framed photo", signed.record.photographer),
            Outcome::Framed { signed, .. } if self.raw.is_some() => format!("A raw file of the photo {} framed ({})", signed.record.photographer, signed.record.trust().describe()),
            Outcome::Framed { signed, how } => format!("Framed photo by {} ({}), found by {how}", signed.record.photographer, signed.record.trust().describe()),
            Outcome::MetadataOnly { signed } => format!("Framed photo by {} (metadata only; not in this registry)", signed.record.photographer),
            Outcome::NotGenuine => "NOT GENUINE: carries a Frame's watermark but isn't that photo".into(),
            Outcome::NoFrame if self.raw.is_some() => "Raw file: no framed photo matches it".into(),
            Outcome::NoFrame => "No Frame found".into(),
        }
    }

    /// The full report as text (what `rakkan verify` prints for this copy).
    pub fn text(&self) -> String {
        let mut s = format!("{}\n", self.path.display());
        s += &match self.meta {
            Meta::Valid => "  metadata      signed record present (signature valid)\n".to_string(),
            Meta::Invalid => "  metadata      signed record present (signature INVALID)\n".to_string(),
            Meta::Stripped => "  metadata      none (stripped)\n".to_string(),
        };
        if self.raw.is_some() {
            s += "  kind          raw file (a camera original carries no Frame metadata or watermark)\n";
        } else {
            s += &match (self.watermark, self.watermark_in_registry) {
                (Some((id, z, a)), true) => {
                    format!("  watermark     ID {id:016x} (strength {z:.1}, turned {a:.1}°)\n")
                }
                (Some((id, _, _)), false) => {
                    format!("  watermark     ID {id:016x}, but it is not in this registry\n")
                }
                (None, _) => "  watermark     not readable\n".to_string(),
            };
        }
        let mir = |m: bool| if m { ", mirrored" } else { "" };
        match (&self.outcome, self.fingerprint) {
            (Outcome::NotGenuine, _) => s += "  fingerprint   DOES NOT MATCH the photo registered under this ID: the watermark may have been copied onto another picture\n",
            (Outcome::Framed { signed, .. }, Some((pts, cells, m, ag))) if !self.watermark_in_registry => {
                let pic = ag.map_or(String::new(), |a| format!("; pictures agree {:.0} %", a * 100.0));
                s += &format!("  fingerprint   matches registered photo {} ({pts} points agree over {cells} of 64 areas{}{pic})\n", signed.record.id, mir(m));
                match self.straightened {
                    Some(id) if format!("{id:016x}") == signed.record.id => s += &format!("  watermark     ID {id:016x}, read after straightening the copy\n"),
                    _ => {}
                }
            }
            (Outcome::Framed { .. }, Some((pts, _, m, _))) => s += &format!("  fingerprint   matches the registered photo ({pts} points agree{})\n", mir(m)),
            (Outcome::Framed { signed, .. }, None) if self.layout.is_some() => {
                if let Some((bits, m, ag)) = self.layout {
                    s += &format!(
                        "  fingerprint   feature points don't match (redrawn or heavily changed)\n  layout        matches registered photo {} ({bits} of 63 bits apart{}; pictures agree {:.0} %)\n",
                        signed.record.id,
                        mir(m),
                        ag * 100.0
                    );
                }
            }
            (Outcome::Framed { .. }, None) if self.raw.as_ref().is_some_and(|r| r.is_recorded_original) => {}
            _ => s += "  fingerprint   no registered photo matches\n",
        }
        if let Some(r) = &self.raw {
            s += &format!("  raw file      {}\n", r.original.describe());
            s += &format!("  raw SHA-256   {}\n", r.original.sha256);
            for c in &r.checks {
                let mark = match c.passed {
                    Some(true) => "✔",
                    Some(false) => "✘",
                    None => "–",
                };
                s += &format!("    {mark} {:<15} {}\n", c.name, c.detail);
            }
            if let Some(f) = &r.finding {
                s += &format!("  → {f}\n");
            }
        }
        for w in &self.warnings {
            s += &format!("  WARNING: {w}\n");
        }
        if let Some(c) = &self.credentials {
            s += &format!("  credentials   Content Credentials (C2PA): {}\n", c.describe());
        }
        if let Some((i, n, t)) = &self.ledger {
            s += &format!("  ledger        in the public ledger as item {} of {} (receipt checked; tree head signed {t})\n", i + 1, n);
        }
        if self.pixels_identical {
            s += "  pixels        identical to the framed original\n";
        }
        if let Some(z) = self.secret {
            s += &if z >= SECRET_FOUND { format!("  secret mark   present (score {z:.1}; 6 or more is a find)\n") } else { format!("  secret mark   not found (score {z:.1}; 6 or more is a find)\n") };
        }
        match &self.outcome {
            Outcome::Framed { signed, how } => {
                s += &certificate(signed, how);
                if let Some(c) = &self.current {
                    s += &current_text(&signed.record, c);
                }
            }
            Outcome::MetadataOnly { signed } => s += &certificate(signed, "metadata only (not in this registry)"),
            Outcome::NotGenuine => s += "  → NOT GENUINE: carries a Frame's watermark but isn't that photo\n",
            Outcome::NoFrame => s += "  → no Frame found\n",
        }
        s
    }
}

/// What changed since framing (#30): amended terms and details, the latest profile, a new key.
pub fn current_text(r: &Record, c: &crate::profile::Current) -> String {
    let mut s = String::new();
    if !c.changed(r) {
        return s;
    }
    s += "  ┌─ NOW\n";
    if let Some(p) = &c.profile {
        if p.name != r.photographer {
            s += &format!("  │ photographer  {} (was {})\n", p.name, r.photographer);
        }
        if p.contact != r.contact {
            s += &format!("  │ contact       {}\n", p.contact);
        }
        for (k, v) in p.lines() {
            s += &format!("  │ {:<13} {v}\n", k);
        }
        s += &format!("  │ details       updated {} (profile version {})\n", p.updated_at, p.version);
    }
    if let Some(k) = &c.held_by {
        s += &format!("  │ key           handed over to {}…\n", k.get(..16).unwrap_or(k));
    }
    if c.ai_training != r.ai_training {
        s += &format!("  │ AI training   {} (changed; framed as {})\n", c.ai_training.describe(), r.ai_training.describe());
    }
    if c.title != r.title {
        s += &format!("  │ title         {}\n", c.title.as_deref().unwrap_or("(none)"));
    }
    if Some(&c.details) != r.details.as_ref() && !(c.details.is_empty() && r.details.is_none()) {
        for (k, v) in c.details.lines() {
            s += &format!("  │ {:<13} {v}\n", k);
        }
    }
    if let Some((n, at)) = c.amendments.last() {
        s += &format!("  │ amended       {at} ({n} change{})\n", if *n == 1 { "" } else { "s" });
    }
    s + "  └─\n"
}

/// A signed record as a text certificate.
pub fn certificate(sr: &SignedRecord, how: &str) -> String {
    let r = &sr.record;
    let mut s = format!("  ┌─ FRAMED PHOTO ─ found by {how}\n");
    s += &format!("  │ photographer  {}\n", r.photographer);
    s += &format!("  │ contact       {}\n", r.contact);
    if let Some(t) = &r.title {
        s += &format!("  │ title         {t}\n");
    }
    s += &format!("  │ framed        {}\n", r.framed_at);
    s += &format!("  │ AI training   {}\n", r.ai_training.describe());
    s += &format!("  │ trust         {}\n", r.trust().describe());
    if let Some(c) = &r.capture {
        s += &format!("  │ capture       {}\n", c.describe());
    }
    for (k, v) in r.details.as_ref().map(|d| d.lines()).unwrap_or_default() {
        s += &format!("  │ {:<13} {v}\n", k);
    }
    if let Some(o) = &r.original {
        s += &format!("  │ original      {}\n", o.describe());
        if let Some(a) = o.export_agreement {
            s += &format!("  │               the framed export matched it ({a} % picture agreement)\n");
        }
    }
    s += &format!("  │ record ID     {}\n", r.id);
    s += &match sr.verify() {
        Ok(()) => format!("  │ signature     valid (key {}…)\n", r.public_key.get(..16).unwrap_or(&r.public_key)),
        Err(e) => format!("  │ signature     {e}\n"),
    };
    s + "  └─\n"
}

/// The record's checked receipt from the public ledger, if it was synced (#8).
pub fn ledger_receipt(reg: &Registry, e: &Entry) -> Option<(u64, u64, String)> {
    let item = crate::ledger::Item::Record(e.signed.clone());
    let r = reg.receipt_for(&item)?;
    let key = std::fs::read_to_string(reg.dir.join("public-registry.json")).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())?.get("log_key")?.as_str()?.to_string();
    r.verify(&item, &key).ok()?;
    Some((r.leaf_index, r.tree_head.size, r.tree_head.time))
}

/// Verify one copy against the registry. A raw file is checked as a camera original: is it the
/// file a frame recorded, or a camera original of a photo someone else framed?
pub fn verify(path: &Path, reg: &Registry) -> Result<Verification, String> {
    if is_raw(path) {
        return verify_raw(path, reg);
    }
    // RAKKAN_PROFILE=1: time each stage on stderr
    let prof = std::env::var_os("RAKKAN_PROFILE").is_some();
    let t0 = std::time::Instant::now();
    let lap = |what: &str| {
        if prof {
            eprintln!("  {:>6.2} s  {what}", t0.elapsed().as_secs_f64());
        }
    };
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let img = load(path)?;
    let meta_rec = record::extract_record(&bytes);
    let meta = match &meta_rec {
        Some(s) if s.verify().is_ok() => Meta::Valid,
        Some(_) => Meta::Invalid,
        None => Meta::Stripped,
    };
    lap("read and decoded");
    // the whole picture first; when that doesn't read, the fingerprint lookup comes before the
    // slow search of the picture's windows, which is then only for copies of photos this
    // registry doesn't hold (#40)
    let (iw, ih) = (img.width() as usize, img.height() as usize);
    let mut d = wm::detect_quick(img.as_raw(), iw, ih);
    lap("watermark, whole picture");
    let mut by_fp: Option<Option<Registered>> = None;
    if d.id.is_none() {
        let r = find_registered(&img, reg);
        lap("fingerprint lookup");
        if r.is_none() {
            d = wm::detect_windows(img.as_raw(), iw, ih, d);
            lap("watermark, windows");
        }
        by_fp = Some(r);
    }
    let by_wm = d.id.and_then(|id| reg.get(id));
    let mut v = Verification {
        path: path.to_path_buf(),
        meta,
        watermark: d.id.map(|id| (id, d.sync_z, d.angle)),
        watermark_in_registry: by_wm.is_some(),
        fingerprint: None,
        straightened: None,
        pixels_identical: false,
        outcome: Outcome::NoFrame,
        warnings: Vec::new(),
        raw: None,
        secret: None,
        layout: None,
        credentials: None,
        ledger: None,
        current: None,
    };
    if let Some(really) = disguised_raw(path) {
        v.warnings.push(disguised_note(path, really) + ": it was checked as that picture");
    }
    v.credentials = crate::credentials::mime_from_bytes(&bytes).and_then(|m| crate::credentials::read(&bytes, m));
    if let Some(c) = &v.credentials {
        if c.state == "invalid" {
            v.warnings.push(format!("its Content Credentials don't check out ({}): the file was changed after they were signed, or they were copied from another file", c.problems.join(", ")));
        }
        if let (Some(cr), Some(id)) = (&c.rakkan_record, d.id)
            && *cr != format!("{id:016x}")
        {
            v.warnings.push(format!("its Content Credentials name Rakkan record {cr}, but the watermark reads {id:016x}"));
        }
    }
    // the entry, how it was found, and the feature-point match (with mirrored) when there is one
    type Found = (Entry, String, Option<(fp::Match, bool)>);
    let mut found: Option<Found> = None;
    if let Some(e) = by_wm {
        let (m, mirrored) = best_match(&img, &e.fingerprint.to_fp());
        v.fingerprint = Some((m.inliers, m.cells, mirrored, None));
        if m.is_same() {
            found = Some((e, "watermark, confirmed by fingerprint".into(), Some((m, mirrored))));
        } else {
            v.outcome = Outcome::NotGenuine;
        }
    } else if let Some(r) = by_fp.unwrap_or_else(|| find_registered(&img, reg)) {
        v.fingerprint = Some((r.m.inliers, r.m.cells, r.mirrored, r.agreement));
        let src = if r.mirrored { attacks::mirror(&img) } else { img.clone() };
        let sid = straighten_and_read(&src, &r.m, &r.entry);
        v.straightened = sid;
        let how = match sid {
            Some(id) if format!("{id:016x}") == r.entry.signed.record.id => "fingerprint, confirmed by the watermark after straightening".to_string(),
            Some(id) => {
                v.warnings.push(format!("after straightening the watermark reads ID {id:016x}, which is not this photo's"));
                "fingerprint".to_string()
            }
            None => "fingerprint".to_string(),
        };
        found = Some((r.entry, how, Some((r.m, r.mirrored))));
    } else if let Some(l) = find_by_layout(&img, reg) {
        // redrawn, blurred or shrunk past the feature points: the layout fingerprint (#29)
        v.layout = Some((l.m.distance, l.m.mirrored, l.agreement));
        v.secret = l.secret;
        let how = if l.agreement >= LAYOUT_AGREE { "layout fingerprint, confirmed by picture agreement" } else { "layout fingerprint" };
        if !l.secret.is_some_and(|z| z >= SECRET_FOUND) {
            v.warnings.push("found by likeness alone (no mark survived): compare the copy with the registered photo by eye before relying on it".into());
        }
        found = Some((l.entry, how.to_string(), None));
    }
    lap("matched (fingerprint, straightening, layout)");
    if let Some((e, mut how, fm)) = found {
        if let Some((m, mirrored)) = fm {
            v.secret = reg.seed_of(&e).and_then(|seed| secret_score(&img, &m, mirrored, &e, seed));
        }
        // framed with a key after it was revoked or handed over (#9, #30)
        if let Some(t) = reg.revoked_at(&e.signed.record.public_key) {
            let when = |s: &str| chrono::DateTime::parse_from_rfc3339(s).ok();
            if matches!((when(&e.signed.record.framed_at), when(&t)), (Some(f), Some(t)) if f > t) {
                v.warnings.push(format!("this was framed with a key after it was revoked ({t}): it doesn't count as the photographer's"));
            }
        }
        if v.secret.is_some_and(|z| z >= SECRET_FOUND) {
            how += if how.contains("confirmed by") { " and its secret mark" } else { ", confirmed by its secret mark" };
        }
        v.current = Some(reg.current(&e.signed.record));
        v.ledger = ledger_receipt(reg, &e);
        if e.fingerprint.hash() != e.signed.record.fingerprint_sha256 {
            v.warnings.push("the registry's fingerprint doesn't match the signed record".into());
        }
        if e.signed.verify().is_err() {
            v.warnings.push("the registry record's signature does not match: it was altered".into());
        }
        v.pixels_identical = img.as_raw().len() == (e.signed.record.width as usize) * (e.signed.record.height as usize) * 3 && record::pixels_sha256(img.as_raw()) == e.signed.record.pixels_sha256;
        v.outcome = Outcome::Framed { signed: e.signed, how };
    } else if !matches!(v.outcome, Outcome::NotGenuine)
        && let Some(s) = meta_rec.filter(|s| s.verify().is_ok())
    {
        v.outcome = Outcome::MetadataOnly { signed: s };
    }
    Ok(v)
}

#[cfg(feature = "raw")]
fn verify_raw(path: &Path, reg: &Registry) -> Result<Verification, String> {
    let insp = crate::raw::inspect(path, Some(2000), false)?;
    let mut v = Verification {
        path: path.to_path_buf(),
        meta: Meta::Stripped,
        watermark: None,
        watermark_in_registry: false,
        fingerprint: None,
        straightened: None,
        pixels_identical: false,
        outcome: Outcome::NoFrame,
        warnings: Vec::new(),
        raw: None,
        secret: None,
        layout: None,
        credentials: None,
        ledger: None,
        current: None,
    };
    let genuine = insp.genuine();
    let mut ev = RawEvidence { original: insp.original.clone(), checks: insp.checks.clone(), is_recorded_original: false, finding: None };
    let all = reg.all();
    if let Some(e) = all.iter().find(|e| e.signed.record.original.as_ref().is_some_and(|o| o.sha256 == insp.original.sha256)) {
        ev.is_recorded_original = true;
        ev.finding = Some(format!("this is the camera original that record {} was framed from (the file's hash matches)", e.signed.record.id));
        v.outcome = Outcome::Framed { signed: e.signed.clone(), how: "the raw file's hash: it is this frame's camera original".into() };
    } else if let Some(r) = find_registered(&insp.image, reg) {
        v.fingerprint = Some((r.m.inliers, r.m.cells, r.mirrored, r.agreement));
        let rec = &r.entry.signed.record;
        ev.finding = Some(match (&rec.original, rec.trust()) {
            (Some(o), _) => format!(
                "this raw shows the framed photo, but the frame recorded a different raw file ({}, {}). Both can't be the camera original: compare the camera serial numbers and capture times.",
                o.file_name,
                o.sha256.get(..12).unwrap_or(&o.sha256)
            ),
            (None, t) if t < Trust::VerifiedOriginal && genuine => {
                format!("this raw is a camera original of a photo {} framed as {}: as the original it outranks that frame, which makes it the evidence for a dispute", rec.photographer, t.describe())
            }
            (None, _) if processed_capture(&insp).is_some() => {
                "this raw shows the framed photo, but it is a processed raw file (developed in the camera, as Apple ProRAW is), so it isn't evidence of a camera original".to_string()
            }
            (None, _) => "this raw shows the framed photo, but it failed the camera-raw checks, so it isn't evidence".to_string(),
        });
        v.outcome = Outcome::Framed { signed: r.entry.signed.clone(), how: "the fingerprint of the raw's picture".into() };
    } else {
        ev.finding = Some(if genuine {
            "no framed photo matches this raw file".into()
        } else if processed_capture(&insp).is_some() {
            "no framed photo matches it. It is a processed raw file (developed in the camera, as Apple ProRAW is): it can be framed self-declared, but isn't evidence of a camera original".into()
        } else {
            format!("it failed the camera-raw checks: {}", insp.failures())
        });
    }
    v.raw = Some(ev);
    Ok(v)
}

#[cfg(not(feature = "raw"))]
fn verify_raw(path: &Path, _reg: &Registry) -> Result<Verification, String> {
    Err(format!("{}: this build of Rakkan doesn't read raw files", path.display()))
}

/// The kinds of test copy [`make_test_copies`] makes, in order.
pub const TEST_COPIES: [&str; 12] = [
    "stripped",
    "social media",
    "screenshot",
    "re-shared twice",
    "white border, square",
    "crop 30%",
    "quarter, shrunk",
    "turned 5°",
    "mirrored",
    "phone, slight slant",
    "phone, strong slant",
    "phone, very strong slant",
];

/// Make the standard test copies of a (framed) photo in `out_dir`, as a platform, a screenshot,
/// a crop or a phone camera would. Returns (kind, file) pairs in [`TEST_COPIES`] order.
pub fn make_test_copies(framed: &Path, out_dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let img = load(framed)?;
    std::fs::create_dir_all(out_dir).map_err(|e| format!("can't create {}: {e}", out_dir.display()))?;
    let stem = framed.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "photo".into());
    let long = img.width().max(img.height()) as f64;
    let mut out = Vec::new();
    for kind in TEST_COPIES {
        let c = match kind {
            "stripped" => img.clone(),
            "social media" => attacks::jpeg(&attacks::scale(&img, (1080.0 / long).min(1.0)), 75),
            "screenshot" => attacks::jpeg(&image::imageops::blur(&attacks::scale(&img, 0.45), 0.7), 85),
            "re-shared twice" => {
                let a = attacks::jpeg(&attacks::scale(&img, (1080.0 / long).min(1.0)), 75);
                attacks::jpeg(&attacks::scale(&a, (720.0 / a.width().max(a.height()) as f64).min(1.0)), 70)
            }
            // a square-border app, then the platform: padded to a white square, 1080 px, JPEG 75
            "white border, square" => {
                let sq = attacks::white_square(&img, 0.0);
                attacks::jpeg(&attacks::scale(&sq, (1080.0 / sq.width() as f64).min(1.0)), 75)
            }
            "crop 30%" => attacks::jpeg(&attacks::crop(&img, 0.35, 0.35, 0.3, 0.3), 85),
            "quarter, shrunk" => attacks::jpeg(&attacks::scale(&attacks::crop(&img, 0.21, 0.13, 0.5, 0.5), 0.5), 60),
            "turned 5°" => attacks::jpeg(&attacks::rotate(&img, 5.0), 85),
            "mirrored" => attacks::jpeg(&attacks::mirror(&img), 85),
            "phone, slight slant" => attacks::phone(&img, -4.0, 0.03, 0.7, 1.0, 4.0),
            "phone, strong slant" => attacks::phone(&img, 7.0, 0.06, 0.6, 1.2, 5.0),
            _ => attacks::phone(&img, 12.0, 0.12, 0.5, 1.2, 5.0),
        };
        let ext = if kind == "stripped" { "png" } else { "jpg" };
        let path = out_dir.join(format!("{stem} - {}.{ext}", kind.replace(['%', '°', ','], "")));
        c.save(&path).map_err(|e| format!("can't write {}: {e}", path.display()))?;
        out.push((kind.to_string(), path));
    }
    Ok(out)
}

/// How a copy kind did in a scan: confirmed as its own photo, total, and the picture agreement
/// (lowest, 5th percentile, median) where it was judged.
#[derive(Clone, Debug, Default)]
pub struct KindResult {
    pub name: String,
    pub matched: usize,
    pub confirmed: usize,
    pub total: usize,
    pub agreement: Option<(f32, f32, f32)>,
}

/// Two files the scan found to show the same picture or scene (#23).
#[derive(Clone, Debug, PartialEq)]
pub struct SamePicture {
    pub a: String,
    pub b: String,
    pub agreement: Option<f32>,
    pub kind: SameKind,
    /// How the shots differ ("taken 0.35 s apart", "file numbers 6299 and 6300").
    pub why: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameKind {
    /// One capture saved twice: a copy, a re-edit, another size.
    Duplicate,
    /// Near-identical shots of a burst.
    Burst,
    /// Another shot of the same scene, from the same spot, minutes apart.
    SameScene,
}

impl SameKind {
    pub fn describe(self) -> &'static str {
        match self {
            SameKind::Duplicate => "duplicate or re-edit",
            SameKind::Burst => "burst shots",
            SameKind::SameScene => "another shot of the same scene",
        }
    }
}

impl SamePicture {
    pub fn line(&self) -> String {
        let what = match &self.why {
            Some(w) => format!("{}, {w}", self.kind.describe()),
            None => self.kind.describe().to_string(),
        };
        format!("{} and {}: pictures agree {} ({what})", self.a, self.b, self.agreement.map_or("—".into(), |v| format!("{:.0} %", v * 100.0)))
    }
}

/// How many of each kind: (duplicates, bursts, same scene).
pub fn same_picture_counts(v: &[SamePicture]) -> (usize, usize, usize) {
    let n = |k: SameKind| v.iter().filter(|p| p.kind == k).count();
    (n(SameKind::Duplicate), n(SameKind::Burst), n(SameKind::SameScene))
}

/// The result of a false-match scan.
#[derive(Clone, Debug, Default)]
pub struct ScanReport {
    pub photos: usize,
    pub skipped: Vec<String>,
    pub comparisons: usize,
    /// Wrongly called the same photo by the fingerprint alone, and with the picture check.
    pub false_fingerprint: usize,
    pub false_confirmed: usize,
    /// Comparisons by agreeing points: (from, to inclusive or None for no limit, count, most areas).
    pub histogram: Vec<(usize, Option<usize>, usize, usize)>,
    pub kinds: Vec<KindResult>,
    /// The closest unrelated pairs: (copy, its kind, other photo, points, areas, picture agreement).
    pub closest: Vec<(String, String, String, usize, usize, Option<f32>)>,
    /// Pairs of files that show the same picture or scene (#23), not false matches. Their
    /// matches are left out of the counts above.
    pub same_picture: Vec<SamePicture>,
    /// The pairs behind `false_confirmed`: (photo, photo, confirmed comparisons, best picture
    /// agreement).
    pub wrong_pairs: Vec<(String, String, usize, Option<f32>)>,
    pub seconds: f64,
}

impl ScanReport {
    /// The report as text (what `rakkan fp-scan` prints).
    pub fn text(&self) -> String {
        let mut s = format!("{} photos, {} comparisons of a photo or copy against an unrelated photo, {:.0} s\n", self.photos, self.comparisons, self.seconds);
        for k in &self.skipped {
            s += &format!("  skipped {k}\n");
        }
        s += &format!("wrongly called the same photo: {} by the fingerprint alone, {} with the picture check\n", self.false_fingerprint, self.false_confirmed);
        for (a, b, n, ag) in &self.wrong_pairs {
            s += &format!("  {a} and {b}: {n} confirmed comparisons, pictures agree up to {}\n", ag.map_or("—".into(), |v| format!("{:.0} %", v * 100.0)));
        }
        if !self.same_picture.is_empty() {
            let (dups, bursts, scenes) = same_picture_counts(&self.same_picture);
            s += &format!(
                "the same picture or scene in two files (not counted as wrong matches): {} pairs: {dups} duplicates or re-edits, {bursts} burst shots, {scenes} other shots of the same scene\n",
                self.same_picture.len()
            );
            for p in &self.same_picture {
                s += &format!("  {}\n", p.line());
            }
        }
        for (lo, hi, c, cells) in &self.histogram {
            s += &format!("  {:>3}–{:<3} agreeing points: {:>8} comparisons (most areas covered: {cells})\n", lo, hi.map_or("∞".into(), |h| h.to_string()), c);
        }
        for k in &self.kinds {
            let ag = k.agreement.map_or("not judged".into(), |(lo, p5, med)| format!("lowest {lo:.2}, 5th pct {p5:.2}, median {med:.2}"));
            s += &format!("{:<20} matches its own photo: {}/{}, confirmed {}/{}   picture agreement: {ag}\n", k.name, k.matched, k.total, k.confirmed, k.total);
        }
        s += "closest unrelated pairs:\n";
        for (a, kind, b, pts, areas, ag) in &self.closest {
            let flag = if *pts >= fp::MIN_INLIERS && *areas >= fp::MIN_CELLS { "  ← fingerprint match" } else { "" };
            s += &format!("  {a} ({kind}) vs {b}: {pts} points over {areas} areas, pictures agree {}{flag}\n", ag.map_or("—".into(), |v| format!("{:.0} %", v * 100.0)));
        }
        s
    }
}

/// A scan comparison worth a second look: (photo, copy kind, other photo, points, areas, picture
/// agreement, fingerprint match, confirmed).
type Hit = (usize, usize, usize, usize, usize, Option<f32>, bool, bool);

/// A same-picture pair's kind, picture agreement and how the shots differ.
type Classified = (SameKind, Option<f32>, Option<String>);

/// Picture agreement at which two files count as the same picture in the scan (#23): duplicates,
/// re-edits and bursts measured 0.93–1.00; confirmed matches between different photos must
/// clear `fp::AGREE_MIN` (0.5).
pub const SAME_PICTURE: f32 = 0.85;

/// The copy kinds the scan makes of every photo.
pub const SCAN_COPIES: [&str; 5] = ["original", "social", "crop 60%", "turned 20°", "phone, strong slant"];

fn scan_copy(kind: usize, i: &RgbImage) -> RgbImage {
    match kind {
        0 => i.clone(),
        1 => attacks::jpeg(&attacks::scale(i, (1080.0 / i.width().max(i.height()) as f64).min(0.75)), 75),
        2 => attacks::crop(i, 0.2, 0.2, 0.6, 0.6),
        3 => attacks::rotate(i, 20.0),
        _ => attacks::phone(i, 7.0, 0.06, 0.6, 1.2, 5.0),
    }
}

const BINS: [(usize, usize); 5] = [(0, 5), (5, 8), (8, 12), (12, 20), (20, usize::MAX)];

/// The photos Rakkan can read in `dir` (not its subfolders), sorted.
pub fn photos_in(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| is_readable(p)).collect();
    files.sort();
    Ok(files)
}

/// One photo of a batch: the photo, the raw it was exported from (if any), and where its framed
/// copy goes.
pub struct BatchItem {
    pub input: PathBuf,
    pub original: Option<PathBuf>,
    pub output: PathBuf,
}

/// Frame a batch on several threads at once (#22): `threads` workers (the app uses
/// `scan_threads()`, at most half the computer's cores: full-size raws need memory). Results come back in the batch's order.
/// `progress(done, total, name)` is called as photos finish; setting `cancel` stops before the
/// next photo. Photos of one batch are independent apart from the registry, which is shared.
pub fn frame_batch(
    items: &[BatchItem],
    key: &KeyFile,
    reg: &Registry,
    opts: &FrameOptions,
    threads: usize,
    progress: &(dyn Fn(usize, usize, &str) + Sync),
    cancel: &AtomicBool,
) -> Vec<Result<Framed, String>> {
    let n = items.len();
    let threads = threads.clamp(1, 16).min(n.max(1));
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<Option<Result<Framed, String>>>> = std::sync::Mutex::new((0..n).map(|_| None).collect());
    std::thread::scope(|sc| {
        for _ in 0..threads {
            sc.spawn(|| {
                let _busy = worker();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(it) = items.get(i) else { break };
                    let r = if cancel.load(Ordering::Relaxed) {
                        Err("not framed: cancelled".to_string())
                    } else {
                        let o = FrameOptions { original: it.original.clone(), ..opts.clone() };
                        // a panic in one photo becomes that photo's error, not a lost batch
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| frame(&it.input, &it.output, key, reg, &o)))
                            .unwrap_or_else(|_| Err("Rakkan hit an internal error on this photo; it was skipped".into()))
                    };
                    let name = it.input.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                    if let Some(slot) = results.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(i) {
                        *slot = Some(r);
                    }
                    progress(done.fetch_add(1, Ordering::Relaxed) + 1, n, &name);
                }
            });
        }
    });
    results.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner).into_iter().map(|r| r.unwrap_or_else(|| Err("not framed".into()))).collect()
}

/// Framed-copy paths for a batch, unique among themselves and against files already there:
/// `name-framed.jpg`, then `name-framed (2).jpg`, …
pub fn batch_outputs(inputs: &[PathBuf], dir: &Path, png: bool) -> Vec<PathBuf> {
    let ext = if png { "png" } else { "jpg" };
    let mut taken: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    inputs
        .iter()
        .map(|input| {
            let stem = input.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "photo".into());
            let mut p = dir.join(format!("{stem}-framed.{ext}"));
            let mut k = 2;
            while p.exists() || taken.contains(&p) {
                p = dir.join(format!("{stem}-framed ({k}).{ext}"));
                k += 1;
            }
            taken.insert(p.clone());
            p
        })
        .collect()
}

/// A batch's own folder inside `base` (#22): "2026-11-02 Street", or just the date; " (2)" and
/// on when that exists already.
pub fn batch_folder(base: &Path, name: &str) -> PathBuf {
    let clean: String = name.chars().filter(|c| !"/\\:*?\"<>|".contains(*c) && !c.is_control()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
    let date = chrono::Local::now().format("%Y-%m-%d").to_string();
    let stem = if clean.is_empty() { date } else { format!("{date} {clean}") };
    let mut p = base.join(&stem);
    let mut k = 2;
    while p.exists() {
        p = base.join(format!("{stem} ({k})"));
        k += 1;
    }
    p
}

/// How many threads the scan uses: half the computer's cores, at most 4, so the computer stays
/// usable while it runs (each thread holds a full-size photo and its altered copies in memory
/// while fingerprinting). `RAKKAN_SCAN_THREADS` overrides it.
pub fn scan_threads() -> usize {
    let cores = std::thread::available_parallelism().map_or(2, |t| t.get());
    match std::env::var("RAKKAN_SCAN_THREADS").ok().and_then(|v| v.parse::<usize>().ok()) {
        Some(n) => n.clamp(1, 16),
        None => (cores / 2).clamp(1, 4),
    }
}

/// False-match scan (#6): each photo in `dir` and 4 altered copies of it against every other
/// photo's registered fingerprint. `progress(fraction, message)` is called as it goes; setting
/// `cancel` stops it.
pub fn scan(dir: &Path, progress: &(dyn Fn(f32, &str) + Sync), cancel: &AtomicBool) -> Result<ScanReport, String> {
    let files = photos_in(dir)?;
    if files.len() < 2 {
        return Err(format!("{} holds fewer than 2 photos Rakkan can read (JPEG, PNG, TIFF, WebP, raw)", dir.display()));
    }
    let n = files.len();
    let threads = scan_threads();
    let t0 = std::time::Instant::now();
    struct Per {
        k: usize,
        reference: fp::Fingerprint,
        copies: Vec<fp::Fingerprint>,
        thumb: fp::Gray8,
        small: Vec<fp::Gray8>,
        shot: Shot,
    }
    let done = AtomicUsize::new(0);
    let chunks: Vec<Vec<usize>> = (0..threads).map(|t| (t..n).step_by(threads).collect()).collect();
    let results: Vec<Vec<Result<Per, String>>> = std::thread::scope(|sc| {
        let hs: Vec<_> = chunks
            .iter()
            .map(|c| {
                let (files, done) = (&files, &done);
                sc.spawn(move || {
                    let _busy = worker();
                    let mut v = Vec::new();
                    for &k in c {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        v.push(load(&files[k]).map(|img| {
                            // one altered copy at a time, so only one full-size copy is in memory
                            let (mut copies, mut small) = (Vec::new(), Vec::new());
                            for ci in 0..SCAN_COPIES.len() {
                                let c = scan_copy(ci, &img);
                                copies.push(fp::fingerprint(&c));
                                small.push(fp::gray(&c, 768));
                            }
                            let meta = std::fs::read(&files[k]).map(|b| evidence::read(&b)).unwrap_or_default();
                            let shot = Shot { captured_at: meta.captured_at, file_name: files[k].file_name().map(|n| n.to_string_lossy().to_string()), raw_sha256: None };
                            Per { k, reference: fp::reference(&img), copies, thumb: fp::thumbnail(&img), small, shot }
                        }));
                        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                        progress(0.4 * d as f32 / n as f32, &format!("Fingerprinting photo {d} of {n}"));
                    }
                    v
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_default()).collect()
    });
    if cancel.load(Ordering::Relaxed) {
        return Err("scan cancelled".into());
    }
    let mut per = Vec::new();
    let mut skipped = Vec::new();
    for r in results.into_iter().flatten() {
        match r {
            Ok(p) => per.push(p),
            Err(e) => skipped.push(e),
        }
    }
    per.sort_by_key(|p| p.k);
    let name = |k: usize| files[k].file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let agree = |f: &fp::Fingerprint, m: &fp::Match, copy: &fp::Gray8, r: &Per| fp::picture_agreement(copy, (f.width, f.height), m, &r.thumb, (r.reference.width, r.reference.height));
    let done = AtomicUsize::new(0);
    let total = per.len();
    let chunks: Vec<Vec<usize>> = (0..threads).map(|t| (t..total).step_by(threads).collect()).collect();
    #[derive(Default)]
    struct Row {
        comps: usize,
        bins: [(usize, usize); 5],
        own: Vec<(usize, bool, Option<f32>, bool)>,
        close: Vec<Hit>,
    }
    let rows: Vec<Row> = std::thread::scope(|sc| {
        let hs: Vec<_> = chunks
            .iter()
            .map(|c| {
                let (per, done) = (&per, &done);
                sc.spawn(move || {
                    let _busy = worker();
                    let mut row = Row::default();
                    for &q in c {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        for (ci, f) in per[q].copies.iter().enumerate() {
                            let m = fp::compare(f, &per[q].reference);
                            let a = if m.is_same() { agree(f, &m, &per[q].small[ci], &per[q]) } else { None };
                            row.own.push((ci, m.is_same(), a, fp::confirmed(&m, a)));
                            for (r, rp) in per.iter().enumerate() {
                                if r == q {
                                    continue;
                                }
                                let m = fp::compare(f, &rp.reference);
                                row.comps += 1;
                                if let Some(b) = BINS.iter().position(|(lo, hi)| m.inliers >= *lo && m.inliers < *hi) {
                                    row.bins[b].0 += 1;
                                    row.bins[b].1 = row.bins[b].1.max(m.cells);
                                }
                                if m.inliers >= 10 {
                                    let a = agree(f, &m, &per[q].small[ci], rp);
                                    row.close.push((q, ci, r, m.inliers, m.cells, a, m.is_same(), fp::confirmed(&m, a)));
                                }
                            }
                        }
                        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                        progress(0.4 + 0.6 * d as f32 / total as f32, &format!("Comparing photo {d} of {total} with the others"));
                    }
                    row
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_default()).collect()
    });
    if cancel.load(Ordering::Relaxed) {
        return Err("scan cancelled".into());
    }
    let mut report = ScanReport { photos: per.len(), skipped, seconds: t0.elapsed().as_secs_f64(), ..Default::default() };
    let mut bins = [(0usize, 0usize); 5];
    let close: Vec<_> = rows.iter().flat_map(|r| r.close.iter().copied()).collect();
    // the same picture in two files (#23): the photo itself, unaltered, confirmed against the
    // other with near-complete picture agreement
    let mut same: std::collections::BTreeMap<(usize, usize), Option<f32>> = std::collections::BTreeMap::new();
    for c in close.iter().filter(|c| c.1 == 0 && c.7 && c.5.is_some_and(|a| a >= SAME_PICTURE)) {
        let e = same.entry((c.0.min(c.2), c.0.max(c.2))).or_insert(c.5);
        if c.5 > *e {
            *e = c.5;
        }
    }
    let pair_of = |c: &Hit| (c.0.min(c.2), c.0.max(c.2));
    let mut kinds: std::collections::BTreeMap<(usize, usize), Classified> = same
        .iter()
        .map(|(&(a, b), &ag)| {
            let why = different_shots(&per[a].shot, &per[b].shot);
            ((a, b), (if why.is_some() { SameKind::Burst } else { SameKind::Duplicate }, ag, why))
        })
        .collect();
    // confirmed pairs below that agreement: a heavier re-edit of the same capture (same instant),
    // or another shot of the same scene taken minutes apart
    let mut confirmed: std::collections::BTreeMap<(usize, usize), (usize, Option<f32>)> = std::collections::BTreeMap::new();
    for c in close.iter().filter(|c| c.7 && !same.contains_key(&pair_of(c))) {
        let e = confirmed.entry(pair_of(c)).or_insert((0, None));
        e.0 += 1;
        if c.5 > e.1 {
            e.1 = c.5;
        }
    }
    for (&(a, b), &(n, ag)) in &confirmed {
        let (sa, sb) = (&per[a].shot, &per[b].shot);
        let why = different_shots(sa, sb);
        let same_instant = why.is_none() && sa.captured_at.is_some() && sa.captured_at == sb.captured_at;
        if same_instant {
            kinds.insert((a, b), (SameKind::Duplicate, ag, None));
        } else if why.is_some() && taken_close_together(sa, sb) {
            kinds.insert((a, b), (SameKind::SameScene, ag, why));
        } else {
            report.wrong_pairs.push((name(per[a].k), name(per[b].k), n, ag));
        }
    }
    let excluded: std::collections::BTreeSet<(usize, usize)> = kinds.keys().copied().collect();
    for c in close.iter().filter(|c| !excluded.contains(&pair_of(c))) {
        report.false_fingerprint += c.6 as usize;
        report.false_confirmed += c.7 as usize;
    }
    report.same_picture = kinds.into_iter().map(|((a, b), (kind, agreement, why))| SamePicture { a: name(per[a].k), b: name(per[b].k), agreement, kind, why }).collect();
    for r in &rows {
        report.comparisons += r.comps;
        for (b, x) in bins.iter_mut().zip(r.bins) {
            b.0 += x.0;
            b.1 = b.1.max(x.1);
        }
    }
    report.histogram = BINS.iter().zip(bins).map(|((lo, hi), (c, cells))| (*lo, (*hi != usize::MAX).then(|| hi - 1), c, cells)).collect();
    for (ci, kname) in SCAN_COPIES.iter().enumerate() {
        let own: Vec<_> = rows.iter().flat_map(|r| r.own.iter()).filter(|o| o.0 == ci).collect();
        let mut ag: Vec<f32> = own.iter().filter_map(|o| o.2).collect();
        ag.sort_by(|a, b| a.total_cmp(b));
        let pct = |p: f64| ag.get(((ag.len() as f64 - 1.0) * p) as usize).copied().unwrap_or(f32::NAN);
        report.kinds.push(KindResult {
            name: kname.to_string(),
            matched: own.iter().filter(|o| o.1).count(),
            confirmed: own.iter().filter(|o| o.3).count(),
            total: own.len(),
            agreement: (!ag.is_empty()).then(|| (pct(0.0), pct(0.05), pct(0.5))),
        });
    }
    let mut close: Vec<_> = close.into_iter().filter(|c| !excluded.contains(&pair_of(c))).collect();
    close.sort_by_key(|c| std::cmp::Reverse((c.4 >= fp::MIN_CELLS, c.3)));
    report.closest = close.iter().take(12).map(|c| (name(per[c.0].k), SCAN_COPIES[c.1].to_string(), name(per[c.2].k), c.3, c.4, c.5)).collect();
    Ok(report)
}
