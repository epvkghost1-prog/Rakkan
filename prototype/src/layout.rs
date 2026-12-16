//! The layout fingerprint (#29): a second, independent way to find a photo's record.
//!
//! The main fingerprint (`fp`) is built from hundreds of small feature points. It survives crops,
//! turns and phone shots, but not what destroys fine detail: heavy blur, a tiny copy, heavy
//! compression, or an AI redraw that repaints the textures. The layout fingerprint describes the
//! picture's broad layout instead: the low-frequency shape of its light and dark masses, as a
//! 63-bit code (signs of 8 × 8 DCT coefficients around their median, as in perceptual hashing)
//! for the whole picture and for windows at several sizes and positions, so a crop of the photo
//! can still meet one of them.
//!
//! It is computed from the 160 px grey thumbnail the registry already keeps for every photo, so
//! it works for every photo framed so far, with nothing new stored. A layout match is only a
//! candidate: it has to be confirmed by the pictures agreeing (and, where the alignment is good
//! enough, the secret mark).

use crate::fp::Gray8;

/// Side of the small square each window is reduced to before the DCT.
const N: usize = 32;
/// Low-frequency block kept (K × K minus the DC term = 63 bits).
const K: usize = 8;

/// Window sizes, as fractions of the picture's width and height, for the reference windows.
const SCALES: [f32; 5] = [1.0, 0.85, 0.7, 0.55, 0.4];

/// A window in normalised coordinates (0..1 of the picture's width and height) and its code.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub code: u64,
}

/// A picture's layout fingerprint: codes for its windows, of the picture and of its mirror image.
#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub windows: Vec<Window>,
    pub mirrored: Vec<Window>,
}

/// The best layout match between a copy and a registered photo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutMatch {
    /// Bits that differ, of 63 (0 = the same layout; unrelated pictures sit around 31).
    pub distance: u32,
    pub mirrored: bool,
    /// Where the copy sits in the registered photo, normalised (x, y, w, h).
    pub in_reference: (f32, f32, f32, f32),
    /// Which part of the copy that is, normalised (the copy may hold more than the photo).
    pub in_copy: (f32, f32, f32, f32),
}

/// Bits apart at or below which a layout match is a candidate (measured on the owner's batch
/// 1: see DESIGN.md → The layout fingerprint).
pub const CANDIDATE: u32 = 9;

fn cos_table() -> Vec<f32> {
    let mut t = vec![0.0f32; K * N];
    for u in 0..K {
        for x in 0..N {
            t[u * N + x] = ((std::f32::consts::PI * (2 * x + 1) as f32 * u as f32) / (2 * N) as f32).cos();
        }
    }
    t
}

/// The picture region (normalised) reduced to N × N by box averaging.
fn sample(g: &Gray8, x: f32, y: f32, w: f32, h: f32, mirror: bool) -> Vec<f32> {
    let (gw, gh) = (g.width as usize, g.height as usize);
    let mut out = vec![0.0f32; N * N];
    if gw == 0 || gh == 0 {
        return out;
    }
    for oy in 0..N {
        let y0 = ((y + h * oy as f32 / N as f32) * gh as f32) as usize;
        let y1 = (((y + h * (oy + 1) as f32 / N as f32) * gh as f32).ceil() as usize).max(y0 + 1).min(gh);
        for ox in 0..N {
            let fx = |k: usize| {
                let v = x + w * k as f32 / N as f32;
                if mirror { 1.0 - v } else { v }
            };
            let (a, b) = (fx(ox), fx(ox + 1));
            let (lo, hi) = (a.min(b), a.max(b));
            let x0 = (lo * gw as f32) as usize;
            let x1 = ((hi * gw as f32).ceil() as usize).max(x0 + 1).min(gw);
            let (mut s, mut n) = (0.0f32, 0u32);
            for yy in y0.min(gh - 1)..y1 {
                for xx in x0.min(gw - 1)..x1 {
                    if let Some(v) = g.data.get(yy * gw + xx) {
                        s += *v as f32;
                        n += 1;
                    }
                }
            }
            out[oy * N + ox] = if n > 0 { s / n as f32 } else { 0.0 };
        }
    }
    out
}

