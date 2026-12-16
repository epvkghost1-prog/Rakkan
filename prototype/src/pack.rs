//! #42: the evidence pack. One PDF that shows a platform or a lawyer why a copy found online is
//! the photographer's: the registered photo beside the copy with the fingerprint match drawn
//! between them, the watermark and secret-mark readings, the signed record, Content
//! Credentials, the ledger receipt and Bitcoin date, and a page on how anyone can check each
//! item again. The signed record, the ledger receipt and the full Verify report travel inside
//! the PDF as attachments.
//!
//! Never includes the original or the secret-mark seed. The registered photo is shown from the
//! registry's 160-pixel grey thumbnail, or from a framed copy the photographer passes (checked
//! to carry this photo's signed record, so it is a published export, not the original).

use crate::fp;
use crate::ledger::Item;
use crate::ops::{self, Outcome, Verification};
use crate::record::{self, Registry, SignedRecord};
use image::{RgbImage, imageops::FilterType};
use pdf_writer::{Content, Filter, Finish, Name, Pdf, Rect, Ref, Str, TextStr};
use std::path::Path;

/// A finished evidence pack.
pub struct Pack {
    pub pdf: Vec<u8>,
    /// What Verify found: the pack is built from it.
    pub verification: Verification,
    /// Things the photographer should know about the pack (shown by the app and the CLI).
    pub notes: Vec<String>,
}

/// Most match lines drawn: more turn the picture into a smear.
const MAX_LINES: usize = 60;

/// Checks a record's Bitcoin date online: (block height, Unix time), or `None` while unconfirmed.
pub type DateCheck<'a> = &'a dyn Fn(&SignedRecord) -> Result<Option<(u64, u64)>, String>;

