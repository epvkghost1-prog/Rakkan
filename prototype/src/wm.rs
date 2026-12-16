//! Invisible, camera- and crop-tolerant photo ID (prototype).
//!
//! The payload is an ID (32 or 64 bits, `WM_ID_BITS`) plus a CRC-24 check, protected by a
//! convolutional error-correcting code (constraint length 7, rate 1/3) and read back with a
//! soft-decision Viterbi decoder. Each coded bit, and a sync pattern, is a ±1 pattern over a
//! 128 × 128 tile of 32 × 32 "chips" (4 × 4 pixels each, so the pattern lives in mid frequencies
//! that survive JPEG and downscaling). The patterns are scrambled Walsh–Hadamard rows, so they
//! are exactly orthogonal: reading one bit picks up none of the others. The tile repeats over
//! the whole photo and is added to the brightness, more in textured areas than in flat ones. The
//! sync pattern lets the detector find the tile's position (crops) and the repetition lets it
//! measure the scale and angle (resizes, rotation, a phone held slightly crooked).

use rustfft::{FftPlanner, num_complex::Complex};

pub const T: usize = 128; // tile size (pixels in the marked original)
const CHIP: usize = 4; // pattern cell size
/// ID size in bits: 32 (default) or 64, chosen with the `WM_ID_BITS` environment variable.
pub fn id_bits() -> usize {
    *ID_BITS.get_or_init(|| if std::env::var("WM_ID_BITS").as_deref() == Ok("64") { 64 } else { 32 })
}

static ID_BITS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

/// Long edge (pixels) at which the pattern has its native cell size; bigger photos get a
/// proportionally bigger pattern.
pub const REL_BASE: f32 = 1600.0;

/// Whether the pattern is sized to the photo (default: re-shared copies of big photos keep
/// readable cells; tight crops hold fewer repeats, see issue #12). `WM_RELATIVE=0` turns it off.
pub fn relative_pattern() -> bool {
    std::env::var("WM_RELATIVE").as_deref() != Ok("0")
}

/// How much bigger than native the pattern is for a photo with this long edge (#12): 1 up to
/// `REL_BASE`, then (long / REL_BASE) ^ `WM_REL_EXP`, at most `WM_REL_CAP`. The defaults keep
/// the pattern fully sized to the photo.
pub fn pattern_scale(long: usize) -> f32 {
    if !relative_pattern() {
        return 1.0;
    }
    let base = knob("WM_REL_BASE", REL_BASE as f64) as f32;
    let exp = knob("WM_REL_EXP", 1.0) as f32;
    let cap = knob("WM_REL_CAP", f64::INFINITY) as f32;
    (long as f32 / base).max(1.0).powf(exp).min(cap.max(1.0))
}

/// Strength multiplier in flat areas: 0.15 keeps the pattern below the grain of clean digital
/// skies (0.35 before error correction; `WM_FLAT_FLOOR` overrides it for tests).
pub fn flat_floor() -> f32 {
    std::env::var("WM_FLAT_FLOOR").ok().and_then(|v| v.parse().ok()).unwrap_or(0.15)
}

/// Fix the ID size (32 or 64) before the first mark or read; false if it was already fixed
/// to something else.
pub fn set_id_bits(bits: usize) -> bool {
    ID_BITS.get_or_init(|| bits) == &bits
}

const KEY: u64 = 0x4c43_574d_5052_4f54; // "LCWMPROT": public reading key of the prototype

/// Chips per tile side, and per tile (a power of two, for the Walsh–Hadamard patterns).
const CPS: usize = T / CHIP;
const NCHIPS: usize = CPS * CPS;
/// Share of the tile's energy given to the sync pattern (the rest is split over the coded bits).
const SYNC_SHARE: f32 = 0.12;
/// Convolutional code: constraint length 7, rate 1/3, generators 133, 171, 165 (octal).
const K: usize = 7;
const GENS: [u32; 3] = [0o133, 0o171, 0o165];
/// Weakest sync peak still worth decoding. With the error-correcting code and a 24-bit check a
/// chance pass is about one in 16 million per decode, so the check, not the peak, decides.
const Z_MIN: f32 = 4.0;
/// Most candidate alignments decoded per read.
const MAX_DECODES: usize = 6;

/// A numeric test switch from the environment (prototype tuning), or its default.
fn knob(name: &str, default: f64) -> f64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// Share of the tile's energy given to the sync pattern (`WM_SYNC_SHARE`).
fn sync_share() -> f32 {
    knob("WM_SYNC_SHARE", SYNC_SHARE as f64) as f32
}

/// Largest pattern scale the reader searches (relative to the pattern's base size): 6 covers a
/// 3× enlargement of a photo whose pattern was already scaled up 1.6× (2.2 before;
/// `WM_SCALE_MAX` overrides it for tests).
fn scale_max() -> f64 {
    knob("WM_SCALE_MAX", 6.0)
}

/// Message bits: the ID plus its CRC-24.
fn message_bits() -> usize {
    id_bits() + 24
}

/// Coded bits: rate 1/3 over the message and the 6 zero bits that close the code.
pub fn coded_bits() -> usize {
    3 * (message_bits() + K - 1)
}

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// The keyed ±1 scramble that makes the Walsh–Hadamard rows look like noise.
fn scramble() -> Vec<f32> {
    (0..NCHIPS).map(|c| if splitmix(KEY ^ 0x5343_524d_0000_0000 ^ c as u64) & 1 == 0 { 1.0 } else { -1.0 }).collect()
}

/// The Walsh–Hadamard row used by pattern `k` (0 = sync, 1.. = coded bits): an odd multiplier
/// modulo the power of two is a bijection, so every pattern gets its own row.
fn row(k: usize) -> usize {
    (k.wrapping_mul(0x2f5).wrapping_add(0x15)) & (NCHIPS - 1)
}

/// Pattern `k` as ±1 per chip.
fn chips(k: usize, scr: &[f32]) -> Vec<f32> {
    let r = row(k);
    (0..NCHIPS).map(|c| if (r & c).count_ones().is_multiple_of(2) { scr[c] } else { -scr[c] }).collect()
}

/// Chip values → the T × T tile of pixels.
fn expand(ch: &[f32]) -> Vec<f32> {
    let mut p = vec![0.0; T * T];
    for y in 0..T {
        for x in 0..T {
            p[y * T + x] = ch[(y / CHIP) * CPS + x / CHIP];
        }
    }
    p
}

/// Pattern `k` (0 = sync, 1.. = coded bits) as ±1 over the tile.
fn pattern(k: usize) -> Vec<f32> {
    expand(&chips(k, &scramble()))
}

/// CRC-24 (OpenPGP polynomial) over the ID's bytes (4 or 8, big-endian).
pub fn crc24(data: u64) -> u32 {
    let mut crc: u32 = 0x00b7_04ce;
    let bytes = data.to_be_bytes();
    for b in &bytes[8 - id_bits() / 8..] {
        crc ^= (*b as u32) << 16;
        for _ in 0..8 {
            crc <<= 1;
            if crc & 0x0100_0000 != 0 {
                crc ^= 0x0186_4cfb;
            }
        }
    }
    crc & 0x00ff_ffff
}

/// The message bits (0/1): the ID, most significant bit first, then its CRC-24.
fn message(id: u64) -> Vec<u8> {
    let n = id_bits();
    let crc = crc24(id);
    (0..n).map(|i| ((id >> (n - 1 - i)) & 1) as u8).chain((0..24).map(|i| ((crc >> (23 - i)) & 1) as u8)).collect()
}