/// The 63-bit code of an N × N block: low-frequency DCT coefficients above their median.
fn code(block: &[f32], t: &[f32]) -> u64 {
    // rows first: K coefficients per row, then K per column
    let mut rows = vec![0.0f32; N * K];
    for y in 0..N {
        for u in 0..K {
            let mut s = 0.0;
            for x in 0..N {
                s += block[y * N + x] * t[u * N + x];
            }
            rows[y * K + u] = s;
        }
    }
    let mut c = Vec::with_capacity(K * K - 1);
    for v in 0..K {
        for u in 0..K {
            if u == 0 && v == 0 {
                continue;
            }
            let mut s = 0.0;
            for y in 0..N {
                s += rows[y * K + u] * t[v * N + y];
            }
            c.push(s);
        }
    }
    let mut sorted = c.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
    c.iter().enumerate().fold(0u64, |acc, (i, v)| if *v > median { acc | (1 << i) } else { acc })
}

fn windows_of(g: &Gray8, mirror: bool, scales: &[f32], t: &[f32]) -> Vec<Window> {
    let mut out = Vec::new();
    let aspect = g.width as f32 / g.height.max(1) as f32;
    for &s in scales {
        // the picture's own shape, and square windows (social crops are often square or 4:5)
        let shapes: Vec<(f32, f32)> = if s >= 1.0 {
            vec![(1.0, 1.0)]
        } else if aspect >= 1.0 {
            vec![(s, s), (s / aspect, s)]
        } else {
            vec![(s, s), (s, s * aspect)]
        };
        for (w, h) in shapes {
            let (nx, ny) = (positions(w), positions(h));
            for iy in 0..ny {
                for ix in 0..nx {
                    let x = if nx > 1 { (1.0 - w) * ix as f32 / (nx - 1) as f32 } else { (1.0 - w) / 2.0 };
                    let y = if ny > 1 { (1.0 - h) * iy as f32 / (ny - 1) as f32 } else { (1.0 - h) / 2.0 };
                    let code = code(&sample(g, x, y, w, h, mirror), t);
                    out.push(Window { x, y, w, h, code });
                }
            }
        }
    }
    out
}

/// Positions along one axis for a window of this size: a step of about a quarter of the window.
fn positions(size: f32) -> usize {
    if size >= 0.999 {
        return 1;
    }
    (((1.0 - size) / (size / 4.0)).ceil() as usize + 1).min(9)
}

/// The layout fingerprint of a registered photo (from its grey thumbnail).
pub fn reference(g: &Gray8) -> Layout {
    let t = cos_table();
    Layout { width: g.width, height: g.height, windows: windows_of(g, false, &SCALES, &t), mirrored: Vec::new() }
}

/// The layout fingerprint of a copy: the whole copy and its mirror image, plus windows of the
/// copy (for a copy that holds more than the photo: a screenshot with a frame around it).
pub fn query(g: &Gray8) -> Layout {
    let t = cos_table();
    Layout { width: g.width, height: g.height, windows: windows_of(g, false, &[1.0, 0.85, 0.7], &t), mirrored: windows_of(g, true, &[1.0], &t) }
}

/// The best match between a copy's layout (`query`) and a registered photo's (`reference`).
pub fn compare(q: &Layout, r: &Layout) -> Option<LayoutMatch> {
    let mut best: Option<LayoutMatch> = None;
    let mut consider = |qw: &Window, rw: &Window, mirrored: bool| {
        let d = (qw.code ^ rw.code).count_ones();
        if best.is_none_or(|b| d < b.distance) {
            best = Some(LayoutMatch { distance: d, mirrored, in_reference: (rw.x, rw.y, rw.w, rw.h), in_copy: (qw.x, qw.y, qw.w, qw.h) });
        }
    };
    // the whole copy (and its mirror) against every window of the photo
    for rw in &r.windows {
        if let Some(full) = q.windows.first() {
            consider(full, rw, false);
        }
        if let Some(full) = q.mirrored.first() {
            consider(full, rw, true);
        }
    }
    // windows of the copy against the whole photo
    if let Some(rf) = r.windows.first() {
        for qw in q.windows.iter().skip(1) {
            consider(qw, rf, false);
        }
    }
    best
}

