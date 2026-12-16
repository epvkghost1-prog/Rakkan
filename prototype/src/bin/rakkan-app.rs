//! Rakkan desktop app (v0.2): frame photos, verify copies, make test copies, run the
//! false-match scan and look after the signing key, without the command line.
//!
//! `rakkan-app [--tab frame|verify|test|scan|library|key] [FILES or a FOLDER...]`
//!
//! Testing hooks: `RAKKAN_DATA=DIR` uses another data folder; `RAKKAN_AUTORUN=1` starts the
//! tab's action on the given files; `RAKKAN_SCREENSHOT=out.png` saves a screenshot once the
//! window has settled (and any autorun job finished), then quits.
#![cfg_attr(windows, windows_subsystem = "windows")]

use eframe::egui::{self, Color32, ColorImage, RichText, TextureHandle, TextureOptions};
use image::RgbImage;
use rakkan::ops::{self, FrameOptions, Framed, Meta, Outcome, ScanReport, Verification};
use rakkan::profile::{Amendment, Current, Details, Field, Profile, details_warnings, profile_warnings};
use rakkan::record::{AiTraining, Entry, KeyFile, Registry};
use rakkan::recovery::{self, Recovery};
use rakkan::wm;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const KEY_FILE: &str = "rakkan-key.json";
const REGISTRY_DIR: &str = "rakkan-registry";
const FRAMED_INDEX: &str = "framed-files.json";
const THUMB: u32 = 200;
/// The release version (dist/VERSION), printed at the top of saved reports.
const VERSION: &str = include_str!("../../../dist/VERSION");

const GREEN: Color32 = Color32::from_rgb(70, 170, 95);
const AMBER: Color32 = Color32::from_rgb(220, 160, 40);
const RED: Color32 = Color32::from_rgb(220, 75, 70);

fn main() -> eframe::Result {
    // Rakkan uses 64-bit watermark IDs
    wm::set_id_bits(64);
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut tab = None;
    if let Some(i) = args.iter().position(|a| a == "--tab") {
        if i + 1 < args.len() {
            tab = Tab::parse(&args.remove(i + 1));
        }
        args.remove(i);
    }
    // packaging: write the icon as PNGs (for the macOS .icns)
    if args.first().map(String::as_str) == Some("--write-icons") {
        let dir = PathBuf::from(args.get(1).map_or("icons", String::as_str));
        let _ = std::fs::create_dir_all(&dir);
        for n in [16, 32, 64, 128, 256, 512, 1024] {
            if let Some(img) = image::RgbaImage::from_raw(n, n, icon_rgba(n)) {
                let _ = img.save(dir.join(format!("icon_{n}.png")));
            }
        }
        return Ok(());
    }
    let files: Vec<PathBuf> = args.into_iter().map(PathBuf::from).collect();
    // RAKKAN_SIZE=WxH: start at this size (testing narrow windows)
    let size = std::env::var("RAKKAN_SIZE").ok().and_then(|s| s.split_once('x').and_then(|(a, b)| Some([a.parse().ok()?, b.parse().ok()?]))).unwrap_or([1120.0, 780.0]);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("Rakkan").with_inner_size(size).with_min_inner_size([760.0, 520.0]).with_icon(icon()).with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native("Rakkan", options, Box::new(move |cc| Ok(Box::new(App::new(cc, tab, files)))))
}

/// The window icon.
fn icon() -> egui::IconData {
    let n = 128;
    egui::IconData { rgba: icon_rgba(n), width: n, height: n }
}

/// The app icon at `n`×`n` RGBA: a small landscape inside framing corners on a rounded square,
/// drawn here (original work). Supersampled 4× for smooth edges.
fn icon_rgba(n: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (n * n * 4) as usize];
    let s = 128.0 / n as f32;
    for y in 0..n {
        for x in 0..n {
            let mut acc = [0f32; 4];
            for sy in 0..4 {
                for sx in 0..4 {
                    let (fx, fy) = ((x as f32 + (sx as f32 + 0.5) / 4.0) * s, (y as f32 + (sy as f32 + 0.5) / 4.0) * s);
                    let c = icon_sample(fx, fy);
                    for k in 0..4 {
                        acc[k] += c[k] as f32 * if k < 3 { c[3] as f32 / 255.0 } else { 1.0 };
                    }
                }
            }
            let a = acc[3] / 16.0;
            let px = [acc[0] / 16.0 * 255.0 / a.max(1e-3), acc[1] / 16.0 * 255.0 / a.max(1e-3), acc[2] / 16.0 * 255.0 / a.max(1e-3), a];
            let i = ((y * n + x) * 4) as usize;
            if let Some(out) = rgba.get_mut(i..i + 4) {
                for (o, v) in out.iter_mut().zip(px) {
                    *o = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    rgba
}

/// One point of the icon in its 128-unit design space.
fn icon_sample(fx: f32, fy: f32) -> [u8; 4] {
    let (r, m) = (24.0, 6.0);
    let (cx, cy) = (fx.clamp(m + r, 128.0 - m - r), fy.clamp(m + r, 128.0 - m - r));
    if ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() > r {
        return [0, 0, 0, 0];
    }
    let corner = |ax: f32, ay: f32, dx: f32, dy: f32| {
        let (u, v) = ((fx - ax) * dx, (fy - ay) * dy);
        (0.0..=24.0).contains(&u) && (0.0..6.0).contains(&v) || (0.0..6.0).contains(&u) && (0.0..=24.0).contains(&v)
    };
    if corner(20.0, 24.0, 1.0, 1.0) || corner(108.0, 24.0, -1.0, 1.0) || corner(20.0, 104.0, 1.0, -1.0) || corner(108.0, 104.0, -1.0, -1.0) {
        return [246, 246, 246, 255];
    }
    if (32.0..96.0).contains(&fx) && (36.0..92.0).contains(&fy) {
        let hill = 78.0 - 12.0 * ((fx - 32.0) / 64.0 * std::f32::consts::PI * 1.4).sin();
        return if fy > hill {
            [74, 146, 96, 255]
        } else if (fx - 78.0).powi(2) + (fy - 52.0).powi(2) < 56.0 {
            [244, 202, 92, 255]
        } else {
            [124, 172, 222, 255]
        };
    }
    [34, 40, 50, 255]
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    Frame,
    Verify,
    Test,
    Scan,
    Library,
    Key,
}

impl Tab {
    const ALL: [(Tab, &'static str); 6] =
        [(Tab::Frame, "Frame photos"), (Tab::Verify, "Verify copies"), (Tab::Test, "Test copies"), (Tab::Scan, "False-match scan"), (Tab::Library, "Library"), (Tab::Key, "Key & data")];

    fn parse(s: &str) -> Option<Tab> {
        Some(match s {
            "frame" => Tab::Frame,
            "verify" => Tab::Verify,
            "test" => Tab::Test,
            "scan" => Tab::Scan,
            "library" => Tab::Library,
            "key" => Tab::Key,
            _ => return None,
        })
    }
}

/// Settings kept between runs, in the default data folder (so a moved data folder is found).
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Settings {
    data_dir: Option<PathBuf>,
    out_dir: Option<PathBuf>,
    terms: Option<AiTraining>,
    png: bool,
    /// Where the automatic encrypted backups go (#9); `recovery::default_backup_dir` otherwise.
    #[serde(default)]
    backup_dir: Option<PathBuf>,
    /// Automatic backups are on unless turned off.
    #[serde(default)]
    backups_off: bool,
    /// Put each batch in its own dated folder inside the output folder (#22).
    #[serde(default)]
    batch_folders: bool,
    /// The public registry to sync to (#8), when the photographer set one.
    #[serde(default)]
    registry_url: Option<String>,
}

impl Settings {
    fn path() -> PathBuf {
        ops::default_data_dir().join("settings.json")
    }

    fn load() -> Settings {
        std::fs::read_to_string(Self::path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    fn save(&self) {
        if let Some(d) = Self::path().parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(t) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::path(), t);
        }
    }
}

/// Progress of the running job, shared with its thread.
#[derive(Default)]
struct Progress {
    fraction: f32,
    message: String,
}

struct Job {
    label: String,
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<JobResult>,
}

enum JobResult {
    Framed(Vec<Result<Framed, (PathBuf, String)>>),
    Verified(Vec<Checked>),
    TestCopies {
        framed: PathBuf,
        folder: PathBuf,
        rows: Result<Vec<(String, Checked)>, String>,
    },
    Scan(Result<ScanReport, String>),
    /// An evidence pack written (#42): where, and notes for the photographer.
    Pack(Result<(PathBuf, Vec<String>), String>),
}

/// One verified file: the report (or why it couldn't be read) and a small preview.
struct Checked {
    path: PathBuf,
    report: Result<Verification, String>,
    preview: Option<ColorImage>,
    texture: Option<TextureHandle>,
}

fn preview(img: &RgbImage) -> ColorImage {
    let k = THUMB as f32 / img.width().max(img.height()).max(1) as f32;
    let (w, h) = (((img.width() as f32 * k).round() as u32).max(1), ((img.height() as f32 * k).round() as u32).max(1));
    let t = image::imageops::thumbnail(img, w, h);
    ColorImage::from_rgb([w as usize, h as usize], t.as_raw())
}

fn check(path: &Path, reg: &Registry) -> Checked {
    let report = ops::verify(path, reg);
    let preview = report.as_ref().ok().and_then(|_| ops::load(path).ok()).map(|i| preview(&i));
    Checked { path: path.to_path_buf(), report, preview, texture: None }
}

/// Verify several files at once (a few at a time: each holds a full photo in memory).
fn check_all(files: &[PathBuf], reg: &Registry, progress: &(dyn Fn(f32, &str) + Sync), cancel: &AtomicBool) -> Vec<Checked> {
    let n = files.len();
    let threads = std::thread::available_parallelism().map_or(2, |t| t.get()).clamp(1, 4).min(n.max(1));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::atomic::AtomicUsize::new(0);
    let out: Mutex<Vec<(usize, Checked)>> = Mutex::new(Vec::new());
    std::thread::scope(|sc| {
        for _ in 0..threads {
            sc.spawn(|| {
                let _busy = rakkan::ops::worker();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(f) = files.get(i) else { break };
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let c = check(f, reg);
                    out.lock().unwrap_or_else(PoisonError::into_inner).push((i, c));
                    let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                    progress(d as f32 / n as f32, &format!("Checked {d} of {n}"));
                }
            });
        }
    });
    let mut v = out.into_inner().unwrap_or_else(PoisonError::into_inner);
    v.sort_by_key(|(i, _)| *i);
    v.into_iter().map(|(_, c)| c).collect()
}

/// The first lines of a saved report: which build made it, what it is, and when.
fn report_header(what: &str) -> String {
    format!("Rakkan {} - {what}\nSaved {}\n\n", VERSION.trim(), chrono::Local::now().format("%Y-%m-%d %H:%M %:z"))
}

/// A checked file's report, or why it couldn't be checked.
fn checked_text(c: &Checked) -> String {
    match &c.report {
        Ok(v) => v.text(),
        Err(e) => {
            let prefix = format!("{}: ", c.path.display());
            format!("{}\n  could not be checked: {}\n", c.path.display(), e.strip_prefix(&prefix).unwrap_or(e))
        }
    }
}

fn verify_report(items: &[Checked]) -> String {
    let found = items.iter().filter(|c| matches!(c.report, Ok(Verification { outcome: Outcome::Framed { .. }, .. }))).count();
    let mut s = report_header("Verify copies") + &format!("{found} of {} files traced to a framed photo\n\n", items.len());
    for c in items {
        s += &checked_text(c);
        s += "\n";
    }
    s
}

fn test_report(framed: &Path, rows: &[(String, Checked)]) -> String {
    let found = rows.iter().filter(|(_, c)| matches!(c.report, Ok(Verification { outcome: Outcome::Framed { .. }, .. }))).count();
    let mut s = report_header("Test copies") + &format!("Framed photo: {}\n{found} of {} copies traced back to it\n\n", framed.display(), rows.len());
    for (kind, c) in rows {
        let verdict = match &c.report {
            Ok(v) => v.headline(),
            Err(e) => format!("could not be checked: {e}"),
        };
        s += &format!("  {kind:<26} {verdict}\n");
    }
    for (kind, c) in rows {
        s += &format!("\n== {kind} ==\n{}", checked_text(c));
    }
    s
}

fn scan_report(dir: Option<&Path>, r: &ScanReport) -> String {
    report_header("False-match scan") + &dir.map_or(String::new(), |d| format!("Folder: {}\n", d.display())) + &r.text()
}

/// Ask where to save a report (a .txt file) and write it. `None` if the person cancelled.
fn save_report(name: &str, text: &str) -> Option<Result<PathBuf, String>> {
    let dest = rfd::FileDialog::new().set_file_name(name).add_filter("Text", &["txt"]).save_file()?;
    Some(std::fs::write(&dest, text).map(|_| dest.clone()).map_err(|e| format!("Couldn't save {}: {e}", dest.display())))
}

fn report_name(what: &str) -> String {
    format!("rakkan-{what}-{}.txt", chrono::Local::now().format("%Y-%m-%d-%H%M"))
}

/// "now", "2026-10-28 14:00" or "2026-10-28" as RFC 3339 in local time.
fn parse_when(s: &str) -> Result<String, String> {
    let t = s.trim();
    let local = |d: chrono::NaiveDateTime| {
        d.and_local_timezone(chrono::Local).earliest().map(|x| x.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)).ok_or_else(|| format!("{t} doesn't exist in your time zone"))
    };
    if t.is_empty() || t.eq_ignore_ascii_case("now") {
        return Ok(chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false));
    }
    if let Ok(d) = chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M") {
        return local(d);
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d") {
        return local(d.and_time(chrono::NaiveTime::MIN));
    }
    Err(format!("“{t}”: write it as 2026-10-28 14:00, 2026-10-28 or now"))
}

/// A text box for an optional value: empty means None.
fn opt_text(v: &mut Option<String>) -> &mut String {
    v.get_or_insert_with(String::new)
}

/// Rows of "label | value" boxes with Remove, and Add a field (#28).
fn fields_editor(ui: &mut egui::Ui, id: &str, fields: &mut Vec<Field>, label_hint: &str, value_hint: &str) {
    let mut remove = None;
    for (i, f) in fields.iter_mut().enumerate() {
        ui.push_id((id, i), |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut f.label).hint_text(label_hint).desired_width(120.0));
                ui.add(egui::TextEdit::singleline(&mut f.value).hint_text(value_hint).desired_width(250.0));
                if ui.small_button("Remove").clicked() {
                    remove = Some(i);
                }
            });
        });
    }
    if let Some(i) = remove {
        fields.remove(i);
    }
    if fields.len() < rakkan::profile::MAX_FIELDS && ui.small_button("Add a field").on_hover_text("Anything you like, as a label and a value: series, film, edition, agency…").clicked() {
        fields.push(Field::default());
    }
}

