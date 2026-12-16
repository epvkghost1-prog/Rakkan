//! #20: evidence that a photo is a photo. Rakkan only frames a picture that shows evidence of
//! coming from a camera (or a film scanner): a raw file, or a processed file whose camera
//! details hang together. It refuses files with no camera details, screenshots, and files
//! marked as AI-generated. Metadata can be forged, so this stops the casual case ("generate an
//! image, frame it, claim it"); verified frames from raw files stay the strong defence.
//!
//! Also writes the camera details back into framed copies (make, model, capture time, lens;
//! never GPS), so a framed photo still carries its evidence.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// IPTC digital source type URL prefix (the standard vocabulary for how an image was made).
pub const IPTC_SOURCE: &str = "http://cv.iptc.org/newscodes/digitalsourcetype/";

/// What a file's metadata says about how it was made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metadata {
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    /// Capture time as `YYYY-MM-DDTHH:MM:SS`, with `.ff` when the camera recorded fractions
    /// of a second (bursts: #23).
    pub captured_at: Option<String>,
    /// Last modification time (EXIF DateTime), same format.
    pub modified_at: Option<String>,
    pub software: Option<String>,
    /// XMP CreatorTool.
    pub creator_tool: Option<String>,
    /// EXIF or XMP user comment (macOS and iOS write "Screenshot" here).
    pub user_comment: Option<String>,
    /// IPTC digital source type codes found anywhere in the metadata (XMP or Content Credentials).
    pub source_types: Vec<String>,
    /// PNG text chunks: keyword and the start of the text.
    pub png_text: Vec<(String, String)>,
    /// The file carries a Content Credentials (C2PA) manifest. Not checked yet.
    pub content_credentials: bool,
}

/// Read what the file's metadata says. Never fails: missing or broken metadata just leaves
/// fields empty.
pub fn read(bytes: &[u8]) -> Metadata {
    let mut m = Metadata::default();
    if let Ok(exif) = exif::Reader::new().read_from_container(&mut std::io::Cursor::new(bytes)) {
        let ascii = |tag: exif::Tag| -> Option<String> {
            let f = exif.get_field(tag, exif::In::PRIMARY)?;
            match &f.value {
                exif::Value::Ascii(v) => clean(&String::from_utf8_lossy(v.first()?)),
                _ => None,
            }
        };
        m.make = ascii(exif::Tag::Make);
        m.model = ascii(exif::Tag::Model);
        m.lens = ascii(exif::Tag::LensModel);
        m.software = ascii(exif::Tag::Software);
        m.captured_at = match ascii(exif::Tag::DateTimeOriginal) {
            Some(t) => exif_time(&t).map(|t| with_fraction(t, ascii(exif::Tag::SubSecTimeOriginal).as_deref())),
            None => ascii(exif::Tag::DateTimeDigitized).and_then(|t| exif_time(&t)).map(|t| with_fraction(t, ascii(exif::Tag::SubSecTimeDigitized).as_deref())),
        };
        m.modified_at = ascii(exif::Tag::DateTime).and_then(|s| exif_time(&s));
        m.user_comment = exif.get_field(exif::Tag::UserComment, exif::In::PRIMARY).and_then(|f| match &f.value {
            // 8 bytes of character-code header, then the text
            exif::Value::Undefined(v, _) => clean(&String::from_utf8_lossy(v.get(8..).unwrap_or_default())),
            exif::Value::Ascii(v) => clean(&String::from_utf8_lossy(v.first()?)),
            _ => None,
        });
    }
    let xmp = xmp_packets(bytes);
    let x = |name: &str| xmp_value(&xmp, name);
    m.make = m.make.or_else(|| x("tiff:Make"));
    m.model = m.model.or_else(|| x("tiff:Model"));
    m.lens = m.lens.or_else(|| x("exifEX:LensModel")).or_else(|| x("aux:Lens"));
    m.captured_at = m.captured_at.or_else(|| x("exif:DateTimeOriginal").and_then(|s| xmp_time(&s))).or_else(|| x("photoshop:DateCreated").and_then(|s| xmp_time(&s)));
    m.modified_at = m.modified_at.or_else(|| x("xmp:ModifyDate").and_then(|s| xmp_time(&s)));
    m.creator_tool = x("xmp:CreatorTool");
    m.user_comment = m.user_comment.or_else(|| x("exif:UserComment"));
    m.source_types = source_types(bytes);
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        m.png_text = png_text(bytes);
        if m.software.is_none() {
            m.software = m.png_text.iter().find(|(k, _)| k.eq_ignore_ascii_case("Software")).and_then(|(_, v)| clean(v));
        }
    }
    m.content_credentials = find(bytes, b"jumb").is_some() && find(bytes, b"c2pa").is_some();
    m
}