/// How well the copy agrees with the registered photo's thumbnail where the layout match puts
/// it: the correlation of their detail (each minus its local mean), after fine-tuning the
/// placement (±8 % size, ±3 thumbnail pixels). 1 = the same picture; unrelated pictures sit
/// near 0. Also returns the fine-tuned placement in the reference (normalised x, y, w, h).
pub fn agreement(copy: &Gray8, thumb: &Gray8, m: &LayoutMatch) -> Option<(f32, (f32, f32, f32, f32))> {
    let (tw, th) = (thumb.width as f32, thumb.height as f32);
    if tw < 16.0 || th < 16.0 || copy.width < 16 || copy.height < 16 {
        return None;
    }
    let (cx, cy, cw, ch) = m.in_copy;
    let (rx, ry, rw, rh) = m.in_reference;
    // the copy, resampled once at the size the window has in the thumbnail
    let (pw, ph) = (((rw * tw).round() as usize).max(8), ((rh * th).round() as usize).max(8));
    let b = detail(&resample(copy, cx, cy, cw, ch, m.mirrored, pw, ph), pw, ph);
    let score = |ds: f32, dx: f32, dy: f32| -> (f32, (f32, f32, f32, f32)) {
        let (w, h) = (rw * (1.0 + ds), rh * (1.0 + ds));
        let x = rx - (w - rw) / 2.0 + dx / tw;
        let y = ry - (h - rh) / 2.0 + dy / th;
        let a = detail(&resample(thumb, x, y, w, h, false, pw, ph), pw, ph);
        (correlation(&a, &b), (x, y, w, h))
    };
    // coarse: size ±8 % in 4 % steps, place ±3 px in 1.5 px steps; then finer around the best
    let mut best = (f32::MIN, (0.0, 0.0, 0.0, 0.0), (0.0f32, 0.0f32, 0.0f32));
    for ds in [-0.08f32, -0.04, 0.0, 0.04, 0.08] {
        for dy in [-3.0f32, -1.5, 0.0, 1.5, 3.0] {
            for dx in [-3.0f32, -1.5, 0.0, 1.5, 3.0] {
                let (c, p) = score(ds, dx, dy);
                if c > best.0 {
                    best = (c, p, (ds, dx, dy));
                }
            }
        }
    }
    let (ds0, dx0, dy0) = best.2;
    for ds in [ds0 - 0.02, ds0, ds0 + 0.02] {
        for dy in [dy0 - 0.75, dy0, dy0 + 0.75] {
            for dx in [dx0 - 0.75, dx0, dx0 + 0.75] {
                let (c, p) = score(ds, dx, dy);
                if c > best.0 {
                    best = (c, p, (ds, dx, dy));
                }
            }
        }
    }
    Some((best.0, best.1))
}

#[allow(clippy::too_many_arguments)] // a window (x, y, w, h), its orientation and the output size
fn resample(g: &Gray8, x: f32, y: f32, w: f32, h: f32, mirror: bool, ow: usize, oh: usize) -> Vec<f32> {
    let (gw, gh) = (g.width as usize, g.height as usize);
    let mut out = vec![f32::NAN; ow * oh];
    for oy in 0..oh {
        let sy = (y + h * (oy as f32 + 0.5) / oh as f32) * gh as f32 - 0.5;
        for ox in 0..ow {
            let mut fx = x + w * (ox as f32 + 0.5) / ow as f32;
            if mirror {
                fx = 1.0 - fx;
            }
            let sx = fx * gw as f32 - 0.5;
            if sx < 0.0 || sy < 0.0 || sx > (gw - 1) as f32 || sy > (gh - 1) as f32 {
                continue;
            }
            let (x0, y0) = (sx as usize, sy as usize);
            let (x1, y1) = ((x0 + 1).min(gw - 1), (y0 + 1).min(gh - 1));
            let (ax, ay) = (sx - x0 as f32, sy - y0 as f32);
            let p = |xx: usize, yy: usize| g.data.get(yy * gw + xx).copied().unwrap_or(0) as f32;
            out[oy * ow + ox] = (p(x0, y0) * (1.0 - ax) + p(x1, y0) * ax) * (1.0 - ay) + (p(x0, y1) * (1.0 - ax) + p(x1, y1) * ax) * ay;
        }
    }
    out
}