/// Amber notes for typed text that looks private (#28).
fn privacy_notes(ui: &mut egui::Ui, warnings: Vec<String>, why: &str) {
    if warnings.is_empty() {
        return;
    }
    ui.label(RichText::new(format!("Careful: {}. {why}", warnings.join("; "))).color(AMBER));
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string())
}

/// Open a folder, or show a file in its folder, in the system's file manager.
fn reveal(p: &Path) {
    let _ = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        if p.is_file() {
            c.arg("-R");
        }
        c.arg(p).spawn()
    } else if cfg!(target_os = "windows") {
        let mut c = std::process::Command::new("explorer");
        if p.is_file() {
            c.arg(format!("/select,{}", p.display()));
        } else {
            c.arg(p);
        }
        c.spawn()
    } else {
        let dir = if p.is_file() { p.parent().unwrap_or(p) } else { p };
        std::process::Command::new("xdg-open").arg(dir).spawn()
    };
}

fn photo_filter(d: rfd::FileDialog) -> rfd::FileDialog {
    let mut exts: Vec<&str> = ops::READABLE.to_vec();
    exts.extend(ops::RAW);
    exts.extend(["heic", "heif"]);
    d.add_filter("Photos", &exts).add_filter("All files", &["*"])
}

struct LibraryItem {
    entry: Entry,
    file: Option<PathBuf>,
    texture: Option<TextureHandle>,
    /// The record as it stands now: amendments applied (#30).
    current: Current,
}

/// Files added in the background (#21), for the tab they were dropped on.
enum Added {
    Frame(Vec<(PathBuf, Option<PathBuf>)>),
    Verify(Vec<PathBuf>),
    Test(Option<PathBuf>),
}

/// Making recovery words (#9): shown once, then three of them checked, and only then applied.
struct WordsSetup {
    words: Recovery,
    text: String,
    confirming: bool,
    ask: [usize; 3],
    answers: [String; 3],
}

/// The "Change…" form on a Library card (#30).
struct Change {
    id: String,
    terms: AiTraining,
    caption: String,
}