fn clean(s: &str) -> Option<String> {
    let t = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!t.is_empty()).then(|| t.to_string())
}

/// "2026:10:17 23:22:32" → "2026-10-17T23:22:32"
fn exif_time(s: &str) -> Option<String> {
    let t = chrono::NaiveDateTime::parse_from_str(s.get(..19)?, "%Y:%m:%d %H:%M:%S").ok()?;
    Some(t.format("%Y-%m-%dT%H:%M:%S").to_string())
}

/// A capture time with the camera's fractions of a second, if any: "…T23:22:32" + "45" →
/// "…T23:22:32.45".
fn with_fraction(t: String, digits: Option<&str>) -> String {
    let d: String = digits.unwrap_or_default().trim().chars().take_while(char::is_ascii_digit).take(6).collect();
    if d.is_empty() { t } else { format!("{t}.{d}") }
}

/// Parse a capture time (`YYYY-MM-DDTHH:MM:SS`, optionally with `.ff`).
pub fn parse_time(s: &str) -> Option<chrono::NaiveDateTime> {
    chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f").ok()
}

/// "2026-10-17T23:22:32.45+08:00" or "2026-10-17" → "2026-10-17T23:22:32.45" / "2026-10-17T00:00:00"
pub fn xmp_time(s: &str) -> Option<String> {
    if let Some(t) = s.get(..19).and_then(|p| chrono::NaiveDateTime::parse_from_str(p, "%Y-%m-%dT%H:%M:%S").ok()) {
        let fraction = s.get(19..).and_then(|r| r.strip_prefix('.'));
        return Some(with_fraction(t.format("%Y-%m-%dT%H:%M:%S").to_string(), fraction));
    }
    if let Some(t) = s.get(..16).and_then(|p| chrono::NaiveDateTime::parse_from_str(p, "%Y-%m-%dT%H:%M").ok()) {
        return Some(t.format("%Y-%m-%dT%H:%M:%S").to_string());
    }
    let d = chrono::NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok()?;
    Some(format!("{}T00:00:00", d.format("%Y-%m-%d")))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Every XMP packet in the file, joined (JPEG APP1, PNG iTXt, WebP/HEIC: wherever it sits).
fn xmp_packets(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut rest = bytes;
    for _ in 0..8 {
        let Some(start) = find(rest, b"<x:xmpmeta") else { break };
        let after = rest.get(start..).unwrap_or_default();
        let Some(end) = find(after, b"</x:xmpmeta>") else { break };
        let end = end + b"</x:xmpmeta>".len();
        out += &String::from_utf8_lossy(after.get(..end).unwrap_or_default());
        rest = after.get(end..).unwrap_or_default();
    }
    out
}

/// One XMP property, written as an attribute (`tiff:Make="Nikon"`) or an element
/// (`<tiff:Make>Nikon</tiff:Make>`, or a language alternative inside it).
fn xmp_value(xmp: &str, name: &str) -> Option<String> {
    let unescape = |s: &str| s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&");
    let attr = format!("{name}=\"");
    if let Some(i) = xmp.find(&attr) {
        let v = xmp.get(i + attr.len()..)?;
        return clean(&unescape(v.get(..v.find('"')?)?));
    }
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let i = xmp.find(&open)? + open.len();
    let inner = xmp.get(i..)?;
    let inner = inner.get(..inner.find(&close)?)?;
    // strip any markup inside (rdf:Alt / rdf:li)
    let mut text = String::new();
    let mut in_tag = false;
    for c in inner.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    clean(&unescape(&text))
}

/// The IPTC digital source type codes named anywhere in the file (XMP, Content Credentials).
fn source_types(bytes: &[u8]) -> Vec<String> {
    let key = b"digitalsourcetype/";
    let mut out: Vec<String> = Vec::new();
    let mut pos = 0;
    while let Some(i) = bytes.get(pos..).and_then(|r| find(r, key)) {
        let start = pos + i + key.len();
        let code: String = bytes.get(start..).unwrap_or_default().iter().take(64).take_while(|b| b.is_ascii_alphabetic()).map(|&b| b as char).collect();
        if !code.is_empty() && !out.contains(&code) && out.len() < 16 {
            out.push(code);
        }
        pos = start;
    }
    out
}

/// PNG tEXt / iTXt / zTXt keywords and the start of their (uncompressed) text.
fn png_text(bytes: &[u8]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut pos = 8usize;
    for _ in 0..10_000 {
        let Some(len) = bytes.get(pos..pos + 4).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes) else { break };
        let Some(kind) = bytes.get(pos + 4..pos + 8) else { break };
        let Some(data) = bytes.get(pos + 8..(pos + 8).saturating_add(len as usize)) else { break };
        if matches!(kind, b"tEXt" | b"iTXt" | b"zTXt") {
            let nul = data.iter().position(|&b| b == 0).unwrap_or(data.len());
            let keyword = String::from_utf8_lossy(data.get(..nul).unwrap_or_default()).to_string();
            let text = match kind {
                b"tEXt" => String::from_utf8_lossy(data.get(nul + 1..).unwrap_or_default()).to_string(),
                b"iTXt" if data.get(nul + 1) == Some(&0) => {
                    // keyword\0 flag method language\0 translated\0 text
                    let rest = data.get(nul + 3..).unwrap_or_default();
                    let mut parts = rest.splitn(3, |&b| b == 0);
                    let _ = parts.next();
                    let _ = parts.next();
                    String::from_utf8_lossy(parts.next().unwrap_or_default()).to_string()
                }
                _ => String::new(),
            };
            out.push((keyword, text.chars().take(300).collect()));
        }
        if kind == b"IEND" || out.len() > 64 {
            break;
        }
        pos = pos.saturating_add(12).saturating_add(len as usize);
    }
    out
}

