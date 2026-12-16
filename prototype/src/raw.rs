//! Raw camera files: read them with LightCraft's pure-Rust decoder, describe the original
//! for the signed record, check that a file really is a camera raw, and render it.
//!
//! The checks are basic. They catch a JPEG wrapped as a raw (DNG converters can do that): such a
//! file has no colour-filter data, or only the few hundred levels an 8-bit JPEG had, or none of
//! the shot noise a sensor records. A determined forger can still synthesise all of that, which
//! is why camera-signed photos rank above verified originals (DESIGN.md → Trust levels and camera originals).

use crate::ops::RawCheck as Check;
use crate::record::Original;
use image::RgbImage;
use lightcraft_color::{REC2020, SRGB, transfer::encode_srgb8};
use lightcraft_raw::{Method, RawData, RawImage, color};
use sha2::{Digest, Sha256};
use std::path::Path;

/// A raw file read and checked.
pub struct Inspected {
    pub original: Original,
    pub checks: Vec<Check>,
    /// The developed picture (full size, or reduced when asked).
    pub image: RgbImage,
}

impl Inspected {
    /// Whether every check that could be judged passed.
    pub fn genuine(&self) -> bool {
        self.checks.iter().all(|c| c.passed != Some(false))
    }

    /// The failed checks, as one line.
    pub fn failures(&self) -> String {
        self.checks.iter().filter(|c| c.passed == Some(false)).map(|c| format!("{}: {}", c.name, c.detail)).collect::<Vec<_>>().join("; ")
    }
}

/// SHA-256 of a whole file (what the record commits to).
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Whether the bytes are a raw format LightCraft knows.
pub fn is_raw_bytes(bytes: &[u8]) -> bool {
    lightcraft_raw::probe(bytes).is_some()
}

fn decode(bytes: &[u8], name: &str) -> Result<RawImage, String> {
    lightcraft_raw::decode(bytes).map_err(|e| format!("{name}: can't read this raw file: {e}"))
}

/// Read, describe, check and develop a raw file. `max_long`: develop at about this long edge
/// (faster) instead of full size; `full_quality`: the slower, sharper demosaic for framing.
pub fn inspect(path: &Path, max_long: Option<usize>, full_quality: bool) -> Result<Inspected, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let raw = decode(&bytes, &name)?;
    let image = render(&raw, max_long, full_quality)?;
    let (dw, dh) = raw.info().developed_size();
    let m = &raw.metadata;
    let mut original = Original {
        format: format!("{:?}", raw.format).to_ascii_uppercase(),
        file_name: name,
        bytes: bytes.len() as u64,
        sha256: sha256_hex(&bytes),
        make: m.make.clone().map(|s| s.trim().to_string()),
        model: m.model.clone().map(|s| s.trim().to_string()),
        serial: m.serial_number.clone().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        lens: m.lens_model.clone().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        captured_at: m.capture_time.map(|t| t.to_iso()),
        width: dw as u32,
        height: dh as u32,
        bits: raw.bits,
        checks: Vec::new(),
        export_agreement: None,
    };
    let checks = checks(&raw);
    original.checks = checks.iter().filter(|c| c.passed == Some(true)).map(|c| c.name.to_string()).collect();
    Ok(Inspected { original, checks, image })
}