struct App {
    tab: Tab,
    settings: Settings,
    data_dir: PathBuf,
    key: Result<KeyFile, String>,
    job: Option<Job>,
    message: Option<(String, bool)>,
    // frame
    /// Photos to frame, each with the raw file it was exported from (a verified frame), if any.
    queue: Vec<(PathBuf, Option<PathBuf>)>,
    title: String,
    /// Caption, place, licence and open fields for the batch (#28).
    details: Details,
    /// The batch's name, for its folder when each batch gets one (#22).
    batch_name: String,
    /// Where the last batch went.
    last_batch_dir: Option<PathBuf>,
    /// Files being added in the background (#21): the result arrives here.
    adding: Option<Receiver<Added>>,
    framed: Vec<Result<Framed, (PathBuf, String)>>,
    // verify
    to_verify: Vec<PathBuf>,
    verified: Vec<Checked>,
    // test copies
    test_input: Option<PathBuf>,
    test_rows: Option<(PathBuf, PathBuf, Result<Vec<(String, Checked)>, String>)>,
    // scan
    scan_dir: Option<PathBuf>,
    scan: Option<Result<ScanReport, String>>,
    // library
    library: Option<Vec<LibraryItem>>,
    /// Registry entries that couldn't be read when the library was loaded (damaged files).
    library_damaged: usize,
    change: Option<Change>,
    // key
    key_name: String,
    key_contact: String,
    /// The "Your details" form (#28, #30), loaded from the latest signed profile.
    profile: Option<(Profile, String)>,
    confirm_new_key: bool,
    // recovery (#9)
    /// A pop-up for the recovery-word notifications only (owner, 2 Nov 2026): (title, text, is an
    /// error). Everything else stays in the status line.
    popup: Option<(String, String, bool)>,
    /// The account name for the key in the password store (#33).
    store_account: String,
    words_setup: Option<WordsSetup>,
    restore_words: String,
    restore_file: Option<PathBuf>,
    revoke_words: String,
    revoke_from: String,
    /// The public registry address being edited, and a sync running in the background (#8).
    registry_url: String,
    /// The registry kept open for the current data folder (see `registry`).
    open_registry: std::cell::RefCell<Option<(PathBuf, Arc<Registry>)>>,
    syncing: Option<std::sync::Arc<std::sync::Mutex<Option<Result<String, String>>>>>,
    /// How many signed items have a ledger receipt, and how many there are: worked out when the
    /// Key & data tab first needs it and again when the registry changes, not on every redraw.
    sync_status: Option<(usize, usize)>,
    last_backup: Option<String>,
    // testing hooks
    autorun: bool,
    screenshot: Option<PathBuf>,
    started: Instant,
    shot_requested: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext, tab: Option<Tab>, files: Vec<PathBuf>) -> App {
        let mut style = (*cc.egui_ctx.style()).clone();
        style.spacing.item_spacing = egui::vec2(8.0, 7.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
        // long text wraps to the window instead of running off the right edge
        style.wrap_mode = Some(egui::TextWrapMode::Wrap);
        for (ts, size) in [(egui::TextStyle::Body, 14.5), (egui::TextStyle::Button, 14.5), (egui::TextStyle::Heading, 21.0), (egui::TextStyle::Monospace, 13.0)] {
            if let Some(f) = style.text_styles.get_mut(&ts) {
                f.size = size;
            }
        }
        cc.egui_ctx.set_style(style);
        let settings = Settings::load();
        let data_dir = std::env::var_os("RAKKAN_DATA").map(PathBuf::from).or_else(|| settings.data_dir.clone()).unwrap_or_else(ops::default_data_dir);
        let mut app = App {
            tab: tab.unwrap_or(Tab::Frame),
            settings,
            key: Err(String::new()),
            data_dir,
            job: None,
            message: None,
            queue: Vec::new(),
            title: String::new(),
            details: Details::default(),
            batch_name: String::new(),
            last_batch_dir: None,
            adding: None,
            framed: Vec::new(),
            to_verify: Vec::new(),
            verified: Vec::new(),
            test_input: None,
            test_rows: None,
            scan_dir: None,
            scan: None,
            library: None,
            library_damaged: 0,
            change: None,
            key_name: String::new(),
            key_contact: String::new(),
            profile: None,
            confirm_new_key: false,
            popup: None,
            store_account: String::new(),
            words_setup: None,
            restore_words: String::new(),
            restore_file: None,
            revoke_words: String::new(),
            revoke_from: String::new(),
            registry_url: String::new(),
            open_registry: std::cell::RefCell::new(None),
            syncing: None,
            sync_status: None,
            last_backup: None,
            autorun: std::env::var_os("RAKKAN_AUTORUN").is_some(),
            screenshot: std::env::var_os("RAKKAN_SCREENSHOT").map(PathBuf::from),
            started: Instant::now(),
            shot_requested: false,
        };
        app.reload_key();
        if app.key.is_err() && tab.is_none() {
            app.tab = Tab::Key;
        }
        if !files.is_empty() {
            app.add_files(files);
        }
        // testing hook: RAKKAN_TEST_POPUP=1 shows the wrong-words pop-up
        if std::env::var_os("RAKKAN_TEST_POPUP").is_some() {
            app.pop("Those words don't match", "One or more of the words you typed isn't what Rakkan showed you. Check the words in your password manager (spelling and order), or choose \u{201c}Show the words again\u{201d} and save them again. Nothing has been set up yet.", true);
        }
        if app.autorun && app.adding.is_none() {
            app.start_tab_action();
        }
        app
    }

    fn key_path(&self) -> PathBuf {
        self.data_dir.join(KEY_FILE)
    }

    /// The registry of the current data folder. One is kept open and shared, so its index (every
    /// fingerprint, read from disk) and layout codes are built once, not for every check (#40).
    /// `forget_registry` drops it when the files may have changed behind it.
    fn registry(&self) -> Result<Arc<Registry>, String> {
        let dir = self.data_dir.join(REGISTRY_DIR);
        let mut open = self.open_registry.borrow_mut();
        let reg = match open.as_ref() {
            Some((d, r)) if *d == dir => r.clone(),
            _ => {
                let r = Arc::new(Registry::open(&dir)?);
                *open = Some((dir, r.clone()));
                r
            }
        };
        reg.set_mark_key(self.key.as_ref().ok().and_then(|k| k.mark_key()));
        Ok(reg)
    }

    /// Forget the open registry and the library list: the registry's files changed (a restore, a
    /// new data folder), or the list needs building again.
    fn forget_registry(&mut self) {
        *self.open_registry.borrow_mut() = None;
        self.library = None;
    }

    fn backup_dir(&self) -> PathBuf {
        self.settings.backup_dir.clone().unwrap_or_else(recovery::default_backup_dir)
    }

    /// The automatic encrypted backup (#9), after framing and after any change. Quietly does
    /// nothing until the recovery words are made.
    fn auto_backup(&mut self) {
        if self.settings.backups_off || !self.key.as_ref().is_ok_and(|k| k.backup_key.is_some()) {
            return;
        }
        match recovery::back_up(&self.key_path(), &self.data_dir.join(REGISTRY_DIR), &self.backup_dir(), 5) {
            Ok(_) => self.last_backup = Some(chrono::Local::now().format("%H:%M").to_string()),
            Err(e) => self.say(format!("Couldn't back up to {}: {e}", self.backup_dir().display()), true),
        }
    }

    fn out_dir(&self) -> PathBuf {
        self.settings.out_dir.clone().unwrap_or_else(|| self.data_dir.join("Framed photos"))
    }

    fn terms(&self) -> AiTraining {
        self.settings.terms.unwrap_or(AiTraining::NotAllowed)
    }

    fn reload_key(&mut self) {
        self.key = if self.key_path().exists() { KeyFile::load(&self.key_path()) } else { Err("no key yet".into()) };
        self.profile = match (&self.key, self.registry()) {
            (Ok(k), Ok(reg)) => reg.latest_profile(&k.public).map(|p| {
                let socials = p.socials.join(", ");
                (p, socials)
            }),
            _ => None,
        };
    }

    fn framed_index(&self) -> BTreeMap<String, PathBuf> {
        std::fs::read_to_string(self.data_dir.join(FRAMED_INDEX)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    fn remember_framed(&self, items: &[Result<Framed, (PathBuf, String)>]) {
        let mut idx = self.framed_index();
        for f in items.iter().flatten() {
            idx.insert(f.signed.record.id.clone(), f.output.clone());
        }
        if let Ok(t) = serde_json::to_string_pretty(&idx) {
            let _ = std::fs::write(self.data_dir.join(FRAMED_INDEX), t);
        }
    }

    /// Save a report where the person chooses (or, for testing, into RAKKAN_SAVE_REPORTS).
    fn save_and_say(&mut self, name: &str, text: &str) {
        let r = match std::env::var_os("RAKKAN_SAVE_REPORTS") {
            Some(dir) => {
                let dest = PathBuf::from(dir).join(name);
                Some(std::fs::write(&dest, text).map(|_| dest.clone()).map_err(|e| format!("Couldn't save {}: {e}", dest.display())))
            }
            None => save_report(name, text),
        };
        match r {
            Some(Ok(p)) => self.say(format!("Report saved to {}.", p.display()), false),
            Some(Err(e)) => self.say(e, true),
            None => {}
        }
    }

    /// Testing: with RAKKAN_SAVE_REPORTS set, save the current tab's report once its job is done.
    fn autosave_report(&mut self) {
        if std::env::var_os("RAKKAN_SAVE_REPORTS").is_none() {
            return;
        }
        let report = match (self.tab, &self.test_rows, &self.scan) {
            (Tab::Verify, _, _) if !self.verified.is_empty() => Some((report_name("verify"), verify_report(&self.verified))),
            (Tab::Test, Some((f, _, Ok(rows))), _) => Some((report_name("test-copies"), test_report(f, rows))),
            (Tab::Scan, _, Some(Ok(r))) => Some((report_name("scan"), scan_report(self.scan_dir.as_deref(), r))),
            _ => None,
        };
        if let Some((name, text)) = report {
            self.save_and_say(&name, &text);
        }
    }

    /// A pop-up for the recovery-word notifications (only those: they matter enough to be in the
    /// photographer's face).
    fn pop(&mut self, title: &str, text: impl Into<String>, error: bool) {
        self.popup = Some((title.to_string(), text.into(), error));
    }

    fn draw_popup(&mut self, ctx: &egui::Context) {
        let Some((title, text, error)) = self.popup.clone() else { return };
        let r = egui::Modal::new(egui::Id::new("recovery-popup")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(RichText::new(&title).heading().strong().color(if error { RED } else { GREEN }));
            ui.add_space(6.0);
            ui.label(&text);
            ui.add_space(10.0);
            ui.vertical_centered(|ui| ui.button(RichText::new("OK").strong()).clicked()).inner
        });
        if r.inner || r.should_close() {
            self.popup = None;
        }
    }

    fn say(&mut self, text: impl Into<String>, error: bool) {
        self.message = Some((text.into(), error));
    }

    /// Files dropped on the window or passed on the command line go to the current tab.
    /// Add dropped or picked files to the current tab. Folders are read and photos paired with
    /// their raw files on a background thread (#21): in a synced folder (iCloud) reading files can
    /// make the computer download them, and the window must keep drawing meanwhile.
    fn add_files(&mut self, files: Vec<PathBuf>) {
        let mut files = files;
        if self.tab == Tab::Scan {
            if let Some(d) = files.iter().find(|f| f.is_dir()) {
                self.scan_dir = Some(d.clone());
            }
            return;
        }
        if !matches!(self.tab, Tab::Verify | Tab::Test) {
            self.tab = Tab::Frame;
        }
        let tab = self.tab;
        // the Frame tab pairs over the whole list again, so the queue goes along
        let mut existing: Vec<PathBuf> = Vec::new();
        if tab == Tab::Frame {
            for (p, o) in self.queue.drain(..) {
                existing.push(p);
                existing.extend(o);
            }
        }
        if let Some(rx) = self.adding.take() {
            // still adding: fold the earlier result in first
            if let Ok(Added::Frame(q)) = rx.recv() {
                for (p, o) in q {
                    existing.push(p);
                    existing.extend(o);
                }
            }
        }
        let (tx, rx) = channel();
        self.adding = Some(rx);
        files.retain(|f| !existing.contains(f));
        std::thread::spawn(move || {
            let mut expanded = Vec::new();
            for f in files {
                if f.is_dir() {
                    expanded.extend(ops::photos_in(&f).unwrap_or_default());
                } else {
                    expanded.push(f);
                }
            }
            let out = match tab {
                Tab::Verify => Added::Verify(expanded),
                Tab::Test => Added::Test(expanded.into_iter().next()),
                _ => {
                    let mut all = existing;
                    for f in expanded {
                        if !all.contains(&f) {
                            all.push(f);
                        }
                    }
                    Added::Frame(ops::pair_originals(&all))
                }
            };
            let _ = tx.send(out);
        });
    }

    /// Take in files added in the background, once they're ready.
    fn poll_adding(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.adding else { return };
        match rx.try_recv() {
            Ok(added) => {
                self.adding = None;
                match added {
                    Added::Frame(q) => self.queue = q,
                    Added::Verify(v) => {
                        self.to_verify.extend(v);
                        if self.job.is_none() {
                            self.start_verify();
                        }
                    }
                    Added::Test(t) => self.test_input = t.or(self.test_input.take()),
                }
                if self.autorun {
                    self.start_tab_action();
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.adding = None;
                self.say("Couldn't read those files.", true);
            }
        }
    }

    fn start_tab_action(&mut self) {
        match self.tab {
            Tab::Frame => self.start_frame(),
            Tab::Verify => self.start_verify(),
            Tab::Test => self.start_test(),
            Tab::Scan => self.start_scan(),
            // testing hook: show the recovery-words screen (nothing is applied without the check)
            Tab::Key if self.key.as_ref().is_ok_and(|k| k.recovery_public.is_none()) => {
                let words = Recovery::generate();
                if let Ok(text) = words.words() {
                    self.words_setup = Some(WordsSetup { words, text, confirming: false, ask: [2, 11, 19], answers: Default::default() });
                }
            }
            _ => {}
        }
    }

    fn spawn(&mut self, label: &str, work: impl FnOnce(&(dyn Fn(f32, &str) + Sync), &AtomicBool) -> JobResult + Send + 'static) {
        if self.job.is_some() {
            return;
        }
        let progress = Arc::new(Mutex::new(Progress { fraction: 0.0, message: label.to_string() }));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let (p, c) = (progress.clone(), cancel.clone());
        std::thread::spawn(move || {
            let report = |f: f32, m: &str| {
                let mut g = p.lock().unwrap_or_else(PoisonError::into_inner);
                g.fraction = f;
                g.message = m.to_string();
            };
            let _ = tx.send(work(&report, &c));
        });
        self.job = Some(Job { label: label.to_string(), progress, cancel, rx });
        self.message = None;
    }

    fn start_frame(&mut self) {
        let key = match KeyFile::load(&self.key_path()) {
            Ok(k) => k,
            Err(_) => return self.say("Create or import your signing key first (Key & data).", true),
        };
        let reg = match self.registry() {
            Ok(r) => r,
            Err(e) => return self.say(e, true),
        };
        if self.queue.is_empty() {
            return self.say("Add some photos first: drop them on the window or click Add photos.", true);
        }
        if self.adding.is_some() {
            return self.say("Still adding photos: a moment.", true);
        }
        let files = std::mem::take(&mut self.queue);
        let png = self.settings.png;
        // each batch in its own folder when asked (#22)
        let out_dir = if self.settings.batch_folders { ops::batch_folder(&self.out_dir(), &self.batch_name) } else { self.out_dir() };
        if let Err(e) = std::fs::create_dir_all(&out_dir) {
            self.queue = files;
            return self.say(format!("Can't create {}: {e}", out_dir.display()), true);
        }
        self.last_batch_dir = Some(out_dir.clone());
        let opts =
            FrameOptions { terms: self.terms(), title: Some(self.title.trim().to_string()).filter(|t| !t.is_empty()), strength: rakkan::wm::STRENGTH, original: None, details: self.details.clone() };
        let inputs: Vec<PathBuf> = files.iter().map(|(f, _)| f.clone()).collect();
        let items: Vec<ops::BatchItem> = files.into_iter().zip(ops::batch_outputs(&inputs, &out_dir, png)).map(|((input, original), output)| ops::BatchItem { input, original, output }).collect();
        self.spawn("Framing photos", move |progress, cancel| {
            // several photos at once (#22)
            let report = |done: usize, n: usize, name: &str| progress(done as f32 / n.max(1) as f32, &format!("Framed {name} ({done} of {n})"));
            let results = ops::frame_batch(&items, &key, &reg, &opts, ops::scan_threads(), &report, cancel);
            JobResult::Framed(items.iter().zip(results).map(|(it, r)| r.map_err(|e| (it.input.clone(), e))).collect())
        });
    }

    fn start_verify(&mut self) {
        let reg = match self.registry() {
            Ok(r) => r,
            Err(e) => return self.say(e, true),
        };
        let files = std::mem::take(&mut self.to_verify);
        if files.is_empty() {
            return;
        }
        self.spawn("Verifying copies", move |progress, cancel| {
            progress(0.0, &format!("Checking {} file{}", files.len(), if files.len() == 1 { "" } else { "s" }));
            JobResult::Verified(check_all(&files, &reg, progress, cancel))
        });
    }

    fn start_test(&mut self) {
        let reg = match self.registry() {
            Ok(r) => r,
            Err(e) => return self.say(e, true),
        };
        let Some(framed) = self.test_input.clone() else { return self.say("Choose a framed photo first.", true) };
        let stem = framed.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "photo".into());
        let folder = self.data_dir.join("Test copies").join(stem);
        self.spawn("Making test copies", move |progress, cancel| {
            progress(0.02, "Making test copies");
            let rows = ops::make_test_copies(&framed, &folder).map(|copies| {
                progress(0.1, "Verifying the copies");
                let paths: Vec<PathBuf> = copies.iter().map(|(_, p)| p.clone()).collect();
                let checked = check_all(&paths, &reg, &|f, m| progress(0.1 + 0.9 * f, &format!("Verifying the copies: {m}")), cancel);
                copies.into_iter().map(|(k, _)| k).zip(checked).collect()
            });
            JobResult::TestCopies { framed, folder, rows }
        });
    }

    /// Make an evidence pack for a verified copy (#42): a PDF for a takedown request or a
    /// dispute. Shows the photographer's framed copy when the app framed it, and the Bitcoin date
    /// when the record is synced and stamped.
    fn start_pack(&mut self, copy: PathBuf, record_id: String) {
        let reg = match self.registry() {
            Ok(r) => r,
            Err(e) => return self.say(e, true),
        };
        let stem = copy.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "copy".into());
        let name = format!("{stem}-evidence.pdf");
        let dest = match std::env::var_os("RAKKAN_SAVE_REPORTS") {
            Some(dir) => PathBuf::from(dir).join(&name),
            None => match rfd::FileDialog::new().set_file_name(&name).add_filter("PDF", &["pdf"]).save_file() {
                Some(d) => d,
                None => return,
            },
        };
        let framed = self.framed_index().get(&record_id).filter(|p| p.exists()).cloned();
        self.spawn("Making the evidence pack", move |progress, _cancel| {
            progress(0.1, "Checking the copy again");
            #[cfg(feature = "sync")]
            let check = |s: &rakkan::record::SignedRecord| -> Result<Option<(u64, u64)>, String> {
                if rakkan::sync::pinned(&reg).is_none() { Ok(None) } else { rakkan::sync::dated(&reg, &rakkan::ledger::Item::Record(s.clone())) }
            };
            #[cfg(feature = "sync")]
            let date: Option<rakkan::pack::DateCheck> = Some(&check);
            #[cfg(not(feature = "sync"))]
            let date: Option<rakkan::pack::DateCheck> = None;
            let r = rakkan::pack::build(&copy, &reg, framed.as_deref(), date)
                .and_then(|p| std::fs::write(&dest, &p.pdf).map(|_| (dest.clone(), p.notes)).map_err(|e| format!("can't save {}: {e}", dest.display())));
            JobResult::Pack(r)
        });
    }

    fn start_scan(&mut self) {
        let Some(dir) = self.scan_dir.clone() else { return self.say("Choose a folder of photos first.", true) };
        self.spawn("False-match scan", move |progress, cancel| JobResult::Scan(ops::scan(&dir, progress, cancel)));
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        let Ok(result) = job.rx.try_recv() else {
            // the worker died without sending (it shouldn't): don't hang the window
            if matches!(job.rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected)) {
                self.job = None;
                self.say("The job stopped unexpectedly.", true);
            }
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        };
        self.job = None;
        match result {
            JobResult::Framed(items) => {
                self.remember_framed(&items);
                let ok = items.iter().filter(|r| r.is_ok()).count();
                let dir = self.last_batch_dir.clone().unwrap_or_else(|| self.out_dir());
                self.say(format!("Framed {ok} of {} photos into {}.", items.len(), dir.display()), ok < items.len());
                if let Some(f) = items.iter().flatten().last() {
                    self.test_input = Some(f.output.clone());
                }
                self.framed.splice(0..0, items);
                self.forget_registry();
                self.sync_status = None;
                self.auto_backup();
            }
            JobResult::Verified(mut items) => {
                items.extend(std::mem::take(&mut self.verified));
                self.verified = items;
                if !self.to_verify.is_empty() {
                    self.start_verify();
                }
            }
            JobResult::TestCopies { framed, folder, rows } => self.test_rows = Some((framed, folder, rows)),
            JobResult::Scan(r) => self.scan = Some(r),
            JobResult::Pack(Ok((path, notes))) => {
                let mut text = format!("Evidence pack saved to {}.", path.display());
                for n in notes {
                    text += &format!(" Note: {n}.");
                }
                self.say(text, false);
            }
            JobResult::Pack(Err(e)) => self.say(format!("No evidence pack: {e}"), true),
        }
        if self.job.is_none() {
            self.autosave_report();
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_job(ctx);
        self.poll_adding(ctx);
        self.draw_popup(ctx);
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            self.add_files(dropped);
        }
        self.screenshot_hook(ctx);

        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Rakkan").heading().strong());
                ui.add_space(14.0);
                for (t, name) in Tab::ALL {
                    if ui.selectable_label(self.tab == t, name).clicked() {
                        self.tab = t;
                        if t == Tab::Library {
                            self.forget_registry();
                            self.sync_status = None;
                        }
                    }
                }
            });
            ui.add_space(4.0);
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.add_space(3.0);
            ui.horizontal_wrapped(|ui| {
                if let Some(job) = &self.job {
                    let p = job.progress.lock().unwrap_or_else(PoisonError::into_inner);
                    ui.add(egui::ProgressBar::new(p.fraction).desired_width(260.0).show_percentage());
                    ui.label(&p.message);
                    drop(p);
                    if ui.button("Cancel").clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                    ui.label(RichText::new(&job.label).weak());
                } else if let Some((m, err)) = &self.message {
                    ui.label(RichText::new(m).color(if *err { RED } else { GREEN }));
                } else {
                    match &self.key {
                        Ok(k) => ui.label(format!("Signing as {}", self.profile.as_ref().filter(|(p, _)| p.version > 0).map_or(k.name.as_str(), |(p, _)| p.name.as_str()))),
                        Err(_) => ui.label(RichText::new("No signing key yet").color(AMBER)),
                    };
                    ui.label(RichText::new(format!("·  data: {}", self.data_dir.display())).weak());
                }
            });
            ui.add_space(2.0);
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.tab {
                Tab::Frame => self.frame_tab(ui),
                Tab::Verify => self.verify_tab(ui),
                Tab::Test => self.test_tab(ui),
                Tab::Scan => self.scan_tab(ui),
                Tab::Library => self.library_tab(ui),
                Tab::Key => self.key_tab(ui),
            });
        });
    }
}