/// How a frame's camera evidence was established.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Basis {
    /// The camera's raw file (a verified original).
    RawFile,
    /// The camera details in the photo's own metadata.
    CameraDetails,
    /// A film or print scan: the scanner's details in the file.
    ScannerDetails,
}

impl Basis {
    pub fn describe(self) -> &'static str {
        match self {
            Basis::RawFile => "from the camera's raw file",
            Basis::CameraDetails => "from the camera details in the file",
            Basis::ScannerDetails => "from the scanner details in the file",
        }
    }
}

/// The evidence of capture recorded in a frame (signed, in the record).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Capture {
    /// IPTC digital source type code: `digitalCapture` for a camera photo; also
    /// `compositeWithTrainedAlgorithmicMedia` (a photo with generative fill or expand),
    /// `algorithmicallyEnhanced`, `computationalCapture`, `compositeCapture`, `negativeFilm`,
    /// `positiveFilm`, `print`. None for a scan of unknown kind.
    pub source_type: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub captured_at: Option<String>,
    pub basis: Basis,
    /// The framed file's name (no folder): its file number tells burst shots apart (#23).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_file: Option<String>,
}

impl Capture {
    /// "camera photo · Nikon D750 · 2026-10-17 23:22:32 · from the camera's raw file"
    pub fn describe(&self) -> String {
        let kind = match self.source_type.as_deref() {
            Some("digitalCapture") => "camera photo",
            Some("compositeWithTrainedAlgorithmicMedia") => "camera photo with AI-generated parts",
            Some("algorithmicallyEnhanced") => "camera photo, AI-enhanced",
            Some("computationalCapture") => "camera photo (computational)",
            Some("compositeCapture") => "composite of camera photos",
            Some("negativeFilm") => "scan of a film negative",
            Some("positiveFilm") => "scan of a slide",
            Some("print") => "scan of a print",
            Some(_) | None if self.basis == Basis::ScannerDetails => "film or print scan",
            _ => "camera photo",
        };
        let mut s = format!("{kind} · {}", crate::record::camera_name(self.make.as_deref(), self.model.as_deref()));
        if let Some(t) = &self.captured_at {
            s += &format!(" · {}", t.replacen('T', " ", 1));
        }
        s + " · " + self.basis.describe()
    }
}

/// IPTC source types that say the picture isn't a photo: refused, with the reason.
fn not_a_photo(code: &str) -> Option<&'static str> {
    Some(match code {
        "trainedAlgorithmicMedia" => "generated by AI",
        "compositeSynthetic" => "a composite of synthetic (generated) elements",
        "algorithmicMedia" => "made by an algorithm, not a camera",
        "dataDrivenMedia" => "made by software from data, not a camera",
        "digitalArt" | "digitalCreation" | "softwareImage" => "digital art made on a computer, not a camera photo",
        "virtualRecording" => "a recording of a virtual scene",
        "screenCapture" => "a screenshot",
        _ => return None,
    })
}