/// Make the evidence pack for `copy`. `framed`: the photographer's framed copy, to show instead
/// of the registry thumbnail. `date`: how to check the record's Bitcoin date, when the pack
/// should include it (a failed check becomes a note, not a failed pack).
pub fn build(copy: &Path, reg: &Registry, framed: Option<&Path>, date: Option<DateCheck>) -> Result<Pack, String> {
    let v = ops::verify(copy, reg)?;
    if v.raw.is_some() {
        return Err("an evidence pack is for a copy found elsewhere; this is a raw file (check it with Verify)".into());
    }
    let Outcome::Framed { signed, how } = &v.outcome else {
        return Err(format!("no evidence pack: {}", v.headline()));
    };
    let r = &signed.record;
    let id = u64::from_str_radix(&r.id, 16).map_err(|_| format!("record ID {} isn't 16 hex digits", r.id))?;
    let entry = reg.get(id).ok_or(format!("record {} isn't in this registry", r.id))?;
    let mut notes = Vec::new();
    let bitcoin = match date.map(|check| check(signed)) {
        Some(Ok(d)) => d,
        Some(Err(e)) => {
            notes.push(format!("couldn't check the Bitcoin date ({e}), so the pack leaves it out"));
            None
        }
        None => None,
    };

    // the two pictures
    let copy_img = ops::load(copy)?;
    let (left, left_label) = match framed {
        Some(p) => {
            let bytes = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
            match record::extract_record(&bytes) {
                Some(s) if s.record.id == r.id && s.verify().is_ok() => {}
                Some(s) => return Err(format!("{} carries record {}, not {}", p.display(), s.record.id, r.id)),
                None => return Err(format!("{} carries no signed record: pass the framed copy you published, never the original", p.display())),
            }
            (ops::load(p)?, "Your framed photo".to_string())
        }
        None => {
            let thumb = entry.thumbnail.as_ref().and_then(|t| t.to_gray()).ok_or("this registry entry has no thumbnail: pass your framed copy with --framed")?;
            notes.push("the registered photo is shown from the registry's small grey thumbnail; pass your framed copy for a clearer picture".into());
            let rgb = RgbImage::from_fn(thumb.width, thumb.height, |x, y| {
                let g = thumb.data.get((y * thumb.width + x) as usize).copied().unwrap_or(0);
                image::Rgb([g, g, g])
            });
            (rgb, format!("Registered thumbnail ({} px, grey)", fp::THUMB))
        }
    };

    // the agreeing points, recomputed as Verify found them
    let mut lines = Vec::new();
    let mut drawn_of = 0;
    if let Some((_, _, mirrored, _)) = v.fingerprint {
        let src = if mirrored { crate::attacks::mirror(&copy_img) } else { copy_img.clone() };
        let a = fp::fingerprint(&src);
        let b = entry.fingerprint.to_fp();
        let (_, pairs) = fp::compare_pairs(&a, &b);
        drawn_of = pairs.len();
        let step = pairs.len().div_ceil(MAX_LINES).max(1);
        for ((cx, cy), (rx, ry)) in pairs.into_iter().step_by(step) {
            let cx = if mirrored { a.width as f64 - cx } else { cx };
            // fractions of each picture
            lines.push(((rx / b.width.max(1) as f64, ry / b.height.max(1) as f64), (cx / a.width.max(1) as f64, cy / a.height.max(1) as f64)));
        }
    }

    // the ledger receipt and a saved Bitcoin stamp proof, to attach
    let item = Item::Record(signed.clone());
    let receipt = reg.receipt_for(&item);
    let stamp = std::fs::read(reg.dir.join("stamps").join(format!("{}.json", hex::encode(item.leaf_hash())))).ok();
    let registry_url = std::fs::read_to_string(reg.dir.join("public-registry.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|j| j.get("url").and_then(|u| u.as_str()).map(str::to_string));

    let mut doc = Doc::new();
    let made = chrono::Local::now().format("%-d %B %Y, %H:%M %Z").to_string();

    // page 1: the match
    doc.title("Evidence of ownership");
    doc.small(&format!("Made with Rakkan on {made}. Record {}.", r.id));
    doc.gap(6.0);
    doc.heading(&v.headline());
    doc.para(&format!("The copy checked: {}. Found by {how}.", copy.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
    doc.gap(4.0);
    doc.pictures(&left, &left_label, &copy_img, "The copy checked", &lines);
    if !lines.is_empty() {
        doc.small(&format!(
            "Each line joins a distinctive point in the registered photo to the same point in the copy{}.",
            if lines.len() < drawn_of { format!(" ({} of the {drawn_of} agreeing points are drawn)", lines.len()) } else { String::new() }
        ));
    }
    doc.gap(6.0);
    doc.heading("What matched");
    if let Some((pts, cells, mirrored, agreement)) = v.fingerprint {
        doc.row("Fingerprint", &format!("{pts} distinctive points agree, spread over {cells} of 64 areas of the picture{}", if mirrored { " (the copy is mirrored)" } else { "" }));
        if let Some(a) = agreement {
            doc.row("Picture agreement", &format!("{:.0} % (the same photo scores above {:.0} %; unrelated photos almost always below 25 %)", a * 100.0, fp::AGREE_MIN * 100.0));
        }
    }
    if let Some((bits, mirrored, agreement)) = v.layout {
        doc.row("Layout", &format!("matches ({bits} of 63 bits apart{}); pictures agree {:.0} %", if mirrored { ", mirrored" } else { "" }, agreement * 100.0));
    }
    match (v.watermark, v.straightened) {
        (Some((wid, z, angle)), _) if v.watermark_in_registry => doc.row("Watermark", &format!("reads ID {wid:016x}, this photo's (strength {z:.1}, turned {angle:.1}°)")),
        (_, Some(sid)) if format!("{sid:016x}") == r.id => doc.row("Watermark", &format!("reads ID {sid:016x}, this photo's, once the copy is straightened")),
        _ => doc.row("Watermark", "not readable in this copy (it may have been heavily changed)"),
    }
    match v.secret {
        Some(z) if z >= ops::SECRET_FOUND => doc.row("Secret mark", &format!("present (score {z:.1}; 6 or more is a find). Only the photographer's key can find it.")),
        Some(z) => doc.row("Secret mark", &format!("not found (score {z:.1}; 6 or more is a find)")),
        None => {}
    }
    if v.pixels_identical {
        doc.row("Pixels", "identical to the framed photo");
    }
    let likeness_only = v.fingerprint.is_none() && v.layout.is_some() && !v.secret.is_some_and(|z| z >= ops::SECRET_FOUND);
    if likeness_only || !v.warnings.is_empty() {
        doc.gap(4.0);
        doc.heading("Please note");
        if likeness_only {
            doc.para("This copy was found by its likeness alone: no watermark, feature points or secret mark survived in it. Compare the two pictures by eye before relying on it.");
        }
        for w in &v.warnings {
            doc.para(&format!("- {w}"));
        }
    }

    // page 2: the record
    doc.page_break();
    doc.heading("The signed record");
    doc.para("Signed with the photographer's key when the photo was framed. Changing any word breaks the signature.");
    doc.gap(4.0);
    doc.row("Photographer", &r.photographer);
    doc.row("Contact", &r.contact);
    if let Some(t) = &r.title {
        doc.row("Title", t);
    }
    doc.row("Framed", &r.framed_at);
    doc.row("AI training", r.ai_training.describe());
    doc.row("Trust", r.trust().describe());
    if let Some(c) = &r.capture {
        doc.row("Capture", &c.describe());
    }
    for (k, val) in r.details.as_ref().map(|d| d.lines()).unwrap_or_default() {
        doc.row(&k, &val);
    }
    if let Some(o) = &r.original {
        doc.row("Original", &o.describe());
        doc.row_mono("Original SHA-256", &o.sha256);
    }
    doc.row_mono("Record ID", &r.id);
    doc.row(
        "Signature",
        match signed.verify() {
            Ok(()) => "valid",
            Err(_) => "DOES NOT CHECK OUT",
        },
    );
    doc.row_mono("Public key", &r.public_key);
    if let Some(c) = &v.current {
        let now = ops::current_text(r, c);
        if !now.is_empty() {
            doc.gap(4.0);
            doc.heading("Since framing");
            for l in now.lines().filter(|l| l.contains('│')) {
                let l = l.split_once('│').map_or(l, |(_, b)| b).trim();
                let (k, val) = l.split_once(char::is_whitespace).unwrap_or((l, ""));
                doc.row(k, val.trim());
            }
        }
    }
    doc.gap(6.0);
    doc.heading("Content Credentials");
    match &v.credentials {
        Some(c) => doc.para(&format!("The copy carries Content Credentials (C2PA): {}", c.describe())),
        None => doc.para("The copy carries none (most platforms strip them). This doesn't weaken the findings above."),
    }
    doc.gap(6.0);
    doc.heading("Public ledger");
    match (&v.ledger, &receipt) {
        (Some((i, n, t)), _) => doc.para(&format!(
            "The record is item {} of {} in the public ledger{}, under a tree head signed {t}. The receipt checks out: the record hashes to its leaf and the proof leads to the signed root.",
            i + 1,
            n,
            registry_url.as_deref().map_or(String::new(), |u| format!(" at {u}"))
        )),
        (None, Some(_)) => doc.para("A ledger receipt is kept, but it didn't check out against the pinned ledger key. Sync again before relying on it."),
        (None, None) => doc.para("Not in the public ledger yet. Once the record is synced, a new pack shows its receipt and, a day later, its Bitcoin date."),
    }
    doc.gap(3.0);
    match bitcoin {
        Some((height, time)) => {
            let when = chrono::DateTime::from_timestamp(time as i64, 0).map(|t| t.format("%-d %B %Y, %H:%M UTC").to_string()).unwrap_or_default();
            doc.para(&format!("Bitcoin date: the record existed by Bitcoin block {height} ({when}). Nobody, including Rakkan, can change that date afterwards."));
        }
        None if stamp.is_some() => doc.para("A Bitcoin stamp proof is attached (checked when it was saved). Check it again with: rakkan receipt ID --bitcoin"),
        None if receipt.is_some() => doc.para("No Bitcoin date in this pack: stamps confirm about a day after syncing, and need a connection to check."),
        None => {}
    }

    // page 3: how to check
    doc.page_break();
    doc.heading("How anyone can check this");
    doc.para("Nothing here needs to be taken on trust. Each finding can be checked again independently:");
    doc.gap(2.0);
    let rid = &r.id;
    let steps: Vec<(String, String)> = vec![
        (
            "The match".into(),
            "Install Rakkan (free) and run: rakkan verify COPY on the copy. It reads the watermark and compares the fingerprint with the registered photo, and should give the findings on the first page.".into(),
        ),
        (
            "The record and its signature".into(),
            "The signed record is attached to this PDF as record.json. Its signature is an Ed25519 signature over the record, checkable with any Ed25519 tool against the public key it names; rakkan verify checks it too.".into(),
        ),
        (
            "Who the key belongs to".into(),
            "The public key on page 2 is the photographer's. Every photo they frame is signed by it, and the public ledger lists the key with their records.".into(),
        ),
        (
            "The ledger".into(),
            if receipt.is_some() {
                format!(
                    "The receipt is attached as receipt.json. It shows where the record sits in the public ledger, an append-only log anyone can audit. Check it offline with: rakkan receipt {rid}{}.",
                    registry_url.as_deref().map_or(String::new(), |u| format!(", or look the record up at {u}"))
                )
            } else {
                "Not synced yet. Once it is, the pack attaches the ledger receipt (where the record sits in the public ledger, an append-only log anyone can audit).".into()
            },
        ),
        (
            "The date".into(),
            format!("The ledger's roots are stamped in Bitcoin with OpenTimestamps (opentimestamps.org). Once the record is synced, rakkan receipt {rid} --bitcoin checks its date against the Bitcoin block."),
        ),
        ("Content Credentials".into(), "Any Content Credentials (C2PA) checker reads them, for example contentcredentials.org/verify.".into()),
        (
            "What this does not show".into(),
            format!(
                "The trust level on page 2 ({}) says how much the record itself proves about who took the photo. A self-declared frame shows when and by whom the photo was registered, not that they took it; a verified original was checked against the camera's raw file.",
                r.trust().describe()
            ),
        ),
    ];
    for (k, val) in &steps {
        doc.bold_line(k);
        doc.para(val);
        doc.gap(3.0);
    }
    doc.gap(4.0);
    doc.small("Attached to this PDF: record.json (the signed record), verify-report.txt (the full Verify report), and, once synced, receipt.json and the Bitcoin stamp proof. The original photo and the secret-mark key are never included.");

    // attachments
    let mut files: Vec<(&str, &str, Vec<u8>)> =
        vec![("record.json", "The signed record", serde_json::to_vec_pretty(signed).map_err(|e| e.to_string())?), ("verify-report.txt", "The full Verify report", v.text().into_bytes())];
    if let Some(rc) = &receipt {
        files.push(("receipt.json", "The public ledger receipt", serde_json::to_vec_pretty(rc).map_err(|e| e.to_string())?));
    }
    if let Some(s) = stamp {
        files.push(("bitcoin-stamp.json", "The Bitcoin stamp proof", s));
    }
    if doc.replaced {
        notes.push("some characters (outside Western European scripts) show as ? in the PDF; record.json, attached, has them exactly".into());
    }
    let pdf = doc.finish(&format!("Evidence of ownership: record {}", r.id), &files)?;
    Ok(Pack { pdf, verification: v, notes })
}

// ---- a small PDF layout: A4, one column, the standard Helvetica and Courier fonts ----

const W: f32 = 595.0;
const H: f32 = 842.0;
const MARGIN: f32 = 50.0;
const LABEL_W: f32 = 120.0;

/// A picture to place: JPEG bytes and its pixel size.
struct Picture {
    jpeg: Vec<u8>,
    w: u32,
    h: u32,
}

struct Doc {
    pages: Vec<(Content, Vec<usize>)>,
    content: Content,
    /// Pictures on the current page (indices into `pictures`).
    on_page: Vec<usize>,
    pictures: Vec<Picture>,
    y: f32,
    /// A character had no glyph in the fonts' encoding and was shown as `?`.
    replaced: bool,
}

#[derive(Clone, Copy)]
enum Font {
    Regular,
    Bold,
    Mono,
}

impl Font {
    fn name(self) -> Name<'static> {
        match self {
            Font::Regular => Name(b"F1"),
            Font::Bold => Name(b"F2"),
            Font::Mono => Name(b"F3"),
        }
    }
}

impl Doc {
    fn new() -> Self {
        Doc { pages: Vec::new(), content: Content::new(), on_page: Vec::new(), pictures: Vec::new(), y: H - MARGIN, replaced: false }
    }

    fn page_break(&mut self) {
        let c = std::mem::replace(&mut self.content, Content::new());
        self.pages.push((c, std::mem::take(&mut self.on_page)));
        self.y = H - MARGIN;
    }

    /// Room for `h` more points on this page, or a new page.
    fn need(&mut self, h: f32) {
        if self.y - h < MARGIN {
            self.page_break();
        }
    }

    fn gap(&mut self, h: f32) {
        self.y -= h;
    }

    fn text_at(&mut self, x: f32, y: f32, font: Font, size: f32, s: &str) {
        let (bytes, replaced) = winansi(s);
        self.replaced |= replaced;
        self.content.begin_text().set_font(font.name(), size).next_line(x, y).show(Str(&bytes)).end_text();
    }

    /// Wrapped lines at `x` across `width`, from the current position; returns the lines' height.
    fn wrapped(&mut self, x: f32, width: f32, font: Font, size: f32, s: &str) -> f32 {
        let lines = wrap(s, width, font, size);
        let lead = size * 1.35;
        self.need(lead * lines.len().min(4) as f32);
        let mut used = 0.0;
        for l in lines {
            self.need(lead);
            self.text_at(x, self.y - size, font, size, &l);
            self.y -= lead;
            used += lead;
        }
        used
    }

    fn title(&mut self, s: &str) {
        self.need(30.0);
        self.text_at(MARGIN, self.y - 22.0, Font::Bold, 22.0, s);
        self.y -= 30.0;
    }

    fn heading(&mut self, s: &str) {
        self.need(40.0);
        self.gap(4.0);
        self.wrapped(MARGIN, W - 2.0 * MARGIN, Font::Bold, 13.0, s);
        self.gap(2.0);
    }

    fn bold_line(&mut self, s: &str) {
        self.wrapped(MARGIN, W - 2.0 * MARGIN, Font::Bold, 10.5, s);
    }

    fn para(&mut self, s: &str) {
        self.wrapped(MARGIN, W - 2.0 * MARGIN, Font::Regular, 10.5, s);
    }

    fn small(&mut self, s: &str) {
        self.content.set_fill_rgb(0.35, 0.35, 0.35);
        self.wrapped(MARGIN, W - 2.0 * MARGIN, Font::Regular, 8.5, s);
        self.content.set_fill_rgb(0.0, 0.0, 0.0);
    }

    fn row_in(&mut self, label: &str, value: &str, font: Font) {
        let size = if matches!(font, Font::Mono) { 9.0 } else { 10.0 };
        let width = W - 2.0 * MARGIN - LABEL_W;
        // keep a row on one page (up to 8 lines), so the label stays beside its value
        let n = wrap(value, width, font, size).len().min(8);
        self.need(n as f32 * size * 1.35 + 2.0);
        self.text_at(MARGIN, self.y - 10.0, Font::Bold, 10.0, label);
        self.wrapped(MARGIN + LABEL_W, width, font, size, value);
        self.gap(1.5);
    }

    fn row(&mut self, label: &str, value: &str) {
        self.row_in(label, value, Font::Regular);
    }

    fn row_mono(&mut self, label: &str, value: &str) {
        self.row_in(label, value, Font::Mono);
    }

    /// The registered photo and the copy side by side, with the match lines between them.
    /// `lines`: (point in the left picture, point in the right), as fractions of each picture.
    fn pictures(&mut self, left: &RgbImage, left_label: &str, right: &RgbImage, right_label: &str, lines: &[fp::PointPair]) {
        let gutter = 24.0;
        let col = (W - 2.0 * MARGIN - gutter) / 2.0;
        let box_h = 250.0;
        self.need(box_h + 30.0);
        let top = self.y;
        let place = |doc: &mut Doc, img: &RgbImage, x0: f32| -> (f32, f32, f32, f32) {
            let (iw, ih) = (img.width().max(1) as f32, img.height().max(1) as f32);
            let k = (col / iw).min(box_h / ih);
            let (w, h) = (iw * k, ih * k);
            let x = x0 + (col - w) / 2.0;
            let y = top - box_h + (box_h - h) / 2.0;
            let idx = doc.add_picture(img);
            doc.content.save_state().transform([w, 0.0, 0.0, h, x, y]).x_object(Name(format!("Im{idx}").as_bytes())).restore_state();
            doc.content.set_stroke_rgb(0.75, 0.75, 0.75).set_line_width(0.5).rect(x, y, w, h).stroke();
            (x, y, w, h)
        };
        let l = place(self, left, MARGIN);
        let r = place(self, right, MARGIN + col + gutter);
        // the lines: thin, coloured, with a dot at each end
        self.content.set_line_width(0.6);
        for (i, ((lx, ly), (rx, ry))) in lines.iter().enumerate() {
            let hue = i as f32 / lines.len().max(1) as f32;
            let (cr, cg, cb) = hue_rgb(hue);
            let p = (l.0 + *lx as f32 * l.2, l.1 + l.3 - *ly as f32 * l.3);
            let q = (r.0 + *rx as f32 * r.2, r.1 + r.3 - *ry as f32 * r.3);
            self.content.set_stroke_rgb(cr, cg, cb).move_to(p.0, p.1).line_to(q.0, q.1).stroke();
            self.content.set_fill_rgb(cr, cg, cb).rect(p.0 - 1.2, p.1 - 1.2, 2.4, 2.4).rect(q.0 - 1.2, q.1 - 1.2, 2.4, 2.4).fill_nonzero();
        }
        self.content.set_fill_rgb(0.0, 0.0, 0.0);
        self.y = top - box_h - 4.0;
        let ly = self.y - 9.0;
        self.text_at(MARGIN, ly, Font::Bold, 9.0, left_label);
        self.text_at(MARGIN + col + gutter, ly, Font::Bold, 9.0, right_label);
        self.y -= 16.0;
    }

    /// A picture for this page, reduced to a sharp size for print, as JPEG.
    fn add_picture(&mut self, img: &RgbImage) -> usize {
        let long = img.width().max(img.height());
        let img = if long > 1200 {
            let k = 1200.0 / long as f32;
            image::imageops::resize(img, ((img.width() as f32 * k) as u32).max(1), ((img.height() as f32 * k) as u32).max(1), FilterType::Triangle)
        } else if long < 480 {
            // the small grey thumbnail: enlarge so viewers don't blur it into mush
            let k = (480 / long.max(1)).max(1);
            image::imageops::resize(img, img.width() * k, img.height() * k, FilterType::Nearest)
        } else {
            img.clone()
        };
        let mut jpeg = Vec::new();
        let _ = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85).encode_image(&img);
        self.pictures.push(Picture { jpeg, w: img.width(), h: img.height() });
        let idx = self.pictures.len() - 1;
        self.on_page.push(idx);
        idx
    }

    fn finish(mut self, title: &str, files: &[(&str, &str, Vec<u8>)]) -> Result<Vec<u8>, String> {
        self.page_break();
        let mut pdf = Pdf::new();
        let mut next = 1;
        let mut alloc = || {
            let r = Ref::new(next);
            next += 1;
            r
        };
        let catalog = alloc();
        let tree = alloc();
        let info = alloc();
        let fonts: Vec<Ref> = (0..3).map(|_| alloc()).collect();
        let picture_refs: Vec<Ref> = self.pictures.iter().map(|_| alloc()).collect();
        let page_refs: Vec<(Ref, Ref)> = self.pages.iter().map(|_| (alloc(), alloc())).collect();
        let file_refs: Vec<(Ref, Ref)> = files.iter().map(|_| (alloc(), alloc())).collect();

        {
            let mut cat = pdf.catalog(catalog);
            cat.pages(tree);
            if !files.is_empty() {
                let mut names = cat.names();
                let mut tree = names.embedded_files();
                let mut entries = tree.names();
                for ((name, _, _), (spec, _)) in files.iter().zip(&file_refs) {
                    entries.insert(Str(name.as_bytes()), *spec);
                }
            }
        }
        pdf.document_info(info).title(TextStr(title)).creator(TextStr("Rakkan")).producer(TextStr("Rakkan evidence pack"));
        pdf.pages(tree).kids(page_refs.iter().map(|(p, _)| *p)).count(page_refs.len() as i32);
        for (font, base) in fonts.iter().zip([b"Helvetica".as_slice(), b"Helvetica-Bold", b"Courier"]) {
            pdf.type1_font(*font).base_font(Name(base)).encoding_predefined(Name(b"WinAnsiEncoding"));
        }
        for (pic, r) in self.pictures.iter().zip(&picture_refs) {
            let mut x = pdf.image_xobject(*r, &pic.jpeg);
            x.filter(Filter::DctDecode);
            x.width(pic.w as i32).height(pic.h as i32).bits_per_component(8);
            x.color_space().device_rgb();
        }
        for ((content, pics), (page_ref, content_ref)) in self.pages.into_iter().zip(&page_refs) {
            let mut page = pdf.page(*page_ref);
            page.parent(tree).media_box(Rect::new(0.0, 0.0, W, H)).contents(*content_ref);
            let mut res = page.resources();
            {
                let mut f = res.fonts();
                for (i, font) in fonts.iter().enumerate() {
                    f.pair(Name(format!("F{}", i + 1).as_bytes()), *font);
                }
            }
            {
                let mut xo = res.x_objects();
                for i in pics {
                    if let Some(r) = picture_refs.get(i) {
                        xo.pair(Name(format!("Im{i}").as_bytes()), *r);
                    }
                }
            }
            res.finish();
            page.finish();
            pdf.stream(*content_ref, &content.finish());
        }
        for ((name, desc, bytes), (spec, file)) in files.iter().zip(&file_refs) {
            pdf.file_spec(*spec).path(Str(name.as_bytes())).description(TextStr(desc)).embedded_file(*file);
            let mut ef = pdf.embedded_file(*file, bytes);
            ef.subtype(Name(if name.ends_with(".txt") { b"text/plain".as_slice() } else { b"application/json" }));
            ef.params().size(i32::try_from(bytes.len()).unwrap_or(i32::MAX));
        }
        Ok(pdf.finish())
    }
}

/// A bright colour around the hue circle (`h` from 0 to 1), for telling match lines apart.
fn hue_rgb(h: f32) -> (f32, f32, f32) {
    let x = (h.fract() * 6.0).max(0.0);
    let f = x.fract();
    let (a, b) = (0.15, 0.85);
    let up = a + (b - a) * f;
    let down = b - (b - a) * f;
    match x as u32 {
        0 => (b, up, a),
        1 => (down, b, a),
        2 => (a, b, up),
        3 => (a, down, b),
        4 => (up, a, b),
        _ => (b, a, down),
    }
}

/// `s` in the PDF standard fonts' WinAnsi encoding; characters it lacks become `?` (and the
/// flag says so).
fn winansi(s: &str) -> (Vec<u8>, bool) {
    let mut replaced = false;
    let out = s
        .chars()
        .map(|c| {
            let u = c as u32;
            let b = match c {
                ' '..='~' => Some(u as u8),
                '\u{a0}'..='\u{ff}' => Some(u as u8),
                '€' => Some(0x80),
                '‚' => Some(0x82),
                'ƒ' => Some(0x83),
                '„' => Some(0x84),
                '…' => Some(0x85),
                '†' => Some(0x86),
                '‡' => Some(0x87),
                'ˆ' => Some(0x88),
                '‰' => Some(0x89),
                'Š' => Some(0x8a),
                '‹' => Some(0x8b),
                'Œ' => Some(0x8c),
                'Ž' => Some(0x8e),
                '‘' => Some(0x91),
                '’' => Some(0x92),
                '“' => Some(0x93),
                '”' => Some(0x94),
                '•' => Some(0x95),
                '–' => Some(0x96),
                '—' => Some(0x97),
                '˜' => Some(0x98),
                '™' => Some(0x99),
                'š' => Some(0x9a),
                '›' => Some(0x9b),
                'œ' => Some(0x9c),
                'ž' => Some(0x9e),
                'Ÿ' => Some(0x9f),
                '→' => return b'>',
                _ => None,
            };
            b.unwrap_or_else(|| {
                replaced = true;
                b'?'
            })
        })
        .collect();
    (out, replaced)
}

/// A generous estimate of a character's width in Helvetica, in ems (rounded up per class, so
/// wrapped lines never run past the margin); Courier is exactly 0.6.
fn char_em(c: char, font: Font) -> f32 {
    match font {
        Font::Mono => 0.6,
        _ => {
            let w = match c {
                'i' | 'j' | 'l' | '.' | ',' | '\'' | '|' | ':' | ';' | '!' | 'I' => 0.30,
                ' ' | 'f' | 't' | 'r' | '(' | ')' | '[' | ']' | '-' | '/' => 0.36,
                'm' | 'w' | 'M' | 'W' | '%' | '@' => 0.90,
                'A'..='Z' => 0.74,
                '0'..='9' | 'a'..='z' => 0.58,
                _ => 0.80,
            };
            if matches!(font, Font::Bold) { w * 1.07 } else { w }
        }
    }
}

fn text_width(s: &str, font: Font, size: f32) -> f32 {
    s.chars().map(|c| char_em(c, font)).sum::<f32>() * size
}

/// Break `s` into lines no wider than `width`: at spaces, or anywhere in a word too long for a
/// line (hashes and keys).
fn wrap(s: &str, width: f32, font: Font, size: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in s.split(' ') {
        let candidate = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
        if text_width(&candidate, font, size) <= width {
            line = candidate;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        // a word longer than a line: split it
        let mut part = String::new();
        for c in word.chars() {
            if text_width(&format!("{part}{c}"), font, size) > width && !part.is_empty() {
                lines.push(std::mem::take(&mut part));
            }
            part.push(c);
        }
        line = part;
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_lines_fit_and_keep_every_character() {
        let s = "A fairly ordinary sentence, then a key 9f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c5b4a39281706f5e4d3c2b1a0 and WWWWWWWWWW MMMM.";
        for font in [Font::Regular, Font::Bold, Font::Mono] {
            let lines = wrap(s, 200.0, font, 10.0);
            assert!(lines.len() > 1);
            assert!(lines.iter().all(|l| text_width(l, font, 10.0) <= 200.0), "{lines:?}");
            assert_eq!(lines.join(" ").replace(' ', ""), s.replace(' ', ""));
        }
    }

    #[test]
    fn text_outside_the_font_encoding_is_flagged() {
        assert_eq!(winansi("Café – “ok”"), (b"Caf\xe9 \x96 \x93ok\x94".to_vec(), false));
        let (b, replaced) = winansi("写真 by Zoë");
        assert!(replaced);
        assert_eq!(b, b"?? by Zo\xeb".to_vec());
    }
}