/// A file or folder path that fits the row: cut short with "…" when the window is narrow, the
/// whole path on hover.
fn path_label(ui: &mut egui::Ui, path: &str) {
    let width = (ui.available_width() - 260.0).max(120.0);
    ui.allocate_ui(egui::vec2(width, ui.spacing().interact_size.y), |ui| {
        ui.add(egui::Label::new(RichText::new(path).monospace()).truncate()).on_hover_text(path);
    });
}

fn heading(ui: &mut egui::Ui, title: &str, blurb: &str) {
    ui.add_space(4.0);
    ui.heading(title);
    ui.label(RichText::new(blurb).weak());
    ui.add_space(8.0);
}

fn texture<'a>(ctx: &egui::Context, slot: &'a mut Option<TextureHandle>, img: &Option<ColorImage>, name: &str) -> Option<&'a TextureHandle> {
    if slot.is_none() {
        if let Some(i) = img {
            *slot = Some(ctx.load_texture(name, i.clone(), TextureOptions::LINEAR));
        }
    }
    slot.as_ref()
}

fn show_thumb(ui: &mut egui::Ui, tex: Option<&TextureHandle>, max: f32) {
    match tex {
        Some(t) => {
            let s = t.size_vec2();
            let k = max / s.x.max(s.y).max(1.0);
            ui.add(egui::Image::new((t.id(), s * k)));
        }
        None => {
            ui.allocate_exact_size(egui::vec2(max, max * 0.66), egui::Sense::hover());
        }
    }
}

/// The verdict on a checked file as a coloured headline plus the detail lines.
fn checked_card(ui: &mut egui::Ui, c: &mut Checked, idx: usize, label: Option<&str>) {
    let ctx = ui.ctx().clone();
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let tex = texture(&ctx, &mut c.texture, &c.preview, &format!("checked-{}", c.path.display()));
            show_thumb(ui, tex, if label.is_some() { 76.0 } else { 120.0 });
            ui.vertical(|ui| {
                match label {
                    Some(l) => {
                        ui.label(RichText::new(l).strong());
                    }
                    None => {
                        ui.label(RichText::new(file_name(&c.path)).weak());
                    }
                }
                match &c.report {
                    Err(e) => {
                        let prefix = format!("{}: ", c.path.display());
                        ui.label(RichText::new(e.strip_prefix(&prefix).unwrap_or(e)).color(RED));
                    }
                    Ok(v) => {
                        let colour = match v.outcome {
                            Outcome::Framed { .. } if v.warnings.is_empty() => GREEN,
                            Outcome::Framed { .. } | Outcome::MetadataOnly { .. } => AMBER,
                            Outcome::NotGenuine => RED,
                            Outcome::NoFrame => ui.visuals().weak_text_color(),
                        };
                        ui.label(RichText::new(v.headline()).color(colour).strong());
                        if let (None, Outcome::Framed { signed, .. } | Outcome::MetadataOnly { signed }) = (label, &v.outcome) {
                            let r = &signed.record;
                            ui.label(format!("AI training: {}   ·   framed {}   ·   record {}", r.ai_training.describe(), r.framed_at.get(..10).unwrap_or(&r.framed_at), r.id));
                            if let Some(c) = &r.capture {
                                ui.label(c.describe());
                            }
                        }
                        if let Some(raw) = &v.raw {
                            ui.label(raw.original.describe());
                            if let Some(f) = &raw.finding {
                                ui.label(RichText::new(f).color(if raw.is_recorded_original { GREEN } else { AMBER }));
                            }
                            ui.horizontal_wrapped(|ui| {
                                for c in &raw.checks {
                                    let (mark, col) = match c.passed {
                                        Some(true) => ("✔", GREEN),
                                        Some(false) => ("✖", RED),
                                        None => ("–", ui.visuals().weak_text_color()),
                                    };
                                    ui.label(RichText::new(format!("{mark} {}", c.name)).color(col)).on_hover_text(&c.detail);
                                }
                            });
                        } else {
                            ui.horizontal_wrapped(|ui| {
                                let chip = |ui: &mut egui::Ui, ok: bool, text: &str| {
                                    ui.label(RichText::new(format!("{} {text}", if ok { "✔" } else { "–" })).color(if ok { GREEN } else { ui.visuals().weak_text_color() }));
                                };
                                chip(ui, v.meta == Meta::Valid, "metadata");
                                let wm_label = match (v.watermark.is_some(), v.straightened.is_some(), v.watermark_in_registry) {
                                    (false, true, _) => "watermark (after straightening)",
                                    (true, _, false) => "watermark (not in this registry)",
                                    _ => "watermark",
                                };
                                chip(ui, v.watermark.is_some() || v.straightened.is_some(), wm_label);
                                chip(ui, v.fingerprint.is_some_and(|f| f.0 >= rakkan::fp::MIN_INLIERS) && !matches!(v.outcome, Outcome::NotGenuine), "fingerprint");
                                if v.layout.is_some() {
                                    chip(ui, true, "layout (redrawn or heavily changed)");
                                }
                                if let Some(z) = v.secret {
                                    chip(ui, z >= rakkan::ops::SECRET_FOUND, "secret mark");
                                }
                                if let Some(c) = &v.credentials {
                                    chip(ui, c.state != "invalid", if c.state == "invalid" { "Content Credentials (altered)" } else { "Content Credentials" });
                                }
                                chip(ui, v.pixels_identical, "untouched pixels");
                            });
                        }
                        egui::CollapsingHeader::new("Details").id_salt(("details", idx, c.path.display().to_string())).show(ui, |ui| {
                            ui.label(RichText::new(v.text()).monospace());
                        });
                    }
                }
            });
        });
    });
}