/// Convolutional encoding (rate 1/3), closed with K−1 zero bits so the decoder ends in state 0.
fn conv_encode(msg: &[u8]) -> Vec<u8> {
    let mut state = 0u32;
    let mut out = Vec::with_capacity(3 * (msg.len() + K - 1));
    for &b in msg.iter().chain(std::iter::repeat_n(&0u8, K - 1)) {
        let reg = ((b as u32) << (K - 1)) | state;
        for g in GENS {
            out.push(((reg & g).count_ones() & 1) as u8);
        }
        state = reg >> 1;
    }
    out
}

/// Soft-decision Viterbi decoding: the message whose codeword best matches the correlations
/// (positive = 1), over a code closed in state 0.
fn viterbi(soft: &[f32], n_msg: usize) -> Vec<u8> {
    let states = 1usize << (K - 1);
    let steps = n_msg + K - 1;
    let mut metric = vec![f32::NEG_INFINITY; states];
    metric[0] = 0.0;
    // the predecessor's low bit chosen for each state at each step
    let mut choice = vec![0u8; steps * states];
    for t in 0..steps {
        let mut next = vec![f32::NEG_INFINITY; states];
        for ns in 0..states {
            let b = (ns >> (K - 2)) as u32;
            for x in 0..2usize {
                let ps = ((ns << 1) & (states - 1)) | x;
                if metric[ps] == f32::NEG_INFINITY {
                    continue;
                }
                let reg = (b << (K - 1)) | ps as u32;
                let mut m = metric[ps];
                for (j, g) in GENS.iter().enumerate() {
                    let c = soft.get(3 * t + j).copied().unwrap_or(0.0);
                    m += if (reg & g).count_ones() & 1 == 1 { c } else { -c };
                }
                if m > next[ns] {
                    next[ns] = m;
                    choice[t * states + ns] = x as u8;
                }
            }
        }
        metric = next;
    }
    // trace back from state 0
    let mut bits = vec![0u8; steps];
    let mut s = 0usize;
    for t in (0..steps).rev() {
        bits[t] = (s >> (K - 2)) as u8;
        s = ((s << 1) & (states - 1)) | choice[t * states + s] as usize;
    }
    bits.truncate(n_msg);
    bits
}

/// The tile's watermark: sync + the coded bits' patterns, unit RMS (exactly, as the patterns
/// are orthogonal).
fn tile(id: u64) -> Vec<f32> {
    let scr = scramble();
    let code = conv_encode(&message(id));
    let share = sync_share();
    let (a_s, a_b) = (share.sqrt(), ((1.0 - share) / code.len() as f32).sqrt());
    let mut ch: Vec<f32> = chips(0, &scr).iter().map(|v| v * a_s).collect();
    for (i, b) in code.iter().enumerate() {
        let s = if *b == 1 { a_b } else { -a_b };
        for (a, v) in ch.iter_mut().zip(chips(i + 1, &scr)) {
            *a += s * v;
        }
    }
    expand(&ch)
}

/// In-place fast Walsh–Hadamard transform (length a power of two).
fn fwht(a: &mut [f32]) {
    let mut h = 1;
    while h < a.len() {
        for i in (0..a.len()).step_by(2 * h) {
            for j in i..i + h {
                let (x, y) = (a[j], a[j + h]);
                a[j] = x + y;
                a[j + h] = x - y;
            }
        }
        h *= 2;
    }
}

/// Decode a folded tile aligned at (dx, dy): sum each chip, undo the scramble, read every
/// pattern at once with the Walsh–Hadamard transform, then Viterbi-decode and check the CRC.
/// Returns the ID and how many coded bits the code corrected.
fn decode_tile(f: &[f32], dx: usize, dy: usize, scr: &[f32]) -> Option<(u64, u32)> {
    let mut cs = vec![0.0f32; NCHIPS];
    for v in 0..T {
        for u in 0..T {
            cs[(v / CHIP) * CPS + u / CHIP] += f[((v + dy) % T) * T + (u + dx) % T];
        }
    }
    for (c, s) in cs.iter_mut().zip(scr) {
        *c *= s;
    }
    fwht(&mut cs);
    let n = coded_bits();
    let soft: Vec<f32> = (0..n).map(|i| cs[row(i + 1)]).collect();
    let msg = viterbi(&soft, message_bits());
    let nid = id_bits();
    let id = msg[..nid].iter().fold(0u64, |a, b| (a << 1) | *b as u64);
    let crc = msg[nid..].iter().fold(0u32, |a, b| (a << 1) | *b as u32);
    if crc != crc24(id) {
        return None;
    }
    let corrected = conv_encode(&msg).iter().zip(&soft).filter(|(b, c)| (**b == 1) != (**c > 0.0)).count() as u32;
    Some((id, corrected))
}

/// Luma (0..255) of an RGB image.
pub fn luma(rgb: &[u8], w: usize, h: usize) -> Vec<f32> {
    (0..w * h).map(|i| 0.299 * rgb[i * 3] as f32 + 0.587 * rgb[i * 3 + 1] as f32 + 0.114 * rgb[i * 3 + 2] as f32).collect()
}

/// Box blur of radius `r` (separable, clamped edges).
///
/// Both passes walk the picture row by row. The vertical pass keeps one running sum per column
/// and updates them a row at a time: the same additions in the same order as walking down each
/// column (so the same results to the last bit), without jumping a whole row of memory per step,
/// which made it several times slower on a large photo (#40).
fn box_blur(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let n = (2 * r + 1) as f32;
    // horizontal
    let mut mid = vec![0.0f32; w * h];
    for (row, out) in src.chunks_exact(w).zip(mid.chunks_exact_mut(w)) {
        let mut acc = 0.0;
        for i in 0..=2 * r {
            acc += row[i.saturating_sub(r).min(w - 1)];
        }
        for (i, o) in out.iter_mut().enumerate() {
            *o = acc / n;
            acc += row[(i + r + 1).min(w - 1)] - row[i.saturating_sub(r)];
        }
    }
    // vertical: a running sum per column
    let mut o = vec![0.0f32; w * h];
    let mut acc = vec![0.0f32; w];
    for i in 0..=2 * r {
        let y = i.saturating_sub(r).min(h - 1);
        for (a, v) in acc.iter_mut().zip(&mid[y * w..(y + 1) * w]) {
            *a += v;
        }
    }
    for y in 0..h {
        let (add, sub) = ((y + r + 1).min(h - 1), y.saturating_sub(r));
        let (ra, rs) = (&mid[add * w..(add + 1) * w], &mid[sub * w..(sub + 1) * w]);
        for (((out, a), va), vs) in o[y * w..(y + 1) * w].iter_mut().zip(acc.iter_mut()).zip(ra).zip(rs) {
            *out = *a / n;
            *a += va - vs;
        }
    }
    o
}

/// Default embedding strength (luma levels) since #19: with the mask below it leaves a third less
/// change than 4.5 did with the old mask, and copies read about as often.
pub const STRENGTH: f32 = 5.0;