/// Software that generates images. Matched as whole words in the file's Software,
/// CreatorTool and PNG text, where image generators name themselves.
const GENERATORS: [&str; 30] = [
    "midjourney",
    "dall-e",
    "dall·e",
    "dalle",
    "stable diffusion",
    "stablediffusion",
    "stability ai",
    "sdxl",
    "automatic1111",
    "comfyui",
    "invokeai",
    "fooocus",
    "novelai",
    "leonardo.ai",
    "ideogram",
    "adobe firefly",
    "imagen",
    "gemini",
    "chatgpt",
    "openai",
    "gpt-4o",
    "flux.1",
    "black forest labs",
    "playground ai",
    "nightcafe",
    "craiyon",
    "bing image creator",
    "grok",
    "recraft",
    "seedream",
];

/// PNG text keywords that AI image tools write (their generation settings).
const GENERATOR_PNG_KEYS: [&str; 6] = ["parameters", "prompt", "workflow", "invokeai_metadata", "sd-metadata", "dream"];

/// Film and print scanners: their files name the scanner, and often no capture time.
const SCANNERS: [&str; 16] = [
    "scan",
    "coolscan",
    "perfection",
    "plustek",
    "opticfilm",
    "frontier",
    "noritsu",
    "imacon",
    "flextight",
    "pakon",
    "reflecta",
    "pacific image",
    "primefilm",
    "canoscan",
    "kodak professional rfs",
    "epson expression",
];

/// Lab scanners whose files name only the maker and a model code: Fujifilm's Frontier
/// scanners write "FUJI PHOTO FILM CO., LTD." and "SP500" (or "SP-3000", "SP2000", …), never
/// "Frontier". Fujifilm has made no camera with an SP model code.
fn lab_scanner(make: &str, model: &str) -> bool {
    let code: String = model.to_lowercase().replace("frontier", "").chars().filter(|c| c.is_alphanumeric()).collect();
    make.to_lowercase().contains("fuji") && code.strip_prefix("sp").is_some_and(|n| (3..=4).contains(&n.len()) && n.chars().all(|c| c.is_ascii_digit()))
}

/// Screenshot names in a few languages (macOS, Windows, iOS and Android name them so).
const SCREENSHOT_NAMES: [&str; 13] = [
    "screenshot",
    "screen shot",
    "screen_shot",
    "screen-shot",
    "bildschirmfoto",
    "captura de pantalla",
    "capture d’écran",
    "capture d'écran",
    "schermafbeelding",
    "schermata",
    "スクリーンショット",
    "屏幕截图",
    "截屏",
];

fn contains_word(hay: &str, needle: &str) -> bool {
    let hay = hay.to_lowercase();
    let mut from = 0;
    while let Some(i) = hay.get(from..).and_then(|h| h.find(needle)) {
        let at = from + i;
        let before = hay.get(..at).and_then(|s| s.chars().next_back());
        let after = hay.get(at + needle.len()..).and_then(|s| s.chars().next());
        if !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric) {
            return true;
        }
        from = at + needle.len().max(1);
    }
    false
}