impl App {
    fn frame_tab(&mut self, ui: &mut egui::Ui) {
        heading(
            ui,
            "Frame photos",
            "Adds the invisible watermark, signs a record with your key and registers the photo's fingerprint. The originals are not changed. Rakkan only frames photos that show they came from a camera: a raw file, or a photo whose camera details (make, model and capture time) are still in the file. Files with no camera details, screenshots and AI-generated images are refused.",
        );
        if self.key.is_err() {
            ui.label(RichText::new("You need a signing key before you can frame photos: see Key & data.").color(AMBER));
            if ui.button("Set up my key").clicked() {
                self.tab = Tab::Key;
            }
            ui.add_space(8.0);
        }
        egui::Grid::new("frame-options").num_columns(2).min_col_width(96.0).spacing([16.0, 10.0]).show(ui, |ui| {
            ui.label("AI training");
            ui.horizontal(|ui| {
                let mut t = self.terms();
                ui.radio_value(&mut t, AiTraining::NotAllowed, "Not allowed");
                ui.radio_value(&mut t, AiTraining::Ask, "Ask me first");
                ui.radio_value(&mut t, AiTraining::Allowed, "Allowed");
                if t != self.terms() {
                    self.settings.terms = Some(t);
                    self.settings.save();
                }
            });
            ui.end_row();
            ui.label("Title");
            ui.add(egui::TextEdit::singleline(&mut self.title).hint_text("optional, used for every photo in this batch").desired_width(380.0));
            ui.end_row();
            ui.label("Caption");
            ui.add(egui::TextEdit::multiline(opt_text(&mut self.details.caption)).hint_text("optional: what the photo shows").desired_rows(2).desired_width(380.0));
            ui.end_row();
            ui.label("Place");
            ui.add(egui::TextEdit::singleline(opt_text(&mut self.details.place)).hint_text("optional, in words, e.g. Harbourtown, NSW (never GPS)").desired_width(380.0));
            ui.end_row();
            ui.label("Licence");
            ui.add(egui::TextEdit::singleline(opt_text(&mut self.details.licence)).hint_text("optional; otherwise your default licence (Key & data)").desired_width(380.0));
            ui.end_row();
            ui.label("Your fields");
            ui.vertical(|ui| fields_editor(ui, "batch-fields", &mut self.details.fields, "e.g. series", "e.g. Walls"));
            ui.end_row();
            ui.label("Save as");
            ui.horizontal(|ui| {
                let mut png = self.settings.png;
                ui.radio_value(&mut png, false, "JPEG (quality 92)");
                ui.radio_value(&mut png, true, "PNG");
                if png != self.settings.png {
                    self.settings.png = png;
                    self.settings.save();
                }
            });
            ui.end_row();
            ui.label("Into");
            ui.horizontal(|ui| {
                path_label(ui, &self.out_dir().display().to_string());
                if ui.button("Change…").clicked() {
                    if let Some(d) = rfd::FileDialog::new().set_directory(self.out_dir()).pick_folder() {
                        self.settings.out_dir = Some(d);
                        self.settings.save();
                    }
                }
                if ui.button("Open").clicked() {
                    let _ = std::fs::create_dir_all(self.out_dir());
                    reveal(&self.out_dir());
                }
            });
            ui.end_row();
            ui.label("");
            ui.horizontal_wrapped(|ui| {
                let mut on = self.settings.batch_folders;
                if ui.checkbox(&mut on, "A new folder for each batch").on_hover_text("Each batch goes in its own folder inside the one above, named by date and the batch name").changed() {
                    self.settings.batch_folders = on;
                    self.settings.save();
                }
                if self.settings.batch_folders {
                    ui.add(egui::TextEdit::singleline(&mut self.batch_name).hint_text("batch name, e.g. Street").desired_width(200.0));
                    let date = chrono::Local::now().format("%Y-%m-%d");
                    let name = self.batch_name.trim();
                    ui.label(RichText::new(if name.is_empty() { format!("folder: {date}") } else { format!("folder: {date} {name}") }).weak());
                }
            });
            ui.end_row();
        });
        let contact = self.key.as_ref().map(|k| k.contact.clone()).unwrap_or_default();
        privacy_notes(ui, details_warnings(&self.details, &contact), "These go into the signed record and every framed copy, so they're public.");
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            // one photo at a time from the picker: choosing many there could hang the app on macOS
            // (#21). Many photos: a folder, or drag them onto the window.
            if ui.button("Add a photo…").on_hover_text("For many photos, use Add a folder… or drag them onto the window").clicked() {
                if let Some(f) = photo_filter(rfd::FileDialog::new()).pick_file() {
                    self.add_files(vec![f]);
                }
            }
            if ui.button("Add a folder…").clicked() {
                if let Some(d) = rfd::FileDialog::new().pick_folder() {
                    self.add_files(vec![d]);
                }
            }
            if !self.queue.is_empty() && ui.button("Clear").clicked() {
                self.queue.clear();
            }
            let n = self.queue.iter().filter(|(p, _)| ops::is_readable(p)).count();
            let go = egui::Button::new(RichText::new(format!("Frame {n} photo{}", if n == 1 { "" } else { "s" })).strong());
            if self.adding.is_some() {
                ui.spinner();
                ui.label(RichText::new("Adding photos…").weak());
            }
            if ui.add_enabled(n > 0 && self.job.is_none() && self.key.is_ok() && self.adding.is_none(), go).clicked() {
                self.queue.retain(|(p, _)| ops::is_readable(p));
                self.start_frame();
            }
        });
        if self.queue.is_empty() && self.framed.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| ui.label(RichText::new("Drop photos or a folder here").size(18.0).weak()));
        }
        if !self.queue.is_empty() {
            ui.label(
                RichText::new("A photo with its raw file makes a verified frame: Rakkan pairs them by name (_DSC6299.NEF with _DSC6299.jpg or _DSC6299-Edit.jpg) when the raw is added too or sits in the same folder. A raw file on its own is framed straight from the raw, with a neutral development.")
                    .weak(),
            );
        }
        let (mut remove, mut unpair, mut pick) = (None, None, None);
        for (i, (p, original)) in self.queue.iter().enumerate() {
            ui.horizontal_wrapped(|ui| {
                if ui.small_button("Remove").clicked() {
                    remove = Some(i);
                }
                ui.label(file_name(p));
                let disguised = ops::disguised_raw(p);
                if let (Some(c), true) = (disguised, ops::is_readable(p)) {
                    let ext = p.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
                    ui.label(RichText::new(format!("self-declared: named .{ext} but it's really a {}, not a camera raw", c.name())).color(AMBER));
                } else if ops::is_raw(p) && !ops::READS_RAW {
                    ui.label(RichText::new("this build doesn't read raw files").color(RED));
                } else if ops::is_heic(p) && !ops::is_readable(p) {
                    ui.label(RichText::new("HEIC can only be read on a Mac for now: save it as a JPEG first").color(RED));
                } else if !ops::is_readable(p) {
                    ui.label(RichText::new("not a photo Rakkan can read").color(RED));
                } else if ops::is_raw(p) {
                    ui.label(RichText::new("✔ verified: straight from the raw").color(GREEN));
                } else if let Some(o) = original {
                    ui.label(RichText::new(format!("✔ verified with {}", file_name(o))).color(GREEN));
                    if ui.small_button("Don't use the raw").clicked() {
                        unpair = Some(i);
                    }
                } else {
                    ui.label(RichText::new("self-declared").weak());
                    if ops::READS_RAW && ui.small_button("Add its raw file…").clicked() {
                        pick = Some(i);
                    }
                }
            });
        }
        if let Some(i) = remove {
            self.queue.remove(i);
        }
        if let Some(item) = unpair.and_then(|i| self.queue.get_mut(i)) {
            item.1 = None;
        }
        if let Some(i) = pick {
            let raws: Vec<&str> = ops::RAW.to_vec();
            if let Some(f) = rfd::FileDialog::new().add_filter("Raw files", &raws).pick_file() {
                if let Some(item) = self.queue.get_mut(i) {
                    item.1 = Some(f);
                }
            }
        }
        if !self.framed.is_empty() {
            ui.add_space(12.0);
            ui.label(RichText::new("Framed this session").strong());
            let mut test = None;
            for r in &self.framed {
                ui.horizontal_wrapped(|ui| match r {
                    Ok(f) => {
                        ui.label(RichText::new("✔").color(GREEN));
                        ui.label(format!("{}, saved as {}", file_name(&f.input), file_name(&f.output)));
                        let t = f.signed.record.trust();
                        ui.label(RichText::new(t.describe()).color(if t == rakkan::record::Trust::SelfDeclared { ui.visuals().weak_text_color() } else { GREEN }));
                        ui.label(RichText::new(format!("ID {}", f.signed.record.id)).weak());
                        if let Some(c) = &f.signed.record.capture {
                            ui.label(RichText::new(c.describe()).weak());
                        }
                        if let Some(n) = &f.note {
                            ui.label(RichText::new(n).color(AMBER));
                        }
                        if ui.small_button("Show").clicked() {
                            reveal(&f.output);
                        }
                        if ui.small_button("Test copies").clicked() {
                            test = Some(f.output.clone());
                        }
                    }
                    Err((p, e)) => {
                        ui.label(RichText::new("✖").color(RED));
                        let name = file_name(p);
                        ui.label(&name);
                        // most messages start with the file's name: don't say it twice
                        let e = e.strip_prefix(&format!("{name} ")).or_else(|| e.strip_prefix(&format!("{name}: "))).unwrap_or(e);
                        ui.label(RichText::new(e).color(RED));
                    }
                });
            }
            if let Some(t) = test {
                self.test_input = Some(t);
                self.tab = Tab::Test;
            }
        }
    }

    fn verify_tab(&mut self, ui: &mut egui::Ui) {
        let mut save = None;
        heading(
            ui,
            "Verify copies",
            "Drop in any copy (a download, a screenshot, a photo of a screen) and Rakkan looks for the signed metadata, the watermark and the fingerprint. Drop in a raw file to check it as a camera original: whether it is the file a frame recorded, or evidence against someone else's frame.",
        );
        ui.horizontal(|ui| {
            if ui.button("Check a file…").on_hover_text("For many files, use Check a folder… or drag them onto the window").clicked() {
                if let Some(f) = photo_filter(rfd::FileDialog::new()).pick_file() {
                    self.add_files(vec![f]);
                }
            }
            if ui.button("Check a folder…").clicked() {
                if let Some(d) = rfd::FileDialog::new().pick_folder() {
                    self.add_files(vec![d]);
                }
            }
            if !self.verified.is_empty() && ui.button("Clear").clicked() {
                self.verified.clear();
            }
            if !self.verified.is_empty() {
                if ui.button("Save report…").clicked() {
                    save = Some((report_name("verify"), verify_report(&self.verified)));
                }
                let found = self.verified.iter().filter(|c| matches!(c.report, Ok(Verification { outcome: Outcome::Framed { .. }, .. }))).count();
                ui.label(format!("{found} of {} traced to a framed photo", self.verified.len()));
            }
        });
        if let Some((name, text)) = save.take() {
            self.save_and_say(&name, &text);
        }
        if self.verified.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| ui.label(RichText::new("Drop copies here to check them").size(18.0).weak()));
        }
        let mut pack = None;
        let busy = self.job.is_some();
        for (i, c) in self.verified.iter_mut().enumerate() {
            checked_card(ui, c, i, None);
            if let Ok(Verification { outcome: Outcome::Framed { signed, .. }, raw: None, .. }) = &c.report
                && ui
                    .add_enabled(!busy, egui::Button::new("Make evidence pack…"))
                    .on_hover_text("A PDF showing this copy is your photo, for a takedown request or a dispute: the match, the signed record, the ledger receipt and how anyone can check them")
                    .clicked()
            {
                pack = Some((c.path.clone(), signed.record.id.clone()));
            }
        }
        if let Some((copy, id)) = pack {
            self.start_pack(copy, id);
        }
    }

    fn test_tab(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Test copies", "Makes the copies a photo meets out in the world (social media, screenshots, crops, phone shots of a screen) from a framed photo, then verifies every one.");
        ui.horizontal(|ui| {
            ui.label("Framed photo:");
            path_label(ui, &self.test_input.as_deref().map(file_name).unwrap_or_else(|| "none chosen".into()));
            if ui.button("Choose…").clicked() {
                let mut d = photo_filter(rfd::FileDialog::new());
                if self.out_dir().exists() {
                    d = d.set_directory(self.out_dir());
                }
                if let Some(f) = d.pick_file() {
                    self.test_input = Some(f);
                }
            }
            if ui.add_enabled(self.test_input.is_some() && self.job.is_none(), egui::Button::new(RichText::new("Make copies and verify").strong())).clicked() {
                self.start_test();
            }
        });
        ui.label(RichText::new(format!("Copies made: {}.", ops::TEST_COPIES.join(", "))).weak());
        let mut save = None;
        self.test_results(ui, &mut save);
        if let Some((name, text)) = save {
            self.save_and_say(&name, &text);
        }
    }

    fn test_results(&mut self, ui: &mut egui::Ui, save: &mut Option<(String, String)>) {
        let Some((framed, folder, rows)) = &mut self.test_rows else { return };
        ui.add_space(8.0);
        match rows {
            Err(e) => {
                ui.label(RichText::new(e.as_str()).color(RED));
            }
            Ok(rows) => {
                let found = rows.iter().filter(|(_, c)| matches!(c.report, Ok(Verification { outcome: Outcome::Framed { .. }, .. }))).count();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("{} of {} copies of {} traced back to the framed photo", found, rows.len(), file_name(framed))).strong().color(if found == rows.len() {
                        GREEN
                    } else {
                        AMBER
                    }));
                    if ui.button("Open the copies' folder").clicked() {
                        reveal(folder);
                    }
                    if ui.button("Save report…").clicked() {
                        let stem = framed.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                        *save = Some((report_name(&format!("test-copies-{stem}")), test_report(framed, rows)));
                    }
                });
                for (i, (kind, c)) in rows.iter_mut().enumerate() {
                    checked_card(ui, c, 1000 + i, Some(kind.as_str()));
                }
            }
        }
    }

    fn scan_tab(&mut self, ui: &mut egui::Ui) {
        heading(
            ui,
            "False-match scan",
            "Checks that different photos are never mistaken for each other: every photo in a folder, and four altered copies of it, against every other photo. Nothing is framed or registered. It uses half your computer's cores (at most 4), so you can keep working while it runs. Time grows with the square of the number of photos: a few hundred take roughly 5–15 minutes on a recent computer.",
        );
        ui.horizontal(|ui| {
            ui.label("Folder:");
            path_label(ui, &self.scan_dir.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| "none chosen".into()));
            if ui.button("Choose…").clicked() {
                if let Some(d) = rfd::FileDialog::new().pick_folder() {
                    self.scan_dir = Some(d);
                }
            }
            if let Some(d) = &self.scan_dir {
                let n = ops::photos_in(d).map(|v| v.len()).unwrap_or(0);
                ui.label(RichText::new(format!("{n} photos")).weak());
            }
            if ui.add_enabled(self.scan_dir.is_some() && self.job.is_none(), egui::Button::new(RichText::new("Start scan").strong())).clicked() {
                self.start_scan();
            }
        });
        let mut save = None;
        let Some(scan) = &self.scan else { return };
        ui.add_space(10.0);
        match scan {
            Err(e) => {
                ui.label(RichText::new(e).color(RED));
            }
            Ok(r) => {
                let ok = r.false_confirmed == 0;
                ui.label(RichText::new(format!("{} wrong matches in {} comparisons between unrelated photos", r.false_confirmed, r.comparisons)).size(18.0).strong().color(if ok {
                    GREEN
                } else {
                    RED
                }));
                ui.label(format!(
                    "{} photos in {:.0} s. The fingerprint alone matched {} unrelated pairs; the picture check {}.",
                    r.photos,
                    r.seconds,
                    r.false_fingerprint,
                    if r.false_fingerprint == r.false_confirmed { "didn't change that".to_string() } else { format!("brought that to {}", r.false_confirmed) }
                ));
                ui.add_space(6.0);
                egui::Grid::new("scan-kinds").striped(true).spacing([18.0, 4.0]).show(ui, |ui| {
                    ui.label(RichText::new("Copy").strong());
                    ui.label(RichText::new("Found its own photo").strong());
                    ui.label(RichText::new("Confirmed").strong());
                    ui.label(RichText::new("Picture agreement (lowest · 5 % · median)").strong());
                    ui.end_row();
                    for k in &r.kinds {
                        ui.label(&k.name);
                        ui.label(format!("{}/{}", k.matched, k.total));
                        ui.label(RichText::new(format!("{}/{}", k.confirmed, k.total)).color(if k.confirmed == k.total { GREEN } else { AMBER }));
                        ui.label(k.agreement.map_or("—".into(), |(a, b, c)| format!("{a:.2} · {b:.2} · {c:.2}")));
                        ui.end_row();
                    }
                });
                if !r.wrong_pairs.is_empty() {
                    ui.add_space(8.0);
                    ui.label(RichText::new("Wrong matches").strong());
                    for (a, b, n, ag) in &r.wrong_pairs {
                        ui.label(RichText::new(format!("{a} and {b}: {n} confirmed comparisons, pictures agree up to {}", ag.map_or("—".into(), |v| format!("{:.0} %", v * 100.0)))).color(RED));
                    }
                }
                if !r.same_picture.is_empty() {
                    ui.add_space(8.0);
                    let (dups, bursts, scenes) = rakkan::ops::same_picture_counts(&r.same_picture);
                    egui::CollapsingHeader::new(format!(
                        "The same picture or scene in two files: {} pairs ({dups} duplicates or re-edits, {bursts} burst shots, {scenes} other shots of the same scene). Not wrong matches, so not counted above.",
                        r.same_picture.len()
                    ))
                    .id_salt("same-picture")
                    .show(ui, |ui| {
                        for p in &r.same_picture {
                            ui.label(p.line());
                        }
                    });
                }
                if !r.closest.is_empty() {
                    ui.add_space(8.0);
                    ui.label(RichText::new("Closest unrelated pairs").strong());
                    for (a, kind, b, pts, areas, ag) in &r.closest {
                        let fm = *pts >= rakkan::fp::MIN_INLIERS && *areas >= rakkan::fp::MIN_CELLS;
                        ui.label(
                            RichText::new(format!("{a} ({kind}) vs {b}: {pts} points over {areas} areas, pictures agree {}", ag.map_or("—".into(), |v| format!("{:.0} %", v * 100.0)))).color(if fm {
                                AMBER
                            } else {
                                ui.visuals().text_color()
                            }),
                        );
                    }
                }
                for s in &r.skipped {
                    ui.label(RichText::new(format!("skipped {s}")).weak());
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Save report…").clicked() {
                        save = Some((report_name("scan"), scan_report(self.scan_dir.as_deref(), r)));
                    }
                    if ui.button("Copy the report").clicked() {
                        ui.ctx().copy_text(scan_report(self.scan_dir.as_deref(), r));
                    }
                });
            }
        }
        if let Some((name, text)) = save {
            self.save_and_say(&name, &text);
        }
    }

    fn library_tab(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Library", "Every photo framed with this data folder's registry, newest first.");
        if self.library.is_none() {
            let idx = self.framed_index();
            let reg = self.registry().ok();
            let mut items: Vec<LibraryItem> = reg
                .as_ref()
                .map(|r| r.all())
                .unwrap_or_default()
                .into_iter()
                .map(|entry| {
                    let current = reg.as_ref().map_or_else(|| Registry::empty_current(&entry.signed.record), |r| r.current(&entry.signed.record));
                    LibraryItem { file: idx.get(&entry.signed.record.id).cloned(), entry, texture: None, current }
                })
                .collect();
            items.sort_by(|a, b| b.entry.signed.record.framed_at.cmp(&a.entry.signed.record.framed_at));
            self.library_damaged = reg.as_ref().map_or(0, |r| r.count().saturating_sub(items.len()));
            self.library = Some(items);
        }
        if self.library_damaged > 0 {
            let n = self.library_damaged;
            ui.colored_label(
                egui::Color32::from_rgb(200, 120, 40),
                format!(
                    "{n} registry entr{} can't be read (damaged files). The photos framed with {} aren't listed: restore your latest backup on the Key & data tab to bring {} back.",
                    if n == 1 { "y" } else { "ies" },
                    if n == 1 { "it" } else { "them" },
                    if n == 1 { "it" } else { "them" }
                ),
            );
        }
        let ctx = ui.ctx().clone();
        let mut test = None;
        let mut save_change: Option<(Entry, Amendment)> = None;
        let mut open_change: Option<Change> = None;
        let mut cancel_change = false;
        let change = &mut self.change;
        let Some(items) = &mut self.library else { return };
        if items.is_empty() {
            ui.label(RichText::new("Nothing framed yet.").weak());
        }
        // cards in rows that fit the window (a wrapped layout can't measure a card before drawing
        // it, so it would run off the right edge)
        let card = 200.0;
        let step = card + 2.0 * ui.style().spacing.window_margin.leftf() + ui.style().spacing.item_spacing.x + 4.0;
        let cols = ((ui.available_width() + ui.style().spacing.item_spacing.x) / step).floor().max(1.0) as usize;
        for row in items.chunks_mut(cols) {
            ui.horizontal_top(|ui| {
                for it in row.iter_mut() {
                    let r = &it.entry.signed.record;
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(card);
                        ui.vertical(|ui| {
                            if it.texture.is_none() {
                                if let Some(g) = it.entry.thumbnail.as_ref().and_then(|t| t.to_gray()) {
                                    let img = ColorImage::from_gray([g.width as usize, g.height as usize], &g.data);
                                    it.texture = Some(ctx.load_texture(format!("lib-{}", r.id), img, TextureOptions::LINEAR));
                                }
                            }
                            show_thumb(ui, it.texture.as_ref(), card - 16.0);
                            let name = r.title.clone().unwrap_or_else(|| it.file.as_deref().map(file_name).unwrap_or_else(|| "untitled".into()));
                            ui.add(egui::Label::new(RichText::new(&name).strong()).truncate()).on_hover_text(&name);
                            ui.label(RichText::new(format!("{}  ·  {} × {}", r.framed_at.get(..10).unwrap_or(&r.framed_at), r.width, r.height)).weak());
                            let now = it.current.ai_training;
                            ui.label(format!("AI training: {}{}", now.describe().to_lowercase(), if now != r.ai_training { " (changed)" } else { "" }));
                            if let Some(c) = &it.current.details.caption {
                                ui.add(egui::Label::new(RichText::new(c).italics()).truncate()).on_hover_text(c);
                            }
                            let t = r.trust();
                            ui.label(
                                RichText::new(match &r.original {
                                    Some(o) => format!("Verified from {}", o.file_name),
                                    None => t.describe().to_string(),
                                })
                                .color(if t == rakkan::record::Trust::SelfDeclared { ui.visuals().weak_text_color() } else { GREEN }),
                            );
                            ui.label(RichText::new(&r.id).weak().monospace());
                            ui.horizontal_wrapped(|ui| {
                                if let Some(f) = &it.file {
                                    if ui.small_button("Show").clicked() {
                                        reveal(f);
                                    }
                                    if f.exists() && ui.small_button("Test copies").clicked() {
                                        test = Some(f.clone());
                                    }
                                }
                                if ui.small_button("Change…").on_hover_text("Change this photo's AI-training terms or caption. Every copy shows the change when verified.").clicked() {
                                    open_change = Some(Change { id: r.id.clone(), terms: it.current.ai_training, caption: it.current.details.caption.clone().unwrap_or_default() });
                                }
                            });
                            if let Some(ch) = change.as_mut().filter(|c| c.id == r.id) {
                                ui.separator();
                                ui.label(RichText::new("AI training").strong());
                                ui.radio_value(&mut ch.terms, AiTraining::NotAllowed, "Not allowed");
                                ui.radio_value(&mut ch.terms, AiTraining::Ask, "Ask me first");
                                ui.radio_value(&mut ch.terms, AiTraining::Allowed, "Allowed");
                                ui.add(egui::TextEdit::multiline(&mut ch.caption).hint_text("caption").desired_rows(2).desired_width(card - 16.0));
                                ui.horizontal(|ui| {
                                    if ui.button("Save").clicked() {
                                        let mut details = it.current.details.clone();
                                        let caption = Some(ch.caption.trim().to_string()).filter(|c| !c.is_empty());
                                        let a = Amendment {
                                            ai_training: (ch.terms != it.current.ai_training).then_some(ch.terms),
                                            details: (caption != details.caption).then(|| {
                                                details.caption = caption;
                                                details
                                            }),
                                            ..Default::default()
                                        };
                                        save_change = Some((it.entry.clone(), a));
                                    }
                                    if ui.button("Cancel").clicked() {
                                        cancel_change = true;
                                    }
                                });
                            }
                        });
                    });
                }
            });
        }
        if let Some(t) = test {
            self.test_input = Some(t);
            self.tab = Tab::Test;
        }
        if open_change.is_some() {
            self.change = open_change;
        }
        if cancel_change {
            self.change = None;
        }
        if let Some((entry, a)) = save_change {
            let r = match (&self.key, self.registry()) {
                (Ok(k), Ok(reg)) => reg.amend(k, &entry, a),
                (Err(_), _) => Err("no signing key".into()),
                (_, Err(e)) => Err(e),
            };
            match r {
                Ok(s) => {
                    self.change = None;
                    self.forget_registry();
                    self.sync_status = None;
                    self.say(format!("Saved change {} to record {}. Verify shows it for every copy of the photo.", s.data.number, entry.signed.record.id), false);
                    self.auto_backup();
                }
                Err(e) => self.say(e, true),
            }
        }
    }

    fn key_tab(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Key & data", "Your signing key proves the photos you frame are yours. Rakkan keeps it, and the registry of your framed photos, in the data folder.");
        match &self.key {
            Ok(k) => {
                let k_public = k.public.clone();
                if self.profile.is_none() {
                    let p = self.registry().ok().and_then(|r| r.latest_profile(&k.public)).unwrap_or_else(|| Profile::from_key(k));
                    let socials = p.socials.join(", ");
                    self.profile = Some((p, socials));
                }
                let mut save = false;
                if let Some((p, socials)) = &mut self.profile {
                    ui.label(RichText::new("Your details").strong());
                    ui.label(RichText::new("Shown with every photo you frame, the ones already framed too: Verify always shows your latest details. Everything here is public.").weak());
                    egui::Grid::new("profile").num_columns(2).min_col_width(96.0).spacing([16.0, 8.0]).show(ui, |ui| {
                        ui.label("Name");
                        ui.add(egui::TextEdit::singleline(&mut p.name).desired_width(320.0));
                        ui.end_row();
                        ui.label("Contact");
                        ui.add(egui::TextEdit::singleline(&mut p.contact).hint_text("email or website, for licensing requests").desired_width(320.0));
                        ui.end_row();
                        ui.label("Website");
                        ui.add(egui::TextEdit::singleline(opt_text(&mut p.website)).hint_text("optional").desired_width(320.0));
                        ui.end_row();
                        ui.label("Social");
                        ui.add(egui::TextEdit::singleline(socials).hint_text("optional, separated by commas: @me on Instagram, …").desired_width(320.0));
                        ui.end_row();
                        ui.label("Default licence");
                        ui.add(egui::TextEdit::singleline(opt_text(&mut p.licence)).hint_text("e.g. All rights reserved, CC BY-NC 4.0, Licensing: contact me").desired_width(320.0));
                        ui.end_row();
                        ui.label("Copyright");
                        ui.add(egui::TextEdit::singleline(opt_text(&mut p.copyright)).hint_text("e.g. © 2026 Your Name").desired_width(320.0));
                        ui.end_row();
                        ui.label("Your fields");
                        ui.vertical(|ui| fields_editor(ui, "profile-fields", &mut p.fields, "e.g. agency", "e.g. prints at …"));
                        ui.end_row();
                    });
                    p.socials = socials.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                    privacy_notes(ui, profile_warnings(p), "Everything here is public and shown with every photo you frame.");
                    ui.horizontal(|ui| {
                        save = ui.button(RichText::new("Save my details").strong()).clicked();
                        if p.version > 0 {
                            ui.label(RichText::new(format!("version {}, saved {}", p.version, p.updated_at.get(..10).unwrap_or(&p.updated_at))).weak());
                        }
                    });
                }
                if save {
                    let r = match (self.registry(), &self.key, &self.profile) {
                        (Ok(reg), Ok(k), Some((p, _))) => reg.update_profile(k, p.clone()),
                        (Err(e), _, _) => Err(e),
                        _ => Err("no signing key".into()),
                    };
                    match r {
                        Ok(s) => {
                            let v = s.data.version;
                            let socials = s.data.socials.join(", ");
                            self.profile = Some((s.data, socials));
                            self.say(format!("Saved your details (version {v}). Verify shows them for every photo you framed."), false);
                            self.auto_backup();
                        }
                        Err(e) => self.say(e, true),
                    }
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label("Public key");
                    ui.label(RichText::new(&k_public).monospace());
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Back the key up somewhere safe (a USB stick, a password manager). Without it you can't prove these photos are yours on a new computer, and anyone who gets a copy can sign photos as you.").color(AMBER));
                ui.horizontal(|ui| {
                    if ui.button("Back up my key…").clicked() {
                        if let Some(dest) = rfd::FileDialog::new().set_file_name(KEY_FILE).save_file() {
                            // the whole key, even when it is kept in the password store
                            match KeyFile::load(&self.key_path()).and_then(|k| k.plain().save(&dest)) {
                                Ok(_) => self.say(format!("Key backed up to {}.", dest.display()), false),
                                Err(e) => self.say(format!("Couldn't back up the key: {e}"), true),
                            }
                        }
                    }

                    if !self.confirm_new_key && ui.button("Move to a new key…").on_hover_text("If your key may have been copied: hand every photo you framed to a new key").clicked() {
                        self.confirm_new_key = true;
                    }
                });
                self.store_controls(ui);
                if self.confirm_new_key {
                    ui.label(RichText::new("This makes a new key and hands every photo framed with the current one to it. The old key can then no longer change anything. Use it if your key may have been copied. Back up the new key afterwards.").color(AMBER));
                    ui.horizontal(|ui| {
                        if ui.button(RichText::new("Yes, make a new key").strong()).clicked() {
                            self.confirm_new_key = false;
                            match self.move_to_new_key() {
                                Ok(backup) => self.say(format!("Moved to a new key. Back it up now. The old key is kept as {} (it signed the hand-over).", file_name(&backup)), false),
                                Err(e) => self.say(e, true),
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            self.confirm_new_key = false;
                        }
                    });
                }
                ui.add_space(12.0);
                self.recovery_section(ui);
                ui.add_space(12.0);
                self.public_registry_section(ui);
            }
            Err(_) => {
                ui.label(RichText::new("No signing key yet. Create one, or import the key you made with the command-line tool.").strong());
                egui::Grid::new("newkey").num_columns(2).min_col_width(96.0).spacing([16.0, 8.0]).show(ui, |ui| {
                    ui.label("Your name");
                    ui.add(egui::TextEdit::singleline(&mut self.key_name).hint_text("as it should appear on your photos").desired_width(320.0));
                    ui.end_row();
                    ui.label("Contact");
                    ui.add(egui::TextEdit::singleline(&mut self.key_contact).hint_text("email or website, for licensing requests").desired_width(320.0));
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Create my key").strong()).clicked() {
                        match ops::create_key(&self.key_path(), &self.key_name, &self.key_contact) {
                            Ok(_) => {
                                self.reload_key();
                                self.say("Key created. Back it up now (button below).", false);
                            }
                            Err(e) => self.say(e, true),
                        }
                    }
                    if ui.button("Import a key…").clicked() {
                        if let Some(src) = rfd::FileDialog::new().add_filter("Rakkan key", &["json"]).pick_file() {
                            let r = KeyFile::load(&src)
                                .and_then(|_| std::fs::create_dir_all(&self.data_dir).map_err(|e| e.to_string()))
                                .and_then(|_| std::fs::copy(&src, self.key_path()).map_err(|e| e.to_string()));
                            match r {
                                Ok(_) => {
                                    self.reload_key();
                                    self.say("Key imported.", false);
                                }
                                Err(e) => self.say(e, true),
                            }
                        }
                    }
                });
                ui.add_space(12.0);
                self.restore_section(ui);
            }
        }
        ui.add_space(16.0);
        ui.separator();
        ui.label(RichText::new("Data folder").strong());
        ui.horizontal(|ui| {
            path_label(ui, &self.data_dir.display().to_string());
            if ui.button("Open").clicked() {
                let _ = std::fs::create_dir_all(&self.data_dir);
                reveal(&self.data_dir);
            }
            if ui.button("Use another folder…").clicked() {
                if let Some(d) = rfd::FileDialog::new().pick_folder() {
                    self.settings.data_dir = Some(d.clone());
                    self.settings.save();
                    self.data_dir = d;
                    self.reload_key();
                    self.forget_registry();
                    self.sync_status = None;
                    self.say("Switched data folder.", false);
                }
            }
        });
        let n = self.registry().map(|r| r.count()).unwrap_or(0);
        ui.label(format!("{n} framed photo{} registered here.", if n == 1 { "" } else { "s" }));
        ui.add_space(6.0);
        ui.label(RichText::new("The command-line tool can share it:").weak());
        let cmd = format!("rakkan export IN OUT --terms no --key \"{}\" --registry \"{}\"", self.key_path().display(), self.data_dir.join(REGISTRY_DIR).display());
        ui.add(egui::Label::new(RichText::new(&cmd).monospace()).wrap());
        if ui.small_button("Copy the command").clicked() {
            ui.ctx().copy_text(cmd.clone());
        }
    }

    /// The public registry (#8, preview): send the signed records there and keep the receipts.
    fn public_registry_section(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.label(RichText::new("Public registry (preview)").strong());
        ui.label(
            RichText::new(
                "Sends your signed records (never your photos or secret-mark keys) to a public registry. Each comes back with a receipt from its ledger: proof the record existed, unchanged, by then, which anyone can check without trusting the registry.",
            )
            .weak(),
        );
        if self.registry_url.is_empty() {
            self.registry_url = self.settings.registry_url.clone().unwrap_or_default();
        }
        let reg = self.registry();
        ui.horizontal_wrapped(|ui| {
            ui.label("Registry address");
            ui.add(egui::TextEdit::singleline(&mut self.registry_url).hint_text("https://…").desired_width(300.0));
            let busy = self.syncing.is_some();
            if ui.add_enabled(!busy && !self.registry_url.trim().is_empty(), egui::Button::new(if busy { "Syncing…" } else { "Sync now" })).clicked()
                && let Ok(reg) = reg.as_ref().map(|r| Registry::open(&r.dir))
            {
                let url = self.registry_url.trim().to_string();
                self.settings.registry_url = Some(url.clone());
                self.settings.save();
                let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
                let out = slot.clone();
                std::thread::spawn(move || {
                    let r = match reg {
                        Ok(reg) => rakkan::sync::sync(&reg, &url).map(|r| {
                            let mut m = format!("Synced: {} new record(s) and changes logged, {} already there. The ledger holds {}.", r.logged, r.already, r.tree_size);
                            if !r.refused.is_empty() {
                                m += &format!(" Refused: {}", r.refused.iter().map(|(i, w)| format!("{i} ({w})")).collect::<Vec<_>>().join("; "));
                            }
                            m
                        }),
                        Err(e) => Err(e),
                    };
                    *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(r);
                });
                self.syncing = Some(slot);
            }
        });
        if let Some(slot) = &self.syncing {
            let done = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
            match done {
                Some(Ok(m)) => {
                    self.syncing = None;
                    self.sync_status = None;
                    self.say(m, false);
                }
                Some(Err(e)) => {
                    self.syncing = None;
                    self.say(e, true);
                }
                None => ui.ctx().request_repaint_after(Duration::from_millis(200)),
            }
        }
        if let Ok(reg) = &reg
            && let Some(p) = rakkan::sync::pinned(reg)
        {
            let (kept, total) = *self.sync_status.get_or_insert_with(|| {
                let items = reg.signed_items();
                (items.iter().filter(|i| reg.receipt_for(i).is_some()).count(), items.len())
            });
            ui.label(RichText::new(format!("{kept} of {total} signed item(s) have a ledger receipt from {} (log key {}…).", p.url, p.log_key.get(..16).unwrap_or(""))).weak());
        }
    }

    /// The password store (#9, #33): move the key there under a name, say where it is, check it.
    fn store_controls(&mut self, ui: &mut egui::Ui) {
        let Some(store) = rakkan::record::os_store() else { return };
        let Ok(k) = &self.key else { return };
        let where_ = if cfg!(target_os = "macos") { "Keychain Access → login" } else { "Credential Manager → Windows Credentials" };
        if self.store_account.is_empty() {
            self.store_account = k.store_account.clone().unwrap_or_else(|| k.default_store_account());
        }
        if k.store.is_none() {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Keep it in {} as", store.name()));
                ui.add(egui::TextEdit::singleline(&mut self.store_account).desired_width(240.0));
                if ui.button(format!("Keep my key in {}", store.name())).on_hover_text("Safer than a file: other apps and anyone browsing your files can't read it there").clicked() {
                    match KeyFile::move_to_store(&self.key_path(), store.as_ref(), Some(&self.store_account)) {
                        Ok((service, account)) => {
                            self.reload_key();
                            self.say(format!("Your key is now in {where_}: \u{201c}{service}\u{201d}, account \u{201c}{account}\u{201d}. The file in the data folder no longer holds it."), false);
                        }
                        Err(e) => self.say(e, true),
                    }
                }
            });
            return;
        }
        let (service, account) = k.store_names();
        ui.label(RichText::new(format!("Your key is kept in {where_}, as \u{201c}{service}\u{201d} (account \u{201c}{account}\u{201d}).")).color(GREEN));
        if cfg!(target_os = "macos") {
            ui.label(RichText::new("Look for it in Keychain Access (search Spotlight for it): the Passwords app doesn't list app passwords.").weak());
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Check it's there").clicked() {
                match KeyFile::check_store(&self.key_path(), store.as_ref()) {
                    Ok((s, a)) => self.say(format!("Found your key in {where_}: \u{201c}{s}\u{201d}, account \u{201c}{a}\u{201d}."), false),
                    Err(e) => self.say(e, true),
                }
            }
            ui.add(egui::TextEdit::singleline(&mut self.store_account).desired_width(240.0));
            if ui.button("Rename").on_hover_text("Give the key's entry a new account name").clicked() {
                match KeyFile::rename_in_store(&self.key_path(), store.as_ref(), &self.store_account) {
                    Ok((s, a)) => {
                        self.reload_key();
                        self.say(format!("Renamed: {where_} → \u{201c}{s}\u{201d}, account \u{201c}{a}\u{201d}."), false);
                    }
                    Err(e) => self.say(e, true),
                }
            }
        });
    }

    /// Recovery words and backups (#9), on the Key & data tab once there is a key.
    fn recovery_section(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.label(RichText::new("Recovery words and backups").strong());
        let has_words = self.key.as_ref().is_ok_and(|k| k.recovery_public.is_some());
        if let Some(ws) = &mut self.words_setup {
            let mut done = None;
            let mut cancel = false;
            if !ws.confirming {
                ui.label(RichText::new("Your recovery words. Save them in your password manager now: Rakkan shows them only once and never stores them. With them you can get your key, your registry and your photos' secret marks back on a new computer, or stop a stolen key.").color(AMBER));
                egui::Grid::new("words").num_columns(4).min_col_width(150.0).spacing([24.0, 8.0]).show(ui, |ui| {
                    for (i, w) in ws.text.split(' ').enumerate() {
                        ui.add(egui::Label::new(RichText::new(format!("{:>2}. {w}", i + 1)).monospace().size(15.0)).extend());
                        if i % 4 == 3 {
                            ui.end_row();
                        }
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("Copy the words").clicked() {
                        ui.ctx().copy_text(ws.text.clone());
                    }
                    if ui.button(RichText::new("I've saved them").strong()).clicked() {
                        ws.confirming = true;
                        ui.ctx().copy_text(String::new());
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            } else {
                ui.label("To check you saved them, type these words from your password manager:");
                let words: Vec<&str> = ws.text.split(' ').collect();
                egui::Grid::new("confirm-words").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                    for (k, i) in ws.ask.iter().enumerate() {
                        ui.label(format!("Word {}", i + 1));
                        ui.add(egui::TextEdit::singleline(&mut ws.answers[k]).desired_width(160.0));
                        ui.end_row();
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Check").strong()).clicked() {
                        let ok = ws.ask.iter().zip(&ws.answers).all(|(i, a)| words.get(*i).is_some_and(|w| a.trim().eq_ignore_ascii_case(w)));
                        done = Some(ok);
                    }
                    if ui.button("Show the words again").clicked() {
                        ws.confirming = false;
                    }
                });
            }
            if cancel {
                self.words_setup = None;
            } else if let Some(ok) = done {
                if !ok {
                    self.pop("Those words don't match", "One or more of the words you typed isn't what Rakkan showed you. Check the words in your password manager (spelling and order), or choose \u{201c}Show the words again\u{201d} and save them again. Nothing has been set up yet.", true);
                } else if let Some(ws) = self.words_setup.take() {
                    let r = self.registry().and_then(|reg| recovery::set_up_with(&self.key_path(), &reg, &ws.words));
                    match r {
                        Ok(()) => {
                            self.reload_key();
                            let dir = self.backup_dir();
                            self.pop("Recovery words set up", format!("Keep your 24 words in your password manager: they're the only way to restore your key, your registry and your photos' secret marks on a new computer, or to stop a stolen key. Rakkan never stores them.\n\nRakkan now backs up automatically, encrypted, to:\n{}", dir.display()), false);
                            self.auto_backup();
                        }
                        Err(e) => self.pop("Recovery words not set up", e, true),
                    }
                }
            }
            return;
        }
        if !has_words {
            ui.label(RichText::new("Make your recovery words: 24 words to keep in your password manager. If this computer is lost or your key is stolen, they bring back your key, your registry and your photos' secret marks, and stop the old key. Rakkan also starts backing up automatically.").color(AMBER));
            if ui.button(RichText::new("Make my recovery words").strong()).clicked() {
                let words = Recovery::generate();
                match words.words() {
                    Ok(text) => {
                        let mut ask = [0usize; 3];
                        let mut pick = rand_core::RngCore::next_u32(&mut rand_core::OsRng) as usize;
                        for (k, a) in ask.iter_mut().enumerate() {
                            *a = (pick % 8) + k * 8;
                            pick /= 8;
                        }
                        self.words_setup = Some(WordsSetup { words, text, confirming: false, ask, answers: Default::default() });
                    }
                    Err(e) => self.say(e, true),
                }
            }
            return;
        }
        ui.label(RichText::new("✔ Recovery words set up").color(GREEN));
        ui.horizontal_wrapped(|ui| {
            let mut on = !self.settings.backups_off;
            if ui.checkbox(&mut on, "Back up automatically to").changed() {
                self.settings.backups_off = !on;
                self.settings.save();
            }
            path_label(ui, &self.backup_dir().display().to_string());
            if ui.button("Change…").clicked() {
                if let Some(d) = rfd::FileDialog::new().pick_folder() {
                    self.settings.backup_dir = Some(d);
                    self.settings.save();
                }
            }
            if ui.button("Back up now").clicked() {
                let off = self.settings.backups_off;
                self.settings.backups_off = false;
                self.auto_backup();
                self.settings.backups_off = off;
                if let Some(t) = &self.last_backup {
                    self.say(format!("Backed up at {t}."), false);
                }
            }
        });
        let last = self
            .last_backup
            .clone()
            .map(|t| format!("last backup today at {t}"))
            .or_else(|| recovery::latest_backup(&self.backup_dir()).and_then(|p| p.file_name().map(|n| n.to_string_lossy().replace("rakkan-backup-", "last backup ").replace(".fbk", ""))));
        ui.label(RichText::new(last.unwrap_or_else(|| "no backup yet".into()) + ". Backups are encrypted: only your recovery words open them, so a cloud folder is a good place.").weak());
        egui::CollapsingHeader::new("Lost or stolen key?").id_salt("revoke").show(ui, |ui| {
            ui.label("If your key may have been copied (a stolen laptop, say), stop it here: your recovery words make a new key that takes over every photo, and anything the old key signs after the date you give is ignored.");
            ui.add(egui::TextEdit::multiline(&mut self.revoke_words).hint_text("your 24 recovery words").desired_rows(2).desired_width(480.0));
            ui.horizontal(|ui| {
                ui.label("Stop the old key from");
                ui.add(egui::TextEdit::singleline(&mut self.revoke_from).hint_text("now, or e.g. 2026-10-28 14:00").desired_width(200.0));
            });
            if ui.button(RichText::new("Stop the old key and make a new one").strong()).clicked() {
                let r = Recovery::from_words(&self.revoke_words).and_then(|w| {
                    let from = parse_when(&self.revoke_from)?;
                    let reg = self.registry()?;
                    recovery::revoke_and_replace(&w, &self.key_path(), &reg, &from)
                });
                match r {
                    Ok((_, kept)) => {
                        self.revoke_words.clear();
                        self.reload_key();
                        self.forget_registry();
 self.sync_status = None;
                        self.pop("Old key stopped", format!("A new key now holds all your photos, and anything the old key signs after the time you gave is ignored. Back up the new key (Back up my key…), and keep your recovery words: they still apply.\n\nThe old key file is kept as {}.", file_name(&kept)), false);
                        self.auto_backup();
                    }
                    Err(e) => self.pop("The old key wasn't stopped", e, true),
                }
            }
        });
    }

    /// Restoring on a new computer from the recovery words (#9), when there is no key yet.
    fn restore_section(&mut self, ui: &mut egui::Ui) {
        ui.separator();
        ui.label(RichText::new("New computer? Restore from your recovery words").strong());
        ui.add(egui::TextEdit::multiline(&mut self.restore_words).hint_text("your 24 recovery words").desired_rows(2).desired_width(480.0));
        if self.restore_file.is_none() {
            self.restore_file = recovery::latest_backup(&self.backup_dir());
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Backup:");
            match &self.restore_file {
                Some(f) => path_label(ui, &f.display().to_string()),
                None => {
                    ui.label(RichText::new("none found").weak());
                }
            }
            if ui.button("Choose a backup…").clicked() {
                if let Some(f) = rfd::FileDialog::new().add_filter("Rakkan backup", &["fbk"]).set_directory(self.backup_dir()).pick_file() {
                    self.restore_file = Some(f);
                }
            }
        });
        ui.horizontal(|ui| {
            let can = self.restore_file.is_some();
            if ui.add_enabled(can, egui::Button::new(RichText::new("Restore").strong())).clicked() {
                let r = Recovery::from_words(&self.restore_words).and_then(|w| {
                    let file = self.restore_file.clone().ok_or("choose a backup")?;
                    recovery::restore(&w, &file, &self.key_path(), &self.data_dir.join(REGISTRY_DIR))
                });
                match r {
                    Ok(r) => {
                        self.restore_words.clear();
                        self.reload_key();
                        self.forget_registry();
 self.sync_status = None;
                        self.pop("Restored", format!("Your key and {} registry files are back, from the backup made {}. Your Library and your photos' secret marks are available again.", r.files, r.made_at.get(..16).unwrap_or(&r.made_at).replacen('T', " ", 1)), false);
                    }
                    Err(e) => self.pop("Not restored", e, true),
                }
            }
            if ui
                .button("No backup: start over with my words")
                .on_hover_text("A new key takes over every photo of your old key. Your registry starts empty here; photos framed before still verify from their own metadata.")
                .clicked()
            {
                let r = Recovery::from_words(&self.restore_words).and_then(|w| {
                    let reg = self.registry()?;
                    let now = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
                    recovery::start_over(&w, &self.key_name, &self.key_contact, &self.key_path(), &reg, &now)
                });
                match r {
                    Ok(_) => {
                        self.restore_words.clear();
                        self.reload_key();
                        self.pop("A new key holds your photos", "Your recovery words made a new key that takes over every photo of your old one. The registry here starts empty; photos framed before still verify from their own metadata, and their secret marks still check. Fill in your details on this tab, then back up.", false);
                        self.auto_backup();
                    }
                    Err(e) => self.pop("Couldn't start over", e, true),
                }
            }
        });
    }

    /// Make a new key, hand every photo framed with the current one to it (#30), and keep the old
    /// key beside it. Returns where the old key was kept.
    fn move_to_new_key(&mut self) -> Result<PathBuf, String> {
        let old = KeyFile::load(&self.key_path())?;
        let reg = self.registry()?;
        let profile = reg.latest_profile(&old.public).unwrap_or_else(|| Profile::from_key(&old));
        let mut new = KeyFile::generate(&profile.name, &profile.contact);
        // the same recovery words still apply, and the key is kept where the old one was
        new.recovery_public = old.recovery_public.clone();
        new.mark_key = old.mark_key.clone();
        new.backup_key = old.backup_key.clone();
        let backup = self.data_dir.join(format!("rakkan-key-before-{}.json", chrono::Local::now().format("%Y-%m-%d-%H%M%S")));
        std::fs::copy(self.key_path(), &backup).map_err(|e| format!("couldn't keep the old key: {e}"))?;
        let tmp = self.data_dir.join("rakkan-key-new.json");
        new.plain().save(&tmp)?;
        reg.hand_over(&old, &new.public)?;
        reg.update_profile(&new, profile)?;
        new.store = old.store.clone();
        new.save(&self.key_path())?;
        let _ = std::fs::remove_file(&tmp);
        self.reload_key();
        self.profile = None;
        self.forget_registry();
        self.sync_status = None;
        Ok(backup)
    }

    /// RAKKAN_SCREENSHOT: once the window has settled and any job finished, save a screenshot
    /// and quit.
    fn screenshot_hook(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot.clone() else { return };
        let shot = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = shot {
            let px: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
            if let Some(buf) = image::RgbaImage::from_raw(img.size[0] as u32, img.size[1] as u32, px) {
                let _ = buf.save(&path);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if !self.shot_requested && self.job.is_none() && self.adding.is_none() && self.started.elapsed() > Duration::from_millis(1500) {
            self.shot_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}