/// Embed `id` into an RGB image in place with base strength `strength` (luma levels). Returns
/// the per-pixel mask mean (how strong it ended up on average).
///
/// The pattern goes where it hides: texture at the scale of its own cells (#19). Spread is measured
/// twice and the smaller wins: on a copy blurred to the cell scale (radius `WM_BAND`, 2), so grain,
/// sensor noise and fine ribbing on a wall don't count as cover, and on the pixels themselves in
/// small windows, so a smooth patch between two edges (the slots of a grate, a window between
/// frames) doesn't borrow the edges' busyness. Each is taken over four windows diagonally around
/// the pixel, keeping the quietest, so edges don't get a halo. Fine grain and noise still allow a
/// faint pattern (`WM_NOISECAP`), which noise hides, so dark, noisy photos still carry one.
/// Regular stripes and grids (very high orientation coherence) get less (`WM_STRIPES`).
pub fn embed(rgb: &mut [u8], w: usize, h: usize, id: u64, strength: f32) -> f32 {
    embed_layers(rgb, w, h, id, strength, None, tile_offset())
}

/// Embed the public mark only, with its tile grid starting at `offset` (tile pixels) rather than
/// at a random place: for tests and tools that rebuild a photo's pattern (e.g. the subtraction
/// attack, at the offset the reader reports in `Detection::tile_at`).
pub fn embed_at(rgb: &mut [u8], w: usize, h: usize, id: u64, strength: f32, offset: (usize, usize)) -> f32 {
    embed_layers(rgb, w, h, id, strength, None, (offset.0 % T, offset.1 % T))
}

/// Embed the public mark carrying `id` plus a secret second mark from `seed` (#29). The secret
/// pattern is different for every photo, never repeats across the picture, and can only be
/// computed with the seed, which the registry keeps: nobody without it can subtract it, and
/// averaging many framed photos reveals nothing. It shares the public mark's texture mask, at
/// `SECRET_SHARE` of its strength.
pub fn embed_with_secret(rgb: &mut [u8], w: usize, h: usize, id: u64, strength: f32, seed: u64) -> f32 {
    embed_layers(rgb, w, h, id, strength, Some(seed), tile_offset())
}

/// Strength of the secret mark relative to the public one (`WM_SECRET` to experiment).
pub fn secret_share() -> f32 {
    knob("WM_SECRET", SECRET_SHARE as f64) as f32
}

/// The secret mark's share of the strength (#29); the public mark keeps `PUBLIC_SHARE`, so the
/// total change to the picture stays as before: sqrt(PUBLIC² + SECRET²) ≈ 1. 0.87 / 0.5 cost the
/// public mark 7 of 196 reads on the #19 set, mostly on its two hardest photos; 0.93 / 0.37
/// keeps it close to a public mark alone, and the secret mark still has a wide margin.
pub const SECRET_SHARE: f32 = 0.37;
pub const PUBLIC_SHARE: f32 = 0.93;

/// The secret mark's cell size in pixels at `REL_BASE` (scaled with the photo like the public
/// mark's cells).
pub const SECRET_CELL: f32 = 4.0;

/// The secret mark's cell size in pixels for a photo of this size.
pub fn secret_cell(w: usize, h: usize) -> f32 {
    SECRET_CELL * pattern_scale(w.max(h))
}

/// The secret pattern's value (±1) for cell (cx, cy).
fn secret_value(seed: u64, cx: u64, cy: u64) -> f32 {
    if splitmix(seed ^ splitmix(cx.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ cy.wrapping_mul(0xc2b2_ae3d_27d4_eb4f))) & 1 == 0 { 1.0 } else { -1.0 }
}