/// The checks every file goes through, raw-backed or not: AI markers and screenshots. Returns
/// the source type to record (a composite or enhancement the file declares), or why it's refused.
pub fn check_markers(name: &str, m: &Metadata) -> Result<Option<String>, String> {
    let declared_composite = m.source_types.iter().any(|c| c == "compositeWithTrainedAlgorithmicMedia");
    if !declared_composite && let Some((code, why)) = m.source_types.iter().find_map(|c| not_a_photo(c).map(|w| (c, w))) {
        if code == "screenCapture" {
            return Err(format!("{name} is a screenshot (its metadata says so). Rakkan only frames photos."));
        }
        return Err(format!("{name}'s metadata says it is {why} (IPTC digital source type “{code}”). Rakkan only frames photos."));
    }
    let fields = [("Software", m.software.as_deref()), ("CreatorTool", m.creator_tool.as_deref())];
    for (field, value) in fields {
        let Some(v) = value else { continue };
        if let Some(g) = GENERATORS.iter().find(|g| contains_word(v, g)) {
            return Err(format!("{name} names {g} in its {field} (“{v}”), an AI image generator. Rakkan only frames photos."));
        }
    }
    for (k, v) in &m.png_text {
        let key = k.to_ascii_lowercase();
        if GENERATOR_PNG_KEYS.contains(&key.as_str()) {
            return Err(format!("{name} carries the generation settings an AI image tool writes (PNG text “{k}”). Rakkan only frames photos."));
        }
        if let Some(g) = GENERATORS.iter().find(|g| contains_word(v, g)) {
            return Err(format!("{name} names {g} in its PNG text “{k}”, an AI image generator. Rakkan only frames photos."));
        }
    }
    if m.user_comment.as_deref().is_some_and(|c| c.to_lowercase().contains("screenshot")) {
        return Err(format!("{name} is a screenshot (its metadata says so). Rakkan only frames photos."));
    }
    let lower = name.to_lowercase();
    if SCREENSHOT_NAMES.iter().any(|s| lower.contains(s)) {
        return Err(format!("{name} looks like a screenshot (its name says so). Rakkan only frames photos."));
    }
    const KEEP: [&str; 7] = ["compositeWithTrainedAlgorithmicMedia", "algorithmicallyEnhanced", "computationalCapture", "compositeCapture", "negativeFilm", "positiveFilm", "print"];
    Ok(KEEP.iter().find(|k| m.source_types.iter().any(|c| c == *k)).map(|k| k.to_string()))
}

/// The full evidence gate for a processed photo (JPEG, PNG, TIFF, WebP, HEIC) framed without
/// its raw file: AI markers and screenshots, then camera details that hang together.
pub fn assess(path: &Path, m: &Metadata) -> Result<Capture, String> {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let declared = check_markers(&name, m)?;
    let advice = "Frame the raw file, or an export that kept its camera details";
    let (Some(make), Some(model)) = (&m.make, &m.model) else {
        let missing = if m.make.is_none() && m.model.is_none() { "which camera took it (no make or model)" } else { "the full camera details (make and model)" };
        return Err(format!("{name} doesn't say {missing}. Rakkan only frames photos that show they came from a camera: {}.", advice.to_lowercase()));
    };
    let device = format!("{make} {model}").to_lowercase();
    let film_type = declared.as_deref().is_some_and(|d| matches!(d, "negativeFilm" | "positiveFilm" | "print"));
    let scanner = film_type || SCANNERS.iter().any(|s| contains_word(&device, s) || device.contains(s)) || lab_scanner(make, model);
    let Some(captured) = &m.captured_at else {
        if scanner {
            return Ok(Capture { source_type: declared, make: Some(make.clone()), model: Some(model.clone()), lens: None, captured_at: None, basis: Basis::ScannerDetails, source_file: Some(name) });
        }
        return Err(format!("{name} names its camera ({make} {model}) but has no capture time. Rakkan needs the camera details to hang together. {advice}."));
    };
    if let Some(t) = parse_time(captured) {
        if t > chrono::Local::now().naive_local() + chrono::Duration::days(2) {
            return Err(format!("{name} says it was taken on {}, which is in the future. Rakkan needs the camera details to hang together.", captured.replacen('T', " ", 1)));
        }
        if let Some(modified) = m.modified_at.as_deref().and_then(parse_time)
            && t > modified + chrono::Duration::days(1)
        {
            return Err(format!(
                "{name} says it was taken on {} but last saved on {}, before it was taken. Rakkan needs the camera details to hang together.",
                captured.replacen('T', " ", 1),
                modified.format("%Y-%m-%d %H:%M:%S")
            ));
        }
    }
    Ok(Capture {
        source_type: Some(declared.unwrap_or_else(|| "digitalCapture".into())),
        make: Some(make.clone()),
        model: Some(model.clone()),
        lens: m.lens.clone(),
        captured_at: Some(captured.clone()),
        basis: if scanner { Basis::ScannerDetails } else { Basis::CameraDetails },
        source_file: Some(name),
    })
}

/// Camera details to write into a file: make, model, capture time and lens (never GPS).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraTags {
    pub make: Option<String>,
    pub model: Option<String>,
    /// `YYYY-MM-DDTHH:MM:SS`
    pub captured_at: Option<String>,
    pub lens: Option<String>,
}

impl From<&Capture> for CameraTags {
    fn from(c: &Capture) -> Self {
        CameraTags { make: c.make.clone(), model: c.model.clone(), captured_at: c.captured_at.clone(), lens: c.lens.clone() }
    }
}