/// Each value minus its local 9 × 9 mean (NaN where outside the picture): structure at about a
/// twentieth of the picture, which an AI redraw keeps while it repaints the fine texture.
fn detail(v: &[f32], w: usize, h: usize) -> Vec<f32> {
    // running sums of the values and of how many are inside the picture
    let w1 = w + 1;
    let mut sv = vec![0.0f64; w1 * (h + 1)];
    let mut sn = vec![0u32; w1 * (h + 1)];
    for y in 0..h {
        let (mut rv, mut rn) = (0.0f64, 0u32);
        for x in 0..w {
            let q = v[y * w + x];
            if !q.is_nan() {
                rv += q as f64;
                rn += 1;
            }
            sv[(y + 1) * w1 + x + 1] = sv[y * w1 + x + 1] + rv;
            sn[(y + 1) * w1 + x + 1] = sn[y * w1 + x + 1] + rn;
        }
    }
    let mut out = vec![f32::NAN; w * h];
    for y in 0..h {
        let (y0, y1) = (y.saturating_sub(4), (y + 5).min(h));
        for x in 0..w {
            let c = v[y * w + x];
            if c.is_nan() {
                continue;
            }
            let (x0, x1) = (x.saturating_sub(4), (x + 5).min(w));
            let s = sv[y1 * w1 + x1] - sv[y0 * w1 + x1] - sv[y1 * w1 + x0] + sv[y0 * w1 + x0];
            let n = sn[y1 * w1 + x1] + sn[y0 * w1 + x0] - sn[y0 * w1 + x1] - sn[y1 * w1 + x0];
            out[y * w + x] = c - (s / n.max(1) as f64) as f32;
        }
    }
    out
}

fn correlation(a: &[f32], b: &[f32]) -> f32 {
    let pairs: Vec<(f32, f32)> = a.iter().zip(b).filter(|(x, y)| !x.is_nan() && !y.is_nan()).map(|(x, y)| (*x, *y)).collect();
    if pairs.len() < 64 {
        return 0.0;
    }
    let n = pairs.len() as f32;
    let (ma, mb) = (pairs.iter().map(|p| p.0).sum::<f32>() / n, pairs.iter().map(|p| p.1).sum::<f32>() / n);
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for (x, y) in &pairs {
        sab += (x - ma) * (y - mb);
        saa += (x - ma) * (x - ma);
        sbb += (y - mb) * (y - mb);
    }
    if saa <= 0.0 || sbb <= 0.0 { 0.0 } else { sab / (saa * sbb).sqrt() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(seed: u32, w: u32, h: u32) -> Gray8 {
        let mut data = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
                let v = 128.0
                    + 60.0 * ((fx * (3.0 + seed as f32)).sin() * (fy * (2.0 + (seed % 3) as f32)).cos())
                    + 30.0 * ((fx + fy) * 7.0 + seed as f32).sin()
                    + 25.0 * ((fx * 40.0 + seed as f32).sin() * (fy * 31.0).cos());
                data.push(v.clamp(0.0, 255.0) as u8);
            }
        }
        Gray8 { width: w, height: h, data }
    }

    #[test]
    fn copies_match_and_strangers_dont() {
        let r = reference(&picture(1, 160, 107));
        // the same picture at another size
        let m = compare(&query(&picture(1, 1200, 800)), &r).unwrap();
        assert!(m.distance <= 6, "{m:?}");
        // a different picture
        let m = compare(&query(&picture(5, 1200, 800)), &r).unwrap();
        assert!(m.distance > CANDIDATE, "{m:?}");
        // mirrored
        let g = picture(1, 600, 400);
        let flipped = Gray8 { width: g.width, height: g.height, data: (0..g.height).flat_map(|y| (0..g.width).rev().map(move |x| (y, x))).map(|(y, x)| g.data[(y * g.width + x) as usize]).collect() };
        let m = compare(&query(&flipped), &r).unwrap();
        assert!(m.mirrored && m.distance <= 8, "{m:?}");
        assert!(agreement(&flipped, &picture(1, 160, 107), &m).unwrap().0 > 0.8);
        // empty pictures don't panic
        let _ = compare(&query(&Gray8 { width: 0, height: 0, data: vec![] }), &r);
    }
}