fn embed_layers(rgb: &mut [u8], w: usize, h: usize, id: u64, strength: f32, secret: Option<u64>, (ox, oy): (usize, usize)) -> f32 {
    let y = luma(rgb, w, h);
    let (public, share) = match secret {
        Some(_) => (knob("WM_PUBLIC", PUBLIC_SHARE as f64) as f32, secret_share()),
        None => (1.0, 0.0),
    };
    let cell = secret_cell(w, h);
    let tex_div = knob("WM_TEXDIV", 8.0) as f32;
    let tex_cap = knob("WM_TEXCAP", 1.6) as f32;
    let band = knob("WM_BAND", 2.0) as usize;
    // a 3 × 3 window's spread reads lower than a 7 × 7 one's in the same texture (`WM_BANDMIN`
    // scales it; 0 turns the pixel-scale measure off)
    let pixel_scale = knob("WM_BANDMIN", 1.0) as f32;
    let src = if band > 0 { box_blur(&y, w, h, band) } else { y.clone() };
    let m = box_blur(&src, w, h, 3);
    let sq: Vec<f32> = src.iter().map(|v| v * v).collect();
    let m2 = box_blur(&sq, w, h, 3);
    // grain and sensor noise hide a faint pattern, just not a strong one: up to `WM_NOISECAP`
    // (0.4 × strength, about 2 levels) on fine-grained surfaces, against 1.6 × before #19
    let noise_cap = knob("WM_NOISECAP", 0.4) as f32;
    let both = band > 0 && (pixel_scale > 0.0 || noise_cap > 0.0);
    // the allowance is for random grain only: regular stripes (ribbed and corrugated walls, blinds,
    // fabric) read as busy pixel by pixel too, but any break in their pattern shows. Their
    // orientation coherence is high, so the allowance shrinks with it (`WM_NOISECOH` exponent, 2;
    // 0 turns this off)
    let coh_exp = knob("WM_NOISECOH", 0.0) as f32;
    // regular stripes and grids (ribbed and corrugated walls, blinds, grates) hide a pattern
    // badly: any break in their regularity shows. Their orientation coherence is very high (0.9+,
    // against 0.2–0.45 for grass, bark, foliage, gravel and grain, about 0.6 for brick), so above
    // 0.75 the strength falls, by up to `WM_STRIPES` (0.8) at 0.9 and over
    let stripes = knob("WM_STRIPES", 0.8) as f32;
    let coh = if (noise_cap > 0.0 && coh_exp > 0.0) || stripes > 0.0 { Some(coherence(&y, w, h)) } else { None };
    let (pm, pm2) = if both {
        let sqp: Vec<f32> = y.iter().map(|v| v * v).collect();
        (box_blur(&y, w, h, 1), box_blur(&sqp, w, h, 1))
    } else {
        (Vec::new(), Vec::new())
    };
    let wt = tile(id);
    let floor = flat_floor();
    // size the pattern to the photo, not in fixed pixels: a photo bigger than REL_BASE gets
    // proportionally bigger cells, so a copy shrunk to social-media size keeps cells of a
    // readable size (the reader measures the scale anyway)
    let rel = pattern_scale(w.max(h));
    // where the tile grid starts (`ox`, `oy`) is different for every photo (#29): the reader finds
    // it anyway (crops move it too), but photos lined up by their corners no longer share a
    // pattern to average out
    let mut mask_sum = 0.0;
    for py in 0..h {
        for px in 0..w {
            let i = py * w + px;
            let spread = |mm: &[f32], mm2: &[f32], x: usize, yy: usize| {
                let j = yy * w + x;
                (mm2[j] - mm[j] * mm[j]).max(0.0).sqrt()
            };
            let (x0, x1, y0, y1) = (px.saturating_sub(3), (px + 3).min(w - 1), py.saturating_sub(3), (py + 3).min(h - 1));
            let sd_at = |x: usize, yy: usize| spread(&m, &m2, x, yy);
            let mut sd = sd_at(x0, y0).min(sd_at(x1, y0)).min(sd_at(x0, y1)).min(sd_at(x1, y1));
            let mut fine = 0.0;
            if both {
                let (a0, a1, b0, b1) = (px.saturating_sub(2), (px + 2).min(w - 1), py.saturating_sub(2), (py + 2).min(h - 1));
                let p_at = |x: usize, yy: usize| spread(&pm, &pm2, x, yy);
                fine = p_at(a0, b0).min(p_at(a1, b0)).min(p_at(a0, b1)).min(p_at(a1, b1)) * pixel_scale.max(1.0);
                if pixel_scale > 0.0 {
                    sd = sd.min(fine);
                }
            }
            // follows the local spread up to 1.6× in busy texture; in flat areas it bottoms out at
            // `floor` (keeps the pattern below the grain of clean skies). Less in deep shadows
            // and near white.
            let mut tex = (sd / tex_div).clamp(floor, tex_cap.max(floor));
            // grain and noise can hide a faint pattern, just not a strong one
            if noise_cap > 0.0 {
                let random = if coh_exp > 0.0 { coh.as_ref().map_or(1.0, |c| (1.0 - c[i]).powf(coh_exp)) } else { 1.0 };
                tex = tex.max((fine / tex_div).min(noise_cap) * random);
            }
            if stripes > 0.0
                && let Some(c) = &coh
            {
                let t = ((c[i] - 0.75) / 0.15).clamp(0.0, 1.0);
                tex = (tex * (1.0 - stripes * t * t * (3.0 - 2.0 * t))).max(floor);
            }
            let lum = y[i];
            let tone = if lum < 20.0 {
                lum / 20.0
            } else if lum > 240.0 {
                (255.0 - lum) / 15.0
            } else {
                1.0
            };
            let k = strength * tex * tone.max(0.15);
            mask_sum += k;
            let (tx, ty) = if rel > 1.0 { ((px as f32 / rel) as usize, (py as f32 / rel) as usize) } else { (px, py) };
            let mut d = k * public * wt[((ty + oy) % T) * T + (tx + ox) % T];
            if let Some(seed) = secret {
                d += k * share * secret_value(seed, (px as f32 / cell) as u64, (py as f32 / cell) as u64);
            }
            for c in 0..3 {
                let v = rgb[i * 3 + c] as f32 + d;
                rgb[i * 3 + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    mask_sum / (w * h) as f32
}

/// A random start for the tile grid, in tile cells (`WM_TILE_OFFSET=n` fixes it for tests).
fn tile_offset() -> (usize, usize) {
    if let Ok(v) = std::env::var("WM_TILE_OFFSET")
        && let Ok(n) = v.parse::<usize>()
    {
        return (n % T, n % T);
    }
    // whole chips only: a grid that starts part-way through a chip reads a little worse
    let r = rand_core::RngCore::next_u64(&mut rand_core::OsRng);
    (((r as usize) % CPS) * CHIP, (((r >> 32) as usize) % CPS) * CHIP)
}

/// How strongly `rgb` carries the secret mark from `seed` (#29): a z-score, about 0 ± 1 when the
/// mark isn't there (a little more after the alignment search); `SECRET_FOUND` or more is a find.
/// `rgb` must already be roughly lined up with the registered photo (`reg_w` × `reg_h`) at any
/// scale, e.g. straightened with the fingerprint's map; `covered` marks the pixels the copy
/// covers. The fingerprint's map is good to a few pixels, not to a fraction of a cell, so the
/// reader fine-tunes it: the best shift overall, then a shift per block of the picture, fitted
/// with a smooth (affine) correction, and one final score.
pub fn secret_z(rgb: &[u8], w: usize, h: usize, covered: Option<&[bool]>, reg_w: usize, reg_h: usize, seed: u64) -> f32 {
    secret_z_reach(rgb, w, h, covered, reg_w, reg_h, seed, 1.5)
}

/// [`secret_z`] with a wider alignment search, `reach` cells each way (for copies lined up only
/// roughly, e.g. by the layout fingerprint: #29). Wider searches score chance a little higher.
#[allow(clippy::too_many_arguments)]
pub fn secret_z_reach(rgb: &[u8], w: usize, h: usize, covered: Option<&[bool]>, reg_w: usize, reg_h: usize, seed: u64, reach: f32) -> f32 {
    if w < 8 || h < 8 || reg_w == 0 {
        return 0.0;
    }
    let s = w as f32 / reg_w as f32;
    let cell = secret_cell(reg_w, reg_h) * s;
    if cell < 2.0 {
        return 0.0;
    }
    let y = luma(rgb, w, h);
    // high-pass at the cell's scale, weighted by how quiet the photo is (as `residual`)
    let r_blur = (cell.round() as usize).clamp(2, 8);
    let b = box_blur(&y, w, h, r_blur);
    let r: Vec<f32> = y.iter().zip(&b).map(|(a, b)| (a - b).clamp(-6.0, 6.0)).collect();
    let sq: Vec<f32> = r.iter().map(|v| v * v).collect();
    let var = box_blur(&sq, w, h, 4);
    // the weighted residual summed over quarter-cells: a shift of the pattern by a quarter of a
    // cell is then one step in this grid
    const Q: usize = 4;
    let sub = cell / Q as f32;
    let (nsx, nsy) = ((w as f32 / sub).ceil() as usize + 1, (h as f32 / sub).ceil() as usize + 1);
    let mut grid = vec![0.0f32; nsx * nsy];
    for py in 0..h {
        let sy = (py as f32 / sub) as usize;
        for px in 0..w {
            let i = py * w + px;
            if covered.is_some_and(|c| !c.get(i).copied().unwrap_or(false)) {
                continue;
            }
            if let Some(g) = grid.get_mut(sy * nsx + (px as f32 / sub) as usize) {
                *g += r[i] / (var[i] + 2.25);
            }
        }
    }
    // a cell's value: the middle 2 × 2 of its 4 × 4 quarter-cells (its edges are blurred by
    // resizing and straightening)
    let at = |i: isize, j: isize| -> f32 {
        if i < 0 || j < 0 || i as usize >= nsx || j as usize >= nsy {
            return 0.0;
        }
        grid[j as usize * nsx + i as usize]
    };
    let value = |i: isize, j: isize| at(i + 1, j + 1) + at(i + 2, j + 1) + at(i + 1, j + 2) + at(i + 2, j + 2);
    let (ncx, ncy) = ((w as f32 / cell).ceil() as usize, (h as f32 / cell).ceil() as usize);
    let pattern: Vec<f32> = (0..ncy).flat_map(|cy| (0..ncx).map(move |cx| (cx, cy))).map(|(cx, cy)| secret_value(seed, cx as u64, cy as u64)).collect();
    // correlation over cells [cx0, cx1) × [cy0, cy1) with the pattern shifted by `off` quarter-cells
    let score = |cx0: usize, cx1: usize, cy0: usize, cy1: usize, off: &dyn Fn(usize, usize) -> (isize, isize)| -> f64 {
        let (mut dot, mut norm) = (0.0f64, 0.0f64);
        for cy in cy0..cy1 {
            for cx in cx0..cx1 {
                let (ox, oy) = off(cx, cy);
                let v = value((cx * Q) as isize + ox, (cy * Q) as isize + oy) as f64;
                dot += v * pattern[cy * ncx + cx] as f64;
                norm += v * v;
            }
        }
        if norm > 0.0 { dot / norm.sqrt() } else { 0.0 }
    };
    // 1. the best shift over the whole picture, up to `reach` cells each way
    let wide = reach > 1.5;
    let reach = (Q as f32 * reach.clamp(0.5, 8.0)).round() as isize;
    let mut best = (f64::MIN, 0isize, 0isize);
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let v = score(0, ncx, 0, ncy, &|_, _| (dx, dy));
            if v > best.0 {
                best = (v, dx, dy);
            }
        }
    }
    // 2. per block (6 × 6), the best shift within half a cell of that; blocks that find the
    // pattern clearly fit a smooth correction for the drift a slightly wrong map leaves
    let nb = 6usize;
    // within half a cell of the overall best; a wide search lets each block look further, so a
    // slightly wrong scale (a drift across the picture) can be fitted
    let near = if wide { reach / 2 } else { (Q / 2) as isize };
    let mut pts: Vec<(f64, f64, f64, f64, f64)> = Vec::new();
    for by in 0..nb {
        for bx in 0..nb {
            let (cx0, cx1, cy0, cy1) = (bx * ncx / nb, (bx + 1) * ncx / nb, by * ncy / nb, (by + 1) * ncy / nb);
            let mut bb = (f64::MIN, 0isize, 0isize);
            for dy in -near..=near {
                for dx in -near..=near {
                    let (ox, oy) = (best.1 + dx, best.2 + dy);
                    let v = score(cx0, cx1, cy0, cy1, &|_, _| (ox, oy));
                    if v > bb.0 {
                        bb = (v, ox, oy);
                    }
                }
            }
            if bb.0 >= 4.0 {
                pts.push(((cx0 + cx1) as f64 / 2.0, (cy0 + cy1) as f64 / 2.0, bb.1 as f64, bb.2 as f64, bb.0));
            }
        }
    }
    let fitted = match fit_affine(&pts) {
        Some((a, b)) => score(0, ncx, 0, ncy, &|cx, cy| {
            let (x, y) = (cx as f64, cy as f64);
            ((a[0] + a[1] * x + a[2] * y).round() as isize, (b[0] + b[1] * x + b[2] * y).round() as isize)
        }),
        None => f64::MIN,
    };
    best.0.max(fitted) as f32
}

/// Weighted least-squares fit of offset = c0 + c1·x + c2·y for both axes; None with fewer than
/// 4 points or a degenerate spread.
fn fit_affine(pts: &[(f64, f64, f64, f64, f64)]) -> Option<([f64; 3], [f64; 3])> {
    if pts.len() < 4 {
        return None;
    }
    let mut ata = [[0.0f64; 3]; 3];
    let (mut atx, mut aty) = ([0.0f64; 3], [0.0f64; 3]);
    for &(x, y, ox, oy, wt) in pts {
        let row = [1.0, x, y];
        for i in 0..3 {
            for j in 0..3 {
                ata[i][j] += wt * row[i] * row[j];
            }
            atx[i] += wt * row[i] * ox;
            aty[i] += wt * row[i] * oy;
        }
    }
    let solve = |b: [f64; 3]| -> Option<[f64; 3]> {
        let det = |m: &[[f64; 3]; 3]| m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
        let d = det(&ata);
        if d.abs() < 1e-9 {
            return None;
        }
        let mut out = [0.0; 3];
        for (k, o) in out.iter_mut().enumerate() {
            let mut m = ata;
            for (i, row) in m.iter_mut().enumerate() {
                row[k] = b[i];
            }
            *o = det(&m) / d;
        }
        Some(out)
    };
    Some((solve(atx)?, solve(aty)?))
}

/// Orientation coherence per pixel, 0 (no direction: noise, grain, foliage) to 1 (stripes, lines,
/// edges), from the gradient structure tensor averaged over a 9 × 9 window.
fn coherence(y: &[f32], w: usize, h: usize) -> Vec<f32> {
    let (mut xx, mut yy, mut xy) = (vec![0.0f32; w * h], vec![0.0f32; w * h], vec![0.0f32; w * h]);
    for py in 1..h.saturating_sub(1) {
        for px in 1..w.saturating_sub(1) {
            let i = py * w + px;
            let gx = (y[i + 1] - y[i - 1]) * 0.5;
            let gy = (y[i + w] - y[i - w]) * 0.5;
            xx[i] = gx * gx;
            yy[i] = gy * gy;
            xy[i] = gx * gy;
        }
    }
    let (xx, yy, xy) = (box_blur(&xx, w, h, 4), box_blur(&yy, w, h, 4), box_blur(&xy, w, h, 4));
    (0..w * h)
        .map(|i| {
            let tr = xx[i] + yy[i];
            if tr < 1.0 {
                return 0.0;
            }
            (((xx[i] - yy[i]).powi(2) + 4.0 * xy[i] * xy[i]).sqrt() / tr).clamp(0.0, 1.0)
        })
        .collect()
}

/// Bilinear resize of a float plane by factor `k`.
/// Resample `src` so the copy's tiling (scale `sc`, turned by `ang` radians) lines up with the
/// original tile grid: output pixel (u, v) reads source `sc · R(ang) · (u, v)`.
fn warp(src: &[f32], w: usize, h: usize, sc: f64, ang: f64) -> (Vec<f32>, usize, usize) {
    let (c, s) = (ang.cos() * sc, ang.sin() * sc);
    // the output covers the source's footprint (corners outside read as 0 = no signal)
    let corners = [(0.0, 0.0), (w as f64, 0.0), (0.0, h as f64), (w as f64, h as f64)];
    // inverse map: (u, v) = R(-ang)/sc · (x, y)
    let inv = |x: f64, y: f64| ((c * x + s * y) / (sc * sc), (-s * x + c * y) / (sc * sc));
    let (mut u0, mut v0, mut u1, mut v1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (x, y) in corners {
        let (u, v) = inv(x, y);
        u0 = u0.min(u);
        v0 = v0.min(v);
        u1 = u1.max(u);
        v1 = v1.max(v);
    }
    let (nw, nh) = (((u1 - u0).ceil() as usize).clamp(1, 8192), ((v1 - v0).ceil() as usize).clamp(1, 8192));
    let mut o = vec![0.0; nw * nh];
    for y in 0..nh {
        for x in 0..nw {
            let (u, v) = (x as f64 + u0, y as f64 + v0);
            let sx = c * u - s * v - 0.5;
            let sy = s * u + c * v - 0.5;
            if sx < 0.0 || sy < 0.0 || sx > (w - 1) as f64 || sy > (h - 1) as f64 {
                continue;
            }
            let (x0, fx) = (sx.floor() as usize, (sx - sx.floor()) as f32);
            let (y0, fy) = (sy.floor() as usize, (sy - sy.floor()) as f32);
            let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
            let a = src[y0 * w + x0] * (1.0 - fx) + src[y0 * w + x1] * fx;
            let b = src[y1 * w + x0] * (1.0 - fx) + src[y1 * w + x1] * fx;
            o[y * nw + x] = a * (1.0 - fy) + b * fy;
        }
    }
    (o, nw, nh)
}

/// High-pass residual: the image minus its blur, clipped (strong edges don't dominate).
fn residual(y: &[f32], w: usize, h: usize) -> Vec<f32> {
    let b = box_blur(y, w, h, CHIP);
    let r: Vec<f32> = y.iter().zip(&b).map(|(a, b)| (a - b).clamp(-6.0, 6.0)).collect();
    // `WM_RWEIGHT` (1.5): the noise floor of the weighting; 0 turns it off
    let floor = knob("WM_RWEIGHT", 1.5) as f32;
    if floor <= 0.0 {
        return r;
    }
    // weight each pixel by how quiet the photo is around it: in busy texture the photo's own
    // detail swamps the pattern, in quiet areas a small pattern reads cleanly. 1 / (local
    // variance + floor²) is the best linear weighting for noise that varies from place to place.
    let sq: Vec<f32> = r.iter().map(|v| v * v).collect();
    let var = box_blur(&sq, w, h, 4);
    let wts: Vec<f32> = var.iter().map(|v| 1.0 / (v + floor * floor)).collect();
    let mean = wts.iter().sum::<f32>() / wts.len().max(1) as f32;
    r.iter().zip(&wts).map(|(v, g)| v * g / mean.max(1e-9)).collect()
}

/// The repetition period (pixels) of the residual along x and y, from its autocorrelation:
/// the tile size times the scale the copy was resized by.
/// Candidate tile lattices of the repeating pattern in a residual, best first:
/// (tile size in pixels, angle in radians).
fn period(r: &[f32], w: usize, h: usize) -> Vec<(f64, f64)> {
    // work on a power-of-two crop (enough for several tiles at any expected scale)
    // the largest square that fits (up to 2048): it holds enough repeats of a big pattern and
    // measures the period finely (`WM_BIGWIN=0` restores the old power-of-two window for tests)
    let n = if knob("WM_BIGWIN", 1.0) > 0.0 { w.min(h).clamp(64, 2048) } else { 1024usize.min(w.next_power_of_two() / 2).min(h.next_power_of_two() / 2).max(64) };
    let (cw, ch) = (n.min(w), n.min(h));
    let mut buf = vec![Complex::new(0.0f32, 0.0); n * n];
    let mean = r.iter().sum::<f32>() / r.len() as f32;
    for y in 0..ch {
        for x in 0..cw {
            buf[y * n + x] = Complex::new(r[y * w + x] - mean, 0.0);
        }
    }
    fft2(&mut buf, n, false);
    // flatten the power spectrum against its local average: the photo's smooth spectrum drops
    // to ~1 everywhere, the tiling's spectral lines stay as spikes
    let ps: Vec<f32> = buf.iter().map(|v| v.norm_sqr()).collect();
    let sm = box_blur_wrap(&ps, n, 3);
    for (i, v) in buf.iter_mut().enumerate() {
        let q = ps[i] / sm[i].max(1e-12);
        // keep only the excess above the flat floor
        *v = Complex::new((q - 1.0).max(0.0), 0.0);
    }
    buf[0] = Complex::new(0.0, 0.0);
    fft2(&mut buf, n, true);
    let ni = n as isize;
    let ac = |dx: isize, dy: isize| buf[(dy.rem_euclid(ni) as usize) * n + dx.rem_euclid(ni) as usize].re;
    // the tiling is a square lattice: find its basis vector as the strongest peak of the 2-D
    // autocorrelation in a ring of plausible tile sizes (upper half-plane; it's symmetric).
    let (lo, hi) = (T as f64 * 0.2, (T as f64 * scale_max()).min(n as f64 / 2.0 - 2.0));
    let mut peaks: Vec<(f32, f64, f64)> = Vec::new();
    let hr = hi.ceil() as isize;
    for dy in 0..=hr {
        for dx in -hr..=hr {
            let r = ((dx * dx + dy * dy) as f64).sqrt();
            if r < lo || r > hi || (dy == 0 && dx < 0) {
                continue;
            }
            let v = ac(dx, dy);
            if (-1..=1).all(|j| (-1..=1).all(|i| (i == 0 && j == 0) || ac(dx + i, dy + j) < v)) {
                // sub-pixel peak (parabola per axis)
                let sub = |a: f32, b: f32, c: f32| {
                    let d = a - 2.0 * b + c;
                    if d.abs() > 1e-12 { (0.5 * (a - c) / d) as f64 } else { 0.0 }
                };
                let fx = dx as f64 + sub(ac(dx - 1, dy), v, ac(dx + 1, dy));
                let fy = dy as f64 + sub(ac(dx, dy - 1), v, ac(dx, dy + 1));
                peaks.push((v, fx, fy));
            }
        }
    }
    peaks.sort_by(|x, y| y.0.total_cmp(&x.0));
    peaks
        .into_iter()
        .take(4)
        .map(|(_, x, y)| {
            let len = (x * x + y * y).sqrt();
            // a square lattice looks the same every 90°: fold the angle into ±45°
            let ang = y.atan2(x).rem_euclid(std::f64::consts::FRAC_PI_2);
            let ang = if ang > std::f64::consts::FRAC_PI_4 { ang - std::f64::consts::FRAC_PI_2 } else { ang };
            (len, ang)
        })
        .collect()
}

/// Box blur with wrap-around (for spectra).
fn box_blur_wrap(src: &[f32], n: usize, r: usize) -> Vec<f32> {
    let k = (2 * r + 1) as f32;
    let mut t = vec![0.0; n * n];
    for y in 0..n {
        for x in 0..n {
            let mut s = 0.0;
            for d in 0..=2 * r {
                s += src[y * n + (x + n + d - r) % n];
            }
            t[y * n + x] = s / k;
        }
    }
    let mut o = vec![0.0; n * n];
    for y in 0..n {
        for x in 0..n {
            let mut s = 0.0;
            for d in 0..=2 * r {
                s += t[((y + n + d - r) % n) * n + x];
            }
            o[y * n + x] = s / k;
        }
    }
    o
}

fn fft2(buf: &mut [Complex<f32>], n: usize, inverse: bool) {
    let mut planner = FftPlanner::new();
    let f = if inverse { planner.plan_fft_inverse(n) } else { planner.plan_fft_forward(n) };
    for row in buf.chunks_mut(n) {
        f.process(row);
    }
    let mut col = vec![Complex::new(0.0, 0.0); n];
    for x in 0..n {
        for y in 0..n {
            col[y] = buf[y * n + x];
        }
        f.process(&mut col);
        for y in 0..n {
            buf[y * n + x] = col[y];
        }
    }
}

/// What the detector found.
#[derive(Debug, Clone, Default)]
pub struct Detection {
    pub id: Option<u64>,
    /// Sync peak strength (z-score over the correlation surface).
    pub sync_z: f32,
    /// The scale the copy was found at (copy size / original size).
    pub scale: f64,
    /// The angle the copy was turned by (degrees).
    pub angle: f64,
    /// Coded bits the error-correcting code put right.
    pub corrected: u32,
    /// The tile grid's offset in the copy (tile pixels, at the scale found), as `embed_at` takes
    /// it: for a copy that isn't cropped, the offset the photo was framed with (#29).
    pub tile_at: (usize, usize),
}

/// Fold a residual onto the tile: sum every pixel into its position modulo T.
fn fold(r: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut f = vec![0.0; T * T];
    for y in 0..h {
        for x in 0..w {
            f[(y % T) * T + x % T] += r[y * w + x];
        }
    }
    f
}

/// Find the ID in an RGB copy (any size, cropped, turned or photographed at an angle): read
/// the whole picture, and if that fails, overlapping windows of it. A photo taken at a slant
/// is stretched unevenly (nearer parts bigger), but over a window it is close to a plain
/// resize-and-turn, which the reader undoes.
pub fn detect(rgb: &[u8], w: usize, h: usize) -> Detection {
    let whole = detect_quick(rgb, w, h);
    if whole.id.is_some() {
        return whole;
    }
    detect_windows(rgb, w, h, whole)
}

/// The second half of [`detect`]: overlapping windows of the picture, after the whole picture
/// (`whole`, from [`detect_quick`]) didn't read. Separate so a caller can try something cheaper
/// in between (Verify looks the copy up by its fingerprint first: #40).
pub fn detect_windows(rgb: &[u8], w: usize, h: usize, whole: Detection) -> Detection {
    let mut best = whole;
    // `WM_WIN2=1` adds a finer grid of smaller windows (for strongly slanted phone shots, where
    // the scale changes faster across the picture)
    let grids: &[(f64, usize)] = if knob("WM_WIN2", 0.0) > 0.0 { &[(0.55, 3), (0.38, 4)] } else { &[(0.55, 3)] };
    for &(frac, n) in grids {
        let (ww, wh) = ((w as f64 * frac) as usize, (h as f64 * frac) as usize);
        if ww < 160 || wh < 160 {
            continue;
        }
        for j in 0..n {
            for i in 0..n {
                let (x0, y0) = ((w - ww) * i / (n - 1), (h - wh) * j / (n - 1));
                let mut sub = Vec::with_capacity(ww * wh * 3);
                for y in y0..y0 + wh {
                    sub.extend_from_slice(&rgb[(y * w + x0) * 3..(y * w + x0 + ww) * 3]);
                }
                let d = detect_one(&sub, ww, wh);
                if d.id.is_some() {
                    return d;
                } else if d.sync_z > best.sync_z {
                    best = Detection { id: None, ..d };
                }
            }
        }
    }
    best
}

/// [`detect`] on the whole picture only, without the windowed search for strongly slanted
/// phone shots: much faster on a photo that carries no watermark, where `detect` tries every
/// window before giving up. For the check before framing (#22), where a phone shot of a framed
/// photo is rare and the fingerprint check backs it up.
pub fn detect_quick(rgb: &[u8], w: usize, h: usize) -> Detection {
    detect_luma(&luma(rgb, w, h), w, h)
}

fn detect_one(rgb: &[u8], w: usize, h: usize) -> Detection {
    detect_luma(&luma(rgb, w, h), w, h)
}

/// Read a brightness plane: find candidate scales and turns, fold, find the sync and decode.
fn detect_luma(y: &[f32], w: usize, h: usize) -> Detection {
    let t_all = std::time::Instant::now();
    let r0 = residual(y, w, h);
    // candidate scales: from the repetition period, plus the unscaled case and, for a photo-sized
    // pattern, the scale it was framed at if this copy is still the framed size (weakly marked
    // photos, e.g. dark and noisy ones, may not show their period clearly)
    let mut cands: Vec<(f64, f64)> = vec![(1.0, 0.0)];
    // the scale rule now, and the fully photo-sized rule photos were framed with before (#12)
    for own in [pattern_scale(w.max(h)) as f64, w.max(h) as f64 / REL_BASE as f64] {
        if relative_pattern() && own > 1.0 && own <= scale_max() && !cands.iter().any(|c| (c.0 - own).abs() < 1e-6) {
            cands.push((own, 0.0));
        }
    }
    for (p, ang) in period(&r0, w, h) {
        // a period can also be read at half / double the tile (harmonics), or along the
        // lattice diagonal (√2 longer, 45° off)
        for (m, da) in [(1.0, 0.0), (2.0, 0.0), (0.5, 0.0), (std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_PI_4)] {
            let s = p * m / T as f64;
            let mut a = (ang + da).rem_euclid(std::f64::consts::FRAC_PI_2);
            if a > std::f64::consts::FRAC_PI_4 {
                a -= std::f64::consts::FRAC_PI_2;
            }
            if (0.2..=scale_max()).contains(&s) && !cands.iter().any(|c| (c.0 - s).abs() < 0.002 * s && (c.1 - a).abs() < 0.002) {
                cands.push((s, a));
            }
        }
    }
    let scr = scramble();
    let sync = pattern(0);
    let mut sync_f: Vec<Complex<f32>> = sync.iter().map(|v| Complex::new(*v, 0.0)).collect();
    fft2(&mut sync_f, T, false);
    let n_peaks = knob("WM_PEAKS", 1.0) as usize;
    // undo a candidate scale and turn, fold onto the tile, and correlate with the sync pattern
    let eval0 = |s2: f64, ang: f64| -> Align {
        let (rs, rw, rh) = if (s2 - 1.0).abs() < 1e-6 && ang == 0.0 { (y.to_vec(), w, h) } else { warp(y, w, h, s2, ang) };
        let r = residual(&rs, rw, rh);
        let f = fold(&r, rw, rh);
        let mut a: Vec<Complex<f32>> = f.iter().map(|v| Complex::new(*v, 0.0)).collect();
        fft2(&mut a, T, false);
        for (x, y2) in a.iter_mut().zip(&sync_f) {
            *x *= y2.conj();
        }
        fft2(&mut a, T, true);
        let vals: Vec<f32> = a.iter().map(|c| c.re).collect();
        let mean = vals.iter().sum::<f32>() / vals.len() as f32;
        let sd = (vals.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / vals.len() as f32).sqrt().max(1e-9);
        // the strongest few peaks, at least 3 px apart (around the tile)
        let mut order: Vec<usize> = (0..vals.len()).collect();
        order.sort_by(|i, j| vals[*j].total_cmp(&vals[*i]));
        let mut peaks: Vec<(usize, usize)> = Vec::new();
        for i in order {
            let (px, py) = (i % T, i / T);
            let near = |a: usize, b: usize| a.abs_diff(b).min(T - a.abs_diff(b)) < 3;
            if peaks.iter().all(|(qx, qy)| !(near(px, *qx) && near(py, *qy))) {
                peaks.push((px, py));
            }
            if peaks.len() >= n_peaks.max(1) {
                break;
            }
        }
        let z = (vals[peaks[0].1 * T + peaks[0].0] - mean) / sd;
        Align { z, s: s2, ang, f, peaks }
    };
    // WM_PROFILE=1: time each alignment on stderr
    let prof = std::env::var_os("WM_PROFILE").is_some();
    let eval = |s2: f64, ang: f64| -> Align {
        let t0 = std::time::Instant::now();
        let a = eval0(s2, ang);
        if prof {
            eprintln!("    eval scale {s2:.4} angle {:.2}°: z {:.1} in {:.2?}", ang.to_degrees(), a.z, t0.elapsed());
        }
        a
    };
    let mut tried: Vec<Align> = Vec::new();
    if knob("WM_REFINE", 0.0) > 0.0 {
        // coarse look at every candidate, then refine the best few in two finer passes
        let mut first: Vec<Align> = cands.iter().map(|&(s, ang)| eval(s, ang)).collect();
        first.sort_by(|a, b| b.z.total_cmp(&a.z));
        let keep = knob("WM_REFINE", 0.0) as usize;
        for start in first.iter().take(keep) {
            let mut best = (start.z, start.s, start.ang);
            for (span, step) in [(0.009f64, 0.003f64), (0.0024, 0.0006)] {
                let base = best.1;
                let k = (span / step).round() as i32;
                for i in -k..=k {
                    if i == 0 {
                        continue;
                    }
                    let e = eval(base * (1.0 + i as f64 * step), best.2);
                    if e.z > best.0 {
                        best = (e.z, e.s, e.ang);
                    }
                    tried.push(e);
                }
            }
            if knob("WM_ANGLE_REFINE", 0.0) > 0.0 {
                let base = best.2;
                for d in [-0.4f64, -0.2, -0.1, 0.1, 0.2, 0.4] {
                    let e = eval(best.1, base + d.to_radians());
                    if e.z > best.0 {
                        best = (e.z, e.s, e.ang);
                    }
                    tried.push(e);
                }
            }
        }
        tried.extend(first);
    } else {
        // every candidate alignment is independent: try them on all cores (#22). Contiguous chunks
        // keep the order, so the result doesn't depend on the number of threads.
        let jobs: Vec<(f64, f64)> = cands.iter().flat_map(|&(s, ang)| [0.0f64, -0.004, 0.004].map(|fine| (s * (1.0 + fine), ang))).collect();
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8).min(jobs.len().max(1));
        let per = jobs.len().div_ceil(threads).max(1);
        let eval = &eval;
        let parts: Vec<Vec<Align>> = std::thread::scope(|sc| {
            let hs: Vec<_> = jobs.chunks(per).map(|c| sc.spawn(move || c.iter().map(|&(s, a)| eval(s, a)).collect::<Vec<_>>())).collect();
            hs.into_iter().map(|h| h.join().unwrap_or_default()).collect()
        });
        tried.extend(parts.into_iter().flatten());
    }
    // decode the strongest alignments (each at its strongest peaks); the first whose check passes wins
    tried.sort_by(|a, b| b.z.total_cmp(&a.z));
    let max_decodes = knob("WM_DECODES", MAX_DECODES as f64) as usize;
    for a in tried.iter().take(max_decodes) {
        if a.z < Z_MIN {
            break;
        }
        for &(dx, dy) in &a.peaks {
            if let Some((id, corrected)) = decode_tile(&a.f, dx, dy, &scr) {
                return Detection { id: Some(id), sync_z: a.z, scale: a.s, angle: a.ang.to_degrees(), corrected, tile_at: ((T - dx % T) % T, (T - dy % T) % T) };
            }
        }
    }
    if prof {
        eprintln!("  detect {w}×{h}: {} alignments, none decodes, {:.2?}", tried.len(), t_all.elapsed());
    }
    let (z, s2, ang) = tried.first().map_or((0.0, 1.0, 0.0), |t| (t.z, t.s, t.ang));
    Detection { id: None, sync_z: z, scale: s2, angle: ang.to_degrees(), corrected: 0, tile_at: (0, 0) }
}

/// One alignment tried by the reader.
struct Align {
    z: f32,
    s: f64,
    ang: f64,
    f: Vec<f32>,
    peaks: Vec<(usize, usize)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every photo's tile starts somewhere else (#29), and the reader reports where.
    #[test]
    fn tile_offsets_differ_and_are_found() {
        set_id_bits(64);
        let (w, h) = (640usize, 480usize);
        let mut st = 3u64;
        let base: Vec<u8> = (0..w * h * 3)
            .map(|_| {
                st = splitmix(st);
                90 + (st % 80) as u8
            })
            .collect();
        let offsets: Vec<(usize, usize)> = (0..8).map(|_| tile_offset()).collect();
        assert!(offsets.iter().any(|o| *o != offsets[0]), "random per photo: {offsets:?}");
        assert!(offsets.iter().all(|o| o.0 % CHIP == 0 && o.1 % CHIP == 0), "whole chips: {offsets:?}");
        for off in [(0, 0), (12, 40), (100, 4)] {
            let mut img = base.clone();
            embed_at(&mut img, w, h, 0x0123_4567_89ab_cdef, STRENGTH, off);
            let d = detect(&img, w, h);
            assert_eq!(d.id, Some(0x0123_4567_89ab_cdef));
            assert_eq!(d.tile_at, off);
        }
    }

    /// The code corrects noisy soft values and the patterns are orthogonal.
    #[test]
    fn code_corrects_noise_and_patterns_are_orthogonal() {
        set_id_bits(64);
        let id = 0x0123_4567_89ab_cdef;
        let code = conv_encode(&message(id));
        assert_eq!(code.len(), coded_bits());
        // ±1 per coded bit plus heavy Gaussian-ish noise: about 1 in 6 hard decisions wrong
        let mut st = 7u64;
        let mut noise = || {
            (0..12)
                .map(|_| {
                    st = splitmix(st);
                    (st >> 11) as f32 / (1u64 << 53) as f32
                })
                .sum::<f32>()
                - 6.0
        };
        let soft: Vec<f32> = code.iter().map(|b| if *b == 1 { 1.0 } else { -1.0 } + noise()).collect();
        let wrong = soft.iter().zip(&code).filter(|(c, b)| (**c > 0.0) != (**b == 1)).count();
        assert!(wrong > coded_bits() / 10, "test should be noisy: {wrong}");
        let msg = viterbi(&soft, message_bits());
        assert_eq!(msg, message(id), "{wrong} hard errors should be corrected");
        let scr = scramble();
        let (a, b) = (chips(0, &scr), chips(5, &scr));
        assert_eq!(a.iter().zip(&b).map(|(x, y)| x * y).sum::<f32>(), 0.0);
        let rows: std::collections::HashSet<usize> = (0..=coded_bits()).map(row).collect();
        assert_eq!(rows.len(), coded_bits() + 1, "every pattern has its own row");
    }

    /// A textured picture marked with an ID reads back after JPEG-like damage; unmarked reads nothing.
    #[test]
    fn marks_read_back_and_unmarked_reads_nothing() {
        set_id_bits(64);
        let (w, h) = (600usize, 400usize);
        let mut st = 3u64;
        let base: Vec<u8> = (0..w * h * 3)
            .map(|i| {
                st = splitmix(st);
                (100 + ((i / 3) % w) as u64 / 8 + (st % 40)) as u8
            })
            .collect();
        let mut marked = base.clone();
        embed(&mut marked, w, h, 0xfeed_beef_0bad_cafe, 4.5);
        let d = detect(&marked, w, h);
        assert_eq!(d.id, Some(0xfeed_beef_0bad_cafe), "{d:?}");
        assert_eq!(detect(&base, w, h).id, None);
    }

    /// #19: grain and fine ribbing are not cover for a strong pattern. On a grainy, ribbed grey
    /// wall the mark stays faint (it was ~7 levels RMS before), and it still reads.
    #[test]
    fn grainy_and_ribbed_walls_get_a_faint_mark() {
        set_id_bits(64);
        let (w, h) = (900usize, 600usize);
        let mut st = 11u64;
        let wall: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                st = splitmix(st);
                let (x, y) = (i % w, i / w);
                // vertical ribs every 6 px with light grain on the left, heavy film grain on the right, a soft gradient
                let rib = if x < w / 2 && x % 6 < 3 { 40.0 } else { 0.0 };
                let grain = if x < w / 2 { (st % 9) as f32 - 4.0 } else { (st % 25) as f32 - 12.0 };
                let v = (110.0 + y as f32 / 20.0 + rib + grain).clamp(0.0, 255.0) as u8;
                [v, v, v]
            })
            .collect();
        let mut marked = wall.clone();
        embed(&mut marked, w, h, 0x0123_4567_89ab_cdef, STRENGTH);
        let n = (w * h) as f64;
        let diff: Vec<f64> = marked.iter().zip(&wall).step_by(3).map(|(a, b)| *a as f64 - *b as f64).collect();
        let mean = diff.iter().sum::<f64>() / n;
        let rms = (diff.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / n).sqrt();
        assert!(rms < 2.5, "the mark changed the wall by {rms:.2} levels RMS");
        // the ribbed half on its own: regular stripes get very little (about 3 levels before)
        let half: Vec<f64> = (0..h).flat_map(|y| (0..w / 2).map(move |x| (y, x))).map(|(y, x)| marked[(y * w + x) * 3] as f64 - wall[(y * w + x) * 3] as f64).collect();
        let m = half.iter().sum::<f64>() / half.len() as f64;
        let rib_rms = (half.iter().map(|d| (d - m).powi(2)).sum::<f64>() / half.len() as f64).sqrt();
        assert!(rib_rms < 1.5, "the mark changed the ribbed half by {rib_rms:.2} levels RMS");
        assert_eq!(detect(&marked, w, h).id, Some(0x0123_4567_89ab_cdef));
    }
}