/// An EXIF block (TIFF structure, little-endian) holding the camera tags. Empty if there are none.
pub fn exif_tiff(t: &CameraTags) -> Vec<u8> {
    let ascii = |s: &str| {
        let mut v: Vec<u8> = s.chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).map(|c| c as u8).take(255).collect();
        v.push(0);
        v
    };
    const ASCII: u16 = 2;
    const LONG: u16 = 4;
    const UNDEFINED: u16 = 7;
    let mut ifd0: Vec<(u16, u16, Vec<u8>)> = Vec::new();
    if let Some(s) = &t.make {
        ifd0.push((0x010f, ASCII, ascii(s)));
    }
    if let Some(s) = &t.model {
        ifd0.push((0x0110, ASCII, ascii(s)));
    }
    let mut sub: Vec<(u16, u16, Vec<u8>)> = Vec::new();
    if let Some(s) = &t.captured_at
        && let Some(d) = parse_time(s)
    {
        sub.push((0x9000, UNDEFINED, b"0232".to_vec()));
        sub.push((0x9003, ASCII, ascii(&d.format("%Y:%m:%d %H:%M:%S").to_string())));
        if let Some(fraction) = s.split_once('.').map(|(_, f)| f).filter(|f| !f.is_empty()) {
            sub.push((0x9291, ASCII, ascii(fraction)));
        }
    }
    if let Some(s) = &t.lens {
        if sub.is_empty() {
            sub.push((0x9000, UNDEFINED, b"0232".to_vec()));
        }
        sub.push((0xa434, ASCII, ascii(s)));
    }
    if ifd0.is_empty() && sub.is_empty() {
        return Vec::new();
    }
    // one IFD: count, 12-byte entries, next-IFD offset 0, then values longer than 4 bytes
    let ifd = |entries: &[(u16, u16, Vec<u8>)], at: usize| -> Vec<u8> {
        let mut out = Vec::new();
        let mut data = Vec::new();
        let data_at = at + 2 + 12 * entries.len() + 4;
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for (tag, kind, value) in entries {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&kind.to_le_bytes());
            let count = if *kind == LONG { (value.len() / 4) as u32 } else { value.len() as u32 };
            out.extend_from_slice(&count.to_le_bytes());
            if value.len() <= 4 {
                let mut v = value.clone();
                v.resize(4, 0);
                out.extend_from_slice(&v);
            } else {
                out.extend_from_slice(&((data_at + data.len()) as u32).to_le_bytes());
                data.extend_from_slice(value);
                if data.len() % 2 == 1 {
                    data.push(0);
                }
            }
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&data);
        out
    };
    let mut entries0 = ifd0.clone();
    if !sub.is_empty() {
        entries0.push((0x8769, LONG, 0u32.to_le_bytes().to_vec()));
    }
    let len0 = ifd(&entries0, 8).len();
    let sub_at = 8 + len0 + (len0 % 2);
    if let Some(p) = entries0.iter_mut().find(|e| e.0 == 0x8769) {
        p.2 = (sub_at as u32).to_le_bytes().to_vec();
    }
    let mut out = b"II*\0".to_vec();
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend_from_slice(&ifd(&entries0, 8));
    if !sub.is_empty() {
        if out.len() % 2 == 1 {
            out.push(0);
        }
        out.extend_from_slice(&ifd(&sub, sub_at));
    }
    out
}

/// A JPEG (quality 92) of `img` carrying the camera tags: what a camera or an editor's export
/// would give. For tests and test tools.
pub fn jpeg_with_camera(img: &image::RgbImage, t: &CameraTags) -> Result<Vec<u8>, String> {
    let mut buf = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 92).encode_image(img).map_err(|e| e.to_string())?;
    crate::record::insert_exif(buf.into_inner(), &exif_tiff(t))
}