/// Develop a raw file: as-shot white balance, the camera's colour matrix, sRGB, oriented. A
/// neutral rendering (no look applied): good for matching and for framing straight from a raw.
pub fn render(raw: &RawImage, max_long: Option<usize>, full_quality: bool) -> Result<RgbImage, String> {
    let (dw, dh) = raw.info().developed_size();
    let long = dw.max(dh).max(1);
    let k = max_long.map_or(1, |m| (long / m.max(1)).max(1));
    let mut img = match (k > 1).then(|| raw.develop_binned(k, 0.99)) {
        Some(Ok(Some(i))) => i,
        _ => raw.develop(if full_quality { Method::Ahd } else { Method::Bilinear }).map_err(|e| format!("can't develop this raw file: {e}"))?,
    };
    let xy = color::as_shot_white_xy(raw);
    let t = color::camera_transform(raw, xy);
    let wb = t.wb;
    lightcraft_raw::highlight::reconstruct(&mut img, wb, 0.99);
    let to_srgb = REC2020.to_space(&SRGB).mul(&t.matrix);
    let gain = 2f32.powf(t.baseline_exposure as f32);
    let img = img.map(|p| {
        let q = to_srgb.apply_f32([p[0] * wb[0], p[1] * wb[1], p[2] * wb[2]]);
        // a soft roll-off so clipped highlights aren't harsh
        q.map(|v| {
            let v = (v * gain).max(0.0);
            if v < 0.8 { v } else { 0.8 + 0.2 * (1.0 - (-(v - 0.8) / 0.2).exp()) }
        })
    });
    let img = img.oriented(raw.orientation);
    // box-downscale what the decoder couldn't bin
    let f = max_long.map_or(1, |m| img.width.max(img.height).div_ceil(m.max(1)).max(1));
    let (w, h) = ((img.width / f).max(1), (img.height / f).max(1));
    let mut out = RgbImage::new(w as u32, h as u32);
    for (x, y, px) in out.enumerate_pixels_mut() {
        let mut s = [0f32; 3];
        let mut n = 0.0;
        for dy in 0..f {
            for dx in 0..f {
                if let Some(p) = img.data.get((y as usize * f + dy) * img.width + x as usize * f + dx) {
                    for c in 0..3 {
                        s[c] += p[c];
                    }
                    n += 1.0;
                }
            }
        }
        for c in 0..3 {
            px.0[c] = encode_srgb8(s[c] / f32::max(n, 1.0));
        }
    }
    Ok(out)
}