/// Save `img` as a JPEG or PNG (by the path's extension) carrying the camera tags. For tests and
/// test tools.
pub fn save_with_camera(img: &image::RgbImage, path: &Path, t: &CameraTags) -> Result<(), String> {
    let bytes = match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("png") => {
            let mut buf = std::io::Cursor::new(Vec::new());
            img.write_to(&mut buf, image::ImageFormat::Png).map_err(|e| e.to_string())?;
            crate::record::insert_exif(buf.into_inner(), &exif_tiff(t))?
        }
        _ => jpeg_with_camera(img, t)?,
    };
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Camera tags for tests: a made-up camera with a capture time.
pub fn test_camera() -> CameraTags {
    CameraTags { make: Some("Testcam".into()), model: Some("Testcam T1".into()), captured_at: Some("2026-10-01T09:30:00".into()), lens: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camera() -> CameraTags {
        CameraTags { make: Some("NIKON CORPORATION".into()), model: Some("NIKON D750".into()), captured_at: Some("2026-10-17T23:22:32.35".into()), lens: Some("24.0-120.0 mm f/4.0".into()) }
    }

    #[test]
    fn camera_tags_round_trip_through_jpeg_and_png() {
        let img = image::RgbImage::from_pixel(64, 48, image::Rgb([90, 120, 150]));
        let jpeg = jpeg_with_camera(&img, &camera()).unwrap();
        let m = read(&jpeg);
        assert_eq!(m.make.as_deref(), Some("NIKON CORPORATION"));
        assert_eq!(m.model.as_deref(), Some("NIKON D750"));
        assert_eq!(m.captured_at.as_deref(), Some("2026-10-17T23:22:32.35"), "fractions of a second survive");
        assert_eq!(m.lens.as_deref(), Some("24.0-120.0 mm f/4.0"));
        assert!(image::load_from_memory(&jpeg).is_ok());

        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let png = crate::record::insert_exif(png.into_inner(), &exif_tiff(&camera())).unwrap();
        assert_eq!(read(&png).model.as_deref(), Some("NIKON D750"));
        assert!(image::load_from_memory(&png).is_ok());

        let c = assess(Path::new("DSC_0001.jpg"), &read(&jpeg)).unwrap();
        assert_eq!((c.source_type.as_deref(), c.basis), (Some("digitalCapture"), Basis::CameraDetails));
        assert!(c.describe().starts_with("camera photo · Nikon D750 · 2026-10-17 23:22:32.35"), "{}", c.describe());
        assert_eq!(c.source_file.as_deref(), Some("DSC_0001.jpg"));
    }

    #[test]
    fn the_gate_refuses_what_isnt_evidently_a_photo() {
        let photo = Metadata { make: Some("Apple".into()), model: Some("iPhone 12 Pro".into()), captured_at: Some("2024-05-01T10:00:00".into()), ..Default::default() };
        assert!(assess(Path::new("IMG_1.jpg"), &photo).is_ok());
        let refused = |m: Metadata, name: &str, says: &str| {
            let e = assess(Path::new(name), &m).unwrap_err();
            assert!(e.contains(says), "{name}: {e}");
        };
        refused(Metadata::default(), "IMG_2.jpg", "which camera");
        refused(Metadata { model: None, ..photo.clone() }, "IMG_2.jpg", "make and model");
        refused(Metadata { captured_at: None, ..photo.clone() }, "IMG_2.jpg", "no capture time");
        refused(Metadata { captured_at: Some("2999-01-01T00:00:00".into()), ..photo.clone() }, "IMG_2.jpg", "future");
        refused(Metadata { modified_at: Some("2024-04-01T10:00:00".into()), ..photo.clone() }, "IMG_2.jpg", "before it was taken");
        refused(Metadata { user_comment: Some("Screenshot".into()), ..photo.clone() }, "IMG_3.png", "screenshot");
        refused(photo.clone(), "Screenshot 2026-10-30 at 10.41.22.png", "screenshot");
        refused(photo.clone(), "Bildschirmfoto 2026-10-30.png", "screenshot");
        refused(Metadata { source_types: vec!["trainedAlgorithmicMedia".into()], ..photo.clone() }, "a.jpg", "generated by AI");
        refused(Metadata { source_types: vec!["screenCapture".into()], ..photo.clone() }, "a.jpg", "screenshot");
        refused(Metadata { software: Some("Midjourney v7".into()), ..photo.clone() }, "a.jpg", "midjourney");
        refused(Metadata { creator_tool: Some("Adobe Firefly".into()), ..photo.clone() }, "a.jpg", "adobe firefly");
        refused(Metadata { png_text: vec![("parameters".into(), "a cat, Steps: 30".into())], ..photo.clone() }, "a.png", "generation settings");

        // editing software and look-alike words are fine
        for sw in ["Adobe Photoshop Lightroom Classic 14.0 (Macintosh)", "Capture One 16", "Imagenomic Portraiture", "darktable 4.8", "GIMP 2.10", "Adobe Photoshop 26.0"] {
            assert!(assess(Path::new("a.jpg"), &Metadata { software: Some(sw.into()), ..photo.clone() }).is_ok(), "{sw}");
        }
        // generative fill is recorded as a composite; AI noise reduction as enhanced
        let c = assess(Path::new("a.jpg"), &Metadata { source_types: vec!["compositeWithTrainedAlgorithmicMedia".into(), "trainedAlgorithmicMedia".into()], ..photo.clone() }).unwrap();
        assert_eq!(c.source_type.as_deref(), Some("compositeWithTrainedAlgorithmicMedia"));
        let c = assess(Path::new("a.jpg"), &Metadata { source_types: vec!["algorithmicallyEnhanced".into()], ..photo.clone() }).unwrap();
        assert_eq!(c.source_type.as_deref(), Some("algorithmicallyEnhanced"));
        // a film scanner needs no capture time
        let scan = Metadata { make: Some("Nikon".into()), model: Some("Nikon SUPER COOLSCAN 5000 ED".into()), ..Default::default() };
        assert_eq!(assess(Path::new("roll1_01.tif"), &scan).unwrap().basis, Basis::ScannerDetails);
        // a lab's Fujifilm Frontier names only the maker and model code
        for model in ["SP500", "SP-3000", "SP2000", "Frontier SP-500"] {
            let lab = Metadata { make: Some("FUJI PHOTO FILM CO., LTD.".into()), model: Some(model.into()), ..Default::default() };
            assert_eq!(assess(Path::new("000062.JPG"), &lab).unwrap().basis, Basis::ScannerDetails, "{model}");
        }
        // a Fujifilm camera still needs its capture time
        for model in ["FinePix S5000", "X-T5", "SP"] {
            let camera = Metadata { make: Some("FUJIFILM".into()), model: Some(model.into()), ..Default::default() };
            assert!(assess(Path::new("DSCF0001.JPG"), &camera).unwrap_err().contains("no capture time"), "{model}");
        }
    }

    #[test]
    fn metadata_is_found_in_xmp_and_png_text() {
        let xmp = br#"junk<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:Description tiff:Make="Canon" xmlns:Iptc4xmpExt="x" Iptc4xmpExt:DigitalSourceType="http://cv.iptc.org/newscodes/digitalsourcetype/trainedAlgorithmicMedia"><tiff:Model>Canon EOS R5</tiff:Model><exif:DateTimeOriginal>2025-03-02T08:15:00.12+08:00</exif:DateTimeOriginal><exif:UserComment><rdf:Alt><rdf:li xml:lang="x-default">Screenshot</rdf:li></rdf:Alt></exif:UserComment></rdf:Description></x:xmpmeta>junk"#;
        let m = read(xmp);
        assert_eq!(m.make.as_deref(), Some("Canon"));
        assert_eq!(m.model.as_deref(), Some("Canon EOS R5"));
        assert_eq!(m.captured_at.as_deref(), Some("2025-03-02T08:15:00.12"));
        assert_eq!(m.user_comment.as_deref(), Some("Screenshot"));
        assert_eq!(m.source_types, vec!["trainedAlgorithmicMedia".to_string()]);

        // a PNG with a Stable Diffusion "parameters" chunk
        let img = image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3]));
        let mut png = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let png = png.into_inner();
        let mut chunk_body = b"tEXtparameters\0a lighthouse at dusk, Steps: 30, Sampler: Euler a".to_vec();
        let mut chunk = ((chunk_body.len() - 4) as u32).to_be_bytes().to_vec();
        chunk.append(&mut chunk_body.clone());
        chunk.extend_from_slice(&crc32fast::hash(&chunk_body).to_be_bytes());
        chunk_body.clear();
        let mut out = png[..33].to_vec();
        out.extend_from_slice(&chunk);
        out.extend_from_slice(&png[33..]);
        let m = read(&out);
        assert_eq!(m.png_text.first().map(|(k, _)| k.as_str()), Some("parameters"));
        assert!(check_markers("x.png", &m).unwrap_err().contains("generation settings"));

        // hostile bytes don't panic
        for junk in [&b""[..], b"\x89PNG\r\n\x1a\n\xff\xff\xff\xff", b"<x:xmpmeta", b"digitalsourcetype/", b"\xff\xd8\xff\xe1\x00\x02"] {
            let _ = read(junk);
        }
    }
}