/// Is this a camera raw? Colour-filter data, the fine levels of a 10- to 16-bit sensor, and
/// noise that grows with brightness as a sensor's shot noise does.
pub fn checks(raw: &RawImage) -> Vec<Check> {
    let mut out = Vec::new();
    let cfa_desc = raw.cfa.as_ref().map(|c| {
        if c.width == 2 && c.height == 2 {
            c.pattern.iter().map(|&i| ['R', 'G', 'B'].get(i as usize).copied().unwrap_or('?')).collect::<String>()
        } else {
            format!("{}×{} pattern", c.width, c.height)
        }
    });
    out.push(match (&cfa_desc, raw.cpp) {
        (Some(d), 1) => Check { name: "sensor data", passed: Some(true), detail: format!("colour-filter (mosaic) data, {d}") },
        _ => Check { name: "sensor data", passed: Some(false), detail: format!("{} values per pixel and no colour-filter pattern: already-developed pixels, not a sensor raw", raw.cpp) },
    });
    let RawData::U16(data) = &raw.data else {
        out.push(Check { name: "sensor levels", passed: Some(false), detail: "floating-point data: a processed (merged or converted) file, not a camera original".into() });
        return out;
    };
    let cfa = match (&raw.cfa, raw.cpp) {
        (Some(c), 1) => c.clone(),
        _ => return out,
    };
    let a = raw.active_area;
    let black = raw.black.mean();
    let white = raw.white.first().copied().unwrap_or(65535.0);
    let at = |x: usize, y: usize| -> Option<f32> { data.get((a.y + y) * raw.width + a.x + x).map(|&v| v as f32) };

    // 1. levels: a sensor raw fills almost every level just above black; an 8-bit JPEG spread
    //    over 12-16 bits leaves most of them empty
    let span = 400usize.min(((white - black) / 8.0).max(16.0) as usize);
    let mut seen = vec![0u32; span];
    let mut in_window = 0usize;
    for y in (0..a.height).step_by(2) {
        for x in 0..a.width {
            if let Some(v) = at(x, y) {
                let d = v - black;
                if d >= 0.0 && (d as usize) < span {
                    if let Some(s) = seen.get_mut(d as usize) {
                        *s += 1;
                    }
                    in_window += 1;
                }
            }
        }
    }
    let filled = seen.iter().filter(|&&c| c > 0).count();
    out.push(if in_window < 20_000 {
        Check { name: "sensor levels", passed: None, detail: "too few dark pixels to judge".into() }
    } else {
        let frac = filled as f64 / span as f64;
        Check {
            name: "sensor levels",
            passed: Some(frac >= 0.5 && raw.bits >= 10),
            detail: format!("{}-bit; {filled} of the {span} levels just above black are used ({:.0} %)", raw.bits, frac * 100.0),
        }
    });

    // 2. noise: each sample against the mean of its four same-colour neighbours, binned by
    //    brightness. A sensor shows noise in the shadows that grows with brightness (shot noise).
    let p = cfa.width.max(cfa.height).max(1);
    let nb = 12usize;
    let mut bins: Vec<Vec<f32>> = vec![Vec::new(); nb];
    let step = ((a.width * a.height) as f64 / 3.0e6).sqrt().max(1.0) as usize;
    for y in (p..a.height.saturating_sub(p)).step_by(step) {
        for x in (p..a.width.saturating_sub(p)).step_by(step) {
            let (Some(c), Some(l), Some(r), Some(u), Some(d)) = (at(x, y), at(x - p, y), at(x + p, y), at(x, y - p), at(x, y + p)) else { continue };
            if [c, l, r, u, d].iter().any(|&v| v >= white * 0.95) {
                continue;
            }
            let mean = (c + l + r + u + d) / 5.0 - black;
            if mean < 1.0 {
                continue;
            }
            let b = (mean.log2().floor() as i64).clamp(0, nb as i64 - 1) as usize;
            if let Some(v) = bins.get_mut(b).filter(|v| v.len() < 60_000) {
                v.push((c - (l + r + u + d) / 4.0).abs());
            }
        }
    }
    // noise per bin → standard deviation of one sample
    let sigma: Vec<Option<(usize, f32)>> = bins
        .iter_mut()
        .enumerate()
        .map(|(b, v)| {
            if v.len() < 2_000 {
                return None;
            }
            // the lower quartile, not the median: texture inflates the residual, flat areas show the
            // noise alone (for Gaussian noise the quartile of |residual| is 0.3186 σ)
            v.sort_by(|x, y| x.total_cmp(y));
            Some((b, v.get(v.len() / 4).copied().unwrap_or(0.0) / 0.3186 / 1.25f32.sqrt()))
        })
        .collect();
    let judged: Vec<(usize, f32)> = sigma.into_iter().flatten().collect();
    out.push(match (judged.first(), judged.last()) {
        (Some(&(lo_b, lo)), Some(&(hi_b, hi))) if hi_b >= lo_b + 3 => {
            let rises = hi > lo * 1.5;
            let present = lo >= 0.5;
            Check {
                name: "sensor noise",
                passed: Some(rises && present),
                detail: format!(
                    "noise {:.1} levels at brightness ~{}, {:.1} at ~{}{}",
                    lo,
                    1usize << lo_b,
                    hi,
                    1usize << hi_b,
                    if !present {
                        ": almost none in the shadows"
                    } else if !rises {
                        ": it doesn't grow with brightness as a sensor's does"
                    } else {
                        ""
                    }
                ),
            }
        }
        _ => Check { name: "sensor noise", passed: None, detail: "too little range of brightness to judge".into() },
    });

    // 3. resolution and camera details (informational, but a wrapped phone screenshot fails)
    let (dw, dh) = raw.info().developed_size();
    out.push(Check { name: "resolution", passed: Some(dw.max(dh) >= 1600), detail: format!("{dw} × {dh} ({:.1} MP)", (dw * dh) as f64 / 1e6) });
    let m = &raw.metadata;
    out.push(match (&m.make, &m.model) {
        (Some(mk), Some(md)) => {
            Check { name: "camera details", passed: Some(true), detail: format!("{} {}{}", mk.trim(), md.trim(), m.serial_number.as_deref().map_or(String::new(), |s| format!(", serial {s}"))) }
        }
        _ => Check { name: "camera details", passed: None, detail: "no camera make and model recorded".into() },
    });
    out
}
