//! Content fingerprint: the photo's own distinctive points, so a copy can be matched to its
//! record even when the watermark is gone.
//!
//! The photo is scaled to a standard size (long edge [`CANON`]) and looked at in a pyramid of
//! smaller versions. At each size, corner-like points (Harris) are picked, spread out so they
//! don't all crowd onto one busy area. Each point gets an orientation (from where the brightness
//! around it leans) and a 256-bit description: 256 brightness comparisons between pairs of
//! nearby spots, turned to match the orientation (rotated BRIEF, as in ORB). The description
//! survives resizing, turning, JPEG, noise and tone changes.
//!
//! Matching pairs up points whose descriptions are close (Hamming distance), then keeps only
//! pairs that agree on one geometric transform (RANSAC, then a least-squares affine fit). The
//! number of agreeing pairs is the score. Unrelated photos produce a handful of chance pairs
//! that agree with nothing; a copy produces dozens to hundreds.

use image::RgbImage;

/// Long edge of the standard size every photo is fingerprinted at.
pub const CANON: usize = 1024;
/// Pyramid levels, each [`STEP`] times smaller than the last.
const LEVELS: usize = 6;
const STEP: f32 = 1.3;
/// Points kept per photo.
pub const MAX_POINTS: usize = 600;
/// Pixels kept clear of the edge at each level (the rotated sampling patch must fit).
const BORDER: usize = 22;
/// Orientation patch radius.
const ORIENT_R: isize = 15;

/// One distinctive point.
#[derive(Clone, Debug, PartialEq)]
pub struct Keypoint {
    /// Position in the standard-size image (pixels).
    pub x: f32,
    pub y: f32,
    /// Patch size in standard-size pixels (31 × the level's scale).
    pub size: f32,
    /// Orientation (radians).
    pub angle: f32,
    /// Corner strength.
    pub response: f32,
    /// 256 brightness comparisons.
    pub desc: [u64; 4],
}

/// A photo's fingerprint.
#[derive(Clone, Debug, PartialEq)]
pub struct Fingerprint {
    /// Standard size the points are measured in.
    pub width: u32,
    pub height: u32,
    pub points: Vec<Keypoint>,
}

/// The result of comparing two fingerprints.
#[derive(Clone, Debug)]
pub struct Match {
    /// Point pairs that agree on one transform: the score.
    pub inliers: usize,
    /// Point pairs with close descriptions before the geometric check.
    pub candidates: usize,
    /// Cells of an 8 × 8 grid over the first picture that hold at least one agreeing point:
    /// a real copy agrees all over, chance agreements cluster on a few repeated objects.
    pub cells: usize,
    /// Affine map from the first fingerprint's points to the second's
    /// `[a, b, c, d, e, f]`: x' = a·x + b·y + c, y' = d·x + e·y + f.
    pub transform: [f64; 6],
    /// Perspective map from the first fingerprint's points to the second's,
    /// `[h0 … h7]`: x' = (h0·x + h1·y + h2) / (h6·x + h7·y + 1), y' = (h3·x + h4·y + h5) / (same).
    /// Fitted to the agreeing pairs; it captures a photo of a screen taken at a slant, which an
    /// affine map can't.
    pub homography: [f64; 8],
}

impl Match {
    /// Whether the two fingerprints are the same photo.
    pub fn is_same(&self) -> bool {
        self.inliers >= MIN_INLIERS && self.cells >= MIN_CELLS
    }

    /// The scale of the transform (second photo relative to the first, geometric mean).
    pub fn scale(&self) -> f64 {
        let [a, b, _, d, e, _] = self.transform;
        (a * e - b * d).abs().sqrt()
    }

    /// The turn of the transform (degrees).
    pub fn angle(&self) -> f64 {
        let [a, _, _, d, _, _] = self.transform;
        d.atan2(a).to_degrees()
    }
}

/// "The same photo" needs at least this many agreeing point pairs...
pub const MIN_INLIERS: usize = 12;
/// ...spread over at least this many cells of the 8 × 8 grid. Chosen from tests on real and
/// benchmark photos: chance agreements between unrelated photos reached 18 pairs but never more than 3
/// cells; real copies covered 6 to 48.
pub const MIN_CELLS: usize = 6;

#[derive(Clone)]
struct Gray {
    w: usize,
    h: usize,
    d: Vec<f32>,
}

impl Gray {
    fn at(&self, x: isize, y: isize) -> f32 {
        let x = x.clamp(0, self.w as isize - 1) as usize;
        let y = y.clamp(0, self.h as isize - 1) as usize;
        self.d[y * self.w + x]
    }
}

fn gaussian(src: &Gray, sigma: f32) -> Gray {
    let r = (sigma * 3.0).ceil() as isize;
    let k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let ks: f32 = k.iter().sum();
    let k: Vec<f32> = k.iter().map(|v| v / ks).collect();
    let (w, h) = (src.w, src.h);
    let mut t = vec![0.0; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut s = 0.0;
            for (j, kv) in k.iter().enumerate() {
                s += kv * src.at(x as isize + j as isize - r, y as isize);
            }
            t[y * w + x] = s;
        }
    }
    let tg = Gray { w, h, d: t };
    let mut o = vec![0.0; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut s = 0.0;
            for (j, kv) in k.iter().enumerate() {
                s += kv * tg.at(x as isize, y as isize + j as isize - r);
            }
            o[y * w + x] = s;
        }
    }
    Gray { w, h, d: o }
}

/// Bilinear resize (blur first when shrinking).
fn resize(src: &Gray, nw: usize, nh: usize) -> Gray {
    let k = nw as f32 / src.w as f32;
    let s = if k < 1.0 { gaussian(src, 0.5 / k) } else { src.clone() };
    let mut d = vec![0.0; nw * nh];
    for y in 0..nh {
        let sy = ((y as f32 + 0.5) * src.h as f32 / nh as f32 - 0.5).max(0.0);
        let (y0, fy) = (sy.floor() as isize, sy - sy.floor());
        for x in 0..nw {
            let sx = ((x as f32 + 0.5) * src.w as f32 / nw as f32 - 0.5).max(0.0);
            let (x0, fx) = (sx.floor() as isize, sx - sx.floor());
            let a = s.at(x0, y0) * (1.0 - fx) + s.at(x0 + 1, y0) * fx;
            let b = s.at(x0, y0 + 1) * (1.0 - fx) + s.at(x0 + 1, y0 + 1) * fx;
            d[y * nw + x] = a * (1.0 - fy) + b * fy;
        }
    }
    Gray { w: nw, h: nh, d }
}

/// Deterministic random numbers for the comparison pattern and RANSAC.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn normal(&mut self) -> f64 {
        let (u, v) = (self.unit().max(1e-12), self.unit());
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
    }
}

/// The 256 comparison pairs: spots around the point, Gaussian-spread, within ±13 px.
fn pairs() -> Vec<[f32; 4]> {
    let mut r = Rng(0x4652_414d_4553_4650); // "FRAMESFP"
    (0..256).map(|_| std::array::from_fn(|_| (r.normal() * 31.0 / 5.0).clamp(-13.0, 13.0) as f32)).collect()
}

/// Fingerprint a copy being checked (standard size, [`MAX_POINTS`] points).
pub fn fingerprint(img: &RgbImage) -> Fingerprint {
    fingerprint_at(img, CANON, MAX_POINTS, LEVELS)
}

/// Fingerprint a photo being registered: twice the standard size (when the photo is that big)
/// with more points and levels, so a tightly cropped, enlarged copy still finds fine detail to
/// match against.
pub fn reference(img: &RgbImage) -> Fingerprint {
    let long = img.width().max(img.height()) as usize;
    let canon = (2 * CANON).min(long.max(CANON));
    fingerprint_at(img, canon, 2 * MAX_POINTS + MAX_POINTS / 2, LEVELS + 3)
}

/// Fingerprint at long edge `canon` with up to `max_points` points over `levels` sizes.
pub fn fingerprint_at(img: &RgbImage, canon: usize, max_points: usize, levels: usize) -> Fingerprint {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let luma = Gray { w, h, d: img.pixels().map(|p| 0.299 * p.0[0] as f32 + 0.587 * p.0[1] as f32 + 0.114 * p.0[2] as f32).collect() };
    let k = canon as f32 / w.max(h) as f32;
    let (cw, ch) = (((w as f32 * k).round() as usize).max(1), ((h as f32 * k).round() as usize).max(1));
    let mut level = resize(&luma, cw, ch);
    let pairs = pairs();
    let total_weight: f32 = (0..levels).map(|l| STEP.powi(-(l as i32))).sum();
    let mut points = Vec::new();
    for l in 0..levels {
        if l > 0 {
            let (nw, nh) = ((level.w as f32 / STEP).round() as usize, (level.h as f32 / STEP).round() as usize);
            if nw < 2 * BORDER + 8 || nh < 2 * BORDER + 8 {
                break;
            }
            level = resize(&level, nw, nh);
        }
        let budget = (max_points as f32 * STEP.powi(-(l as i32)) / total_weight).round() as usize;
        // this level's pixels → standard-size pixels
        let scale = cw as f32 / level.w as f32;
        points.extend(level_points(&level, budget, scale, &pairs));
    }
    Fingerprint { width: cw as u32, height: ch as u32, points }
}

/// Pick, orient and describe the strongest spread-out corners of one pyramid level. `scale`
/// converts this level's pixels to standard-size pixels.
fn level_points(img: &Gray, budget: usize, scale: f32, pairs: &[[f32; 4]]) -> Vec<Keypoint> {
    let (w, h) = (img.w, img.h);
    let s = gaussian(img, 1.0);
    let (mut ixx, mut iyy, mut ixy) = (vec![0.0; w * h], vec![0.0; w * h], vec![0.0; w * h]);
    for y in 0..h as isize {
        for x in 0..w as isize {
            let gx = (s.at(x + 1, y) - s.at(x - 1, y)) * 0.5;
            let gy = (s.at(x, y + 1) - s.at(x, y - 1)) * 0.5;
            let i = y as usize * w + x as usize;
            ixx[i] = gx * gx;
            iyy[i] = gy * gy;
            ixy[i] = gx * gy;
        }
    }
    let (sxx, syy, sxy) = (gaussian(&Gray { w, h, d: ixx }, 1.5), gaussian(&Gray { w, h, d: iyy }, 1.5), gaussian(&Gray { w, h, d: ixy }, 1.5));
    let resp: Vec<f32> = (0..w * h)
        .map(|i| {
            let (a, b, c) = (sxx.d[i], syy.d[i], sxy.d[i]);
            a * b - c * c - 0.04 * (a + b) * (a + b)
        })
        .collect();
    let rmax = resp.iter().copied().fold(0.0f32, f32::max);
    let thr = (rmax * 1e-5).max(1e-3);
    let rg = Gray { w, h, d: resp };
    let mut cands: Vec<(f32, usize, usize)> = Vec::new();
    for y in BORDER..h.saturating_sub(BORDER) {
        for x in BORDER..w.saturating_sub(BORDER) {
            let v = rg.d[y * w + x];
            if v <= thr {
                continue;
            }
            let peak = (-2..=2isize).all(|j| (-2..=2isize).all(|i| (i == 0 && j == 0) || rg.at(x as isize + i, y as isize + j) < v));
            if peak {
                cands.push((v, x, y));
            }
        }
    }
    cands.sort_by(|a, b| b.0.total_cmp(&a.0));
    // spread: no two kept points closer than `min_d` at this level
    let min_d = 6.0f32;
    let mut kept: Vec<(usize, usize, f32)> = Vec::new();
    for (v, x, y) in cands {
        if kept.len() >= budget {
            break;
        }
        if kept.iter().all(|(kx, ky, _)| {
            let (dx, dy) = (*kx as f32 - x as f32, *ky as f32 - y as f32);
            dx * dx + dy * dy >= min_d * min_d
        }) {
            kept.push((x, y, v));
        }
    }
    let d = gaussian(img, 2.0);
    kept.into_iter()
        .map(|(x, y, v)| {
            let (mut m10, mut m01) = (0.0f32, 0.0f32);
            for j in -ORIENT_R..=ORIENT_R {
                for i in -ORIENT_R..=ORIENT_R {
                    if i * i + j * j <= ORIENT_R * ORIENT_R {
                        let p = s.at(x as isize + i, y as isize + j);
                        m10 += i as f32 * p;
                        m01 += j as f32 * p;
                    }
                }
            }
            let angle = m01.atan2(m10);
            let (c, sn) = (angle.cos(), angle.sin());
            let mut desc = [0u64; 4];
            for (b, p) in pairs.iter().enumerate() {
                let rot = |px: f32, py: f32| ((x as f32 + c * px - sn * py).round() as isize, (y as f32 + sn * px + c * py).round() as isize);
                let (ax, ay) = rot(p[0], p[1]);
                let (bx, by) = rot(p[2], p[3]);
                if d.at(ax, ay) < d.at(bx, by) {
                    desc[b / 64] |= 1 << (b % 64);
                }
            }
            Keypoint { x: (x as f32 + 0.5) * scale - 0.5, y: (y as f32 + 0.5) * scale - 0.5, size: 31.0 * scale, angle, response: v, desc }
        })
        .collect()
}

fn hamming(a: &[u64; 4], b: &[u64; 4]) -> u32 {
    (0..4).map(|i| (a[i] ^ b[i]).count_ones()).sum()
}

/// Least-squares affine fit taking `from` points to `to` points.
fn fit_affine(from: &[(f64, f64)], to: &[(f64, f64)]) -> Option<[f64; 6]> {
    if from.len() < 3 {
        return None;
    }
    // normal equations: M · [a b c] = vx, M · [d e f] = vy, M = Σ [x y 1]ᵀ[x y 1]
    let mut m = [[0.0f64; 3]; 3];
    let (mut vx, mut vy) = ([0.0f64; 3], [0.0f64; 3]);
    for (&(x, y), &(u, v)) in from.iter().zip(to) {
        let r = [x, y, 1.0];
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += r[i] * r[j];
            }
            vx[i] += r[i] * u;
            vy[i] += r[i] * v;
        }
    }
    let p = solve3(m, vx)?;
    let q = solve3(m, vy)?;
    Some([p[0], p[1], p[2], q[0], q[1], q[2]])
}

/// Least-squares perspective map taking `from` points to `to` points (normalised DLT with the
/// last entry fixed at 1).
fn fit_homography(from: &[(f64, f64)], to: &[(f64, f64)]) -> Option<[f64; 8]> {
    if from.len() < 8 {
        return None;
    }
    // normalise each set: centroid at 0, mean distance √2
    let norm = |p: &[(f64, f64)]| {
        let n = p.len() as f64;
        let (cx, cy) = (p.iter().map(|q| q.0).sum::<f64>() / n, p.iter().map(|q| q.1).sum::<f64>() / n);
        let d = p.iter().map(|q| (q.0 - cx).hypot(q.1 - cy)).sum::<f64>() / n;
        let k = if d > 1e-9 { std::f64::consts::SQRT_2 / d } else { 1.0 };
        (cx, cy, k)
    };
    let (fx, fy, fk) = norm(from);
    let (tx, ty, tk) = norm(to);
    let mut m = [[0.0f64; 9]; 8];
    for (&(x, y), &(u, v)) in from.iter().zip(to) {
        let (x, y, u, v) = ((x - fx) * fk, (y - fy) * fk, (u - tx) * tk, (v - ty) * tk);
        for row in [[x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y, u], [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y, v]] {
            for i in 0..8 {
                for j in 0..9 {
                    m[i][j] += row[i] * row[j];
                }
            }
        }
    }
    // Gauss–Jordan on the 8 × 8 normal equations
    for c in 0..8 {
        let piv = (c..8).max_by(|a, b| m[*a][c].abs().total_cmp(&m[*b][c].abs()))?;
        m.swap(c, piv);
        if m[c][c].abs() < 1e-12 {
            return None;
        }
        for r in 0..8 {
            if r != c {
                let f = m[r][c] / m[c][c];
                for k in c..9 {
                    m[r][k] -= f * m[c][k];
                }
            }
        }
    }
    let hn: [f64; 8] = std::array::from_fn(|i| m[i][8] / m[i][i]);
    // undo the normalisation: H = T_to⁻¹ · Hn · T_from
    let hn3 = [[hn[0], hn[1], hn[2]], [hn[3], hn[4], hn[5]], [hn[6], hn[7], 1.0]];
    let tf = [[fk, 0.0, -fk * fx], [0.0, fk, -fk * fy], [0.0, 0.0, 1.0]];
    let tti = [[1.0 / tk, 0.0, tx], [0.0, 1.0 / tk, ty], [0.0, 0.0, 1.0]];
    let mul = |a: [[f64; 3]; 3], b: [[f64; 3]; 3]| -> [[f64; 3]; 3] { std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum())) };
    let h = mul(tti, mul(hn3, tf));
    if h[2][2].abs() < 1e-12 {
        return None;
    }
    let s = h[2][2];
    Some([h[0][0] / s, h[0][1] / s, h[0][2] / s, h[1][0] / s, h[1][1] / s, h[1][2] / s, h[2][0] / s, h[2][1] / s])
}

/// Invert a perspective map (as 8 numbers with the ninth fixed at 1).
pub fn invert_homography(h: &[f64; 8]) -> Option<[f64; 8]> {
    let m = [[h[0], h[1], h[2]], [h[3], h[4], h[5]], [h[6], h[7], 1.0]];
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if det.abs() < 1e-15 {
        return None;
    }
    let c = |r1: usize, c1: usize, r2: usize, c2: usize| m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1];
    let inv = [[c(1, 1, 2, 2), -c(0, 1, 2, 2), c(0, 1, 1, 2)], [-c(1, 0, 2, 2), c(0, 0, 2, 2), -c(0, 0, 1, 2)], [c(1, 0, 2, 1), -c(0, 0, 2, 1), c(0, 0, 1, 1)]];
    let s = inv[2][2];
    if s.abs() < 1e-15 {
        return None;
    }
    let _ = det;
    Some([inv[0][0] / s, inv[0][1] / s, inv[0][2] / s, inv[1][0] / s, inv[1][1] / s, inv[1][2] / s, inv[2][0] / s, inv[2][1] / s])
}

fn solve3(m: [[f64; 3]; 3], v: [f64; 3]) -> Option<[f64; 3]> {
    let det = |a: [[f64; 3]; 3]| a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0]) + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
    let d = det(m);
    if d.abs() < 1e-9 {
        return None;
    }
    Some(std::array::from_fn(|k| {
        let mut a = m;
        for (r, row) in a.iter_mut().enumerate() {
            row[k] = v[r];
        }
        det(a) / d
    }))
}

/// Compare two fingerprints: how many of `a`'s points reappear in `b` in a consistent
/// geometric arrangement.
pub fn compare(a: &Fingerprint, b: &Fingerprint) -> Match {
    compare_pairs(a, b).0
}

/// A point in one fingerprint and the point it matched in another, in each one's standard-size
/// pixels.
pub type PointPair = ((f64, f64), (f64, f64));

/// [`compare`], with the agreeing point pairs it counted: each `a` point and the `b` point it
/// matched, in the two fingerprints' standard-size pixels (the evidence pack draws them).
pub fn compare_pairs(a: &Fingerprint, b: &Fingerprint) -> (Match, Vec<PointPair>) {
    let none = Match { inliers: 0, candidates: 0, cells: 0, transform: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0], homography: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0] };
    // close descriptions: best match clearly better than the runner-up
    let mut pa = Vec::new();
    let mut pb = Vec::new();
    // each pair's own turn (radians) and size ratio, checked against the transform
    let mut turn = Vec::new();
    let mut size = Vec::new();
    for p in &a.points {
        let (mut best, mut second, mut bi) = (u32::MAX, u32::MAX, 0);
        for (j, q) in b.points.iter().enumerate() {
            let d = hamming(&p.desc, &q.desc);
            if d < best {
                second = best;
                best = d;
                bi = j;
            } else if d < second {
                second = d;
            }
        }
        if best <= 64 && (second == u32::MAX || (best as f32) < 0.8 * second as f32) {
            let q = &b.points[bi];
            pa.push((p.x as f64, p.y as f64));
            pb.push((q.x as f64, q.y as f64));
            turn.push((q.angle - p.angle) as f64);
            size.push((q.size / p.size) as f64);
        }
    }
    let n = pa.len();
    if n < 3 {
        return (Match { candidates: n, ..none }, Vec::new());
    }
    let diag = ((b.width as f64).powi(2) + (b.height as f64).powi(2)).sqrt();
    let count = |t: &[f64; 6], tol: f64| -> Vec<usize> {
        // the transform's own turn and scale: every agreeing pair's points must have turned and
        // grown by about the same (pyramid levels quantise size, perspective varies the turn)
        let t_turn = t[3].atan2(t[0]);
        let t_scale = (t[0] * t[4] - t[1] * t[3]).abs().sqrt();
        (0..n)
            .filter(|&i| {
                let (x, y) = pa[i];
                let (u, v) = (t[0] * x + t[1] * y + t[2], t[3] * x + t[4] * y + t[5]);
                let dturn = (turn[i] - t_turn + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
                let dsize = (size[i] / t_scale.max(1e-9)).ln().abs();
                (u - pb[i].0).hypot(v - pb[i].1) < tol && dturn.abs() < 0.35 && dsize < 0.55
            })
            .collect()
    };
    // RANSAC on similarity transforms from two pairs
    let mut rng = Rng(0x5241_4e53_4143_2121);
    let mut best_t = none.transform;
    let mut best_in: Vec<usize> = Vec::new();
    for _ in 0..(n * n).min(3000) {
        let i = (rng.next() % n as u64) as usize;
        let j = (rng.next() % n as u64) as usize;
        if i == j {
            continue;
        }
        // complex ratio m = (b2 - b1) / (a2 - a1)
        let (ax, ay) = (pa[j].0 - pa[i].0, pa[j].1 - pa[i].1);
        let (bx, by) = (pb[j].0 - pb[i].0, pb[j].1 - pb[i].1);
        let den = ax * ax + ay * ay;
        if den < 25.0 {
            continue;
        }
        let (mr, mi) = ((bx * ax + by * ay) / den, (by * ax - bx * ay) / den);
        let s = mr.hypot(mi);
        if !(0.08..=12.0).contains(&s) {
            continue;
        }
        let t = [mr, -mi, pb[i].0 - (mr * pa[i].0 - mi * pa[i].1), mi, mr, pb[i].1 - (mi * pa[i].0 + mr * pa[i].1)];
        let inl = count(&t, 0.03 * diag);
        if inl.len() > best_in.len() {
            best_in = inl;
            best_t = t;
        }
    }
    // refine with affine fits (handles a slanted phone shot better), tightening the tolerance
    for tol in [0.02, 0.014, 0.01] {
        let from: Vec<_> = best_in.iter().map(|&i| pa[i]).collect();
        let to: Vec<_> = best_in.iter().map(|&i| pb[i]).collect();
        let Some(t) = fit_affine(&from, &to) else {
            break;
        };
        let inl = count(&t, tol * diag);
        if inl.len() < 3 {
            break;
        }
        best_t = t;
        best_in = inl;
    }
    // the perspective map, fitted for straightening only: the score above stays the affine
    // one, because a perspective map's extra freedom also lines up chance agreements between
    // unrelated photos (10 false matches in 4,732 when it set the score, against 0)
    let mut hom = [best_t[0], best_t[1], best_t[2], best_t[3], best_t[4], best_t[5], 0.0, 0.0];
    let mut hom_in = best_in.clone();
    for _ in 0..2 {
        let from: Vec<_> = hom_in.iter().map(|&i| pa[i]).collect();
        let to: Vec<_> = hom_in.iter().map(|&i| pb[i]).collect();
        let Some(hh) = fit_homography(&from, &to) else {
            break;
        };
        let near: Vec<usize> = (0..n)
            .filter(|&i| {
                let (x, y) = pa[i];
                let w = hh[6] * x + hh[7] * y + 1.0;
                w.abs() > 1e-9 && ((hh[0] * x + hh[1] * y + hh[2]) / w - pb[i].0).hypot((hh[3] * x + hh[4] * y + hh[5]) / w - pb[i].1) < 0.01 * diag
            })
            .collect();
        if near.len() < hom_in.len() {
            break;
        }
        hom = hh;
        hom_in = near;
    }
    let mut grid = [false; 64];
    for &i in &best_in {
        let gx = ((pa[i].0 / a.width.max(1) as f64 * 8.0) as usize).min(7);
        let gy = ((pa[i].1 / a.height.max(1) as f64 * 8.0) as usize).min(7);
        grid[gy * 8 + gx] = true;
    }
    let pairs = best_in.iter().map(|&i| (pa[i], pb[i])).collect();
    (Match { inliers: best_in.len(), candidates: n, cells: grid.iter().filter(|g| **g).count(), transform: best_t, homography: hom }, pairs)
}

/// Lowest picture agreement (see [`picture_agreement`]) that confirms a fingerprint match. In
/// the 308-photo scan real copies scored 0.87–0.98 (steep phone shots mostly above 0.8) and
/// unrelated photos at most 0.60, nearly all under 0.25; the 3 false fingerprint matches scored
/// 0.03, −0.08 and "not judged".
pub const AGREE_MIN: f32 = 0.5;

/// When the copy covers too little of the thumbnail to judge, the fingerprint alone must clear
/// this stricter bar: this many agreeing points over this many of the 64 areas.
pub const STRONG_INLIERS: usize = 40;
pub const STRONG_CELLS: usize = 10;

/// Whether a fingerprint match is confirmed as the same photo, given the picture agreement
/// (`None` when it couldn't be judged, or no thumbnail is registered).
pub fn confirmed(m: &Match, agreement: Option<f32>) -> bool {
    m.is_same()
        && match agreement {
            Some(a) => a >= AGREE_MIN,
            None => m.inliers >= STRONG_INLIERS && m.cells >= STRONG_CELLS,
        }
}

/// Long edge of a registered photo's thumbnail (pixels).
pub const THUMB: usize = 160;

/// A small grey picture: a registered photo's thumbnail, or a reduced copy being checked.
#[derive(Clone, Debug, PartialEq)]
pub struct Gray8 {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Brightness of an RGB picture, reduced (area-averaged) so its long edge is at most `long`.
pub fn gray(img: &RgbImage, long: u32) -> Gray8 {
    let g = image::DynamicImage::ImageRgb8(img.clone()).to_luma8();
    let k = (long as f64 / img.width().max(img.height()) as f64).min(1.0);
    let (w, h) = (((img.width() as f64 * k).round() as u32).max(1), ((img.height() as f64 * k).round() as u32).max(1));
    let r = if k < 1.0 { image::imageops::resize(&g, w, h, image::imageops::FilterType::Triangle) } else { g };
    Gray8 { width: r.width(), height: r.height(), data: r.into_raw() }
}

/// A registered photo's thumbnail.
pub fn thumbnail(img: &RgbImage) -> Gray8 {
    gray(img, THUMB as u32)
}

/// Fine detail of a plane: each value minus its local 5 × 5 mean (removes brightness, contrast
/// shifts and gradients, keeps the picture's structure).
fn detail(v: &[f32], w: usize, h: usize) -> Vec<f32> {
    let at = |x: isize, y: isize| v[(y.clamp(0, h as isize - 1) as usize) * w + x.clamp(0, w as isize - 1) as usize];
    (0..w * h)
        .map(|i| {
            let (x, y) = ((i % w) as isize, (i / w) as isize);
            let mut s = 0.0;
            for j in -2..=2 {
                for k in -2..=2 {
                    s += at(x + k, y + j);
                }
            }
            v[i] - s / 25.0
        })
        .collect()
}

/// How alike a copy and a registered photo's thumbnail are, pixel for pixel, once the copy is
/// lined up with the fingerprint match `m` (copy → registered photo): the correlation of their
/// fine detail over the part the copy covers, from −1 to 1. A real copy scores high; unrelated
/// photos that happen to share repeated shapes (windows, tiles) score near 0. `ref_canon` is the
/// registered fingerprint's frame size; `copy_canon` the copy's (its long edge [`CANON`]).
/// `None` when the copy covers too little of the thumbnail to judge.
pub fn picture_agreement(copy: &Gray8, copy_canon: (u32, u32), m: &Match, thumb: &Gray8, ref_canon: (u32, u32)) -> Option<f32> {
    let inv = invert_homography(&m.homography)?;
    let (tw, th) = (thumb.width as usize, thumb.height as usize);
    let (cw, ch) = (copy.width as usize, copy.height as usize);
    if tw < 8 || th < 8 || cw < 8 || ch < 8 {
        return None;
    }
    // thumbnail pixel → reference frame → copy frame → reduced-copy pixel
    let kt = ref_canon.0 as f64 / tw as f64;
    let kc = cw as f64 / copy_canon.0.max(1) as f64;
    let map = |tx: f64, ty: f64| -> Option<(f64, f64)> {
        let (rx, ry) = ((tx + 0.5) * kt, (ty + 0.5) * kt);
        let w = inv[6] * rx + inv[7] * ry + 1.0;
        if w.abs() < 1e-9 {
            return None;
        }
        Some(((inv[0] * rx + inv[1] * ry + inv[2]) / w * kc - 0.5, (inv[3] * rx + inv[4] * ry + inv[5]) / w * kc - 0.5))
    };
    // blur the copy to about the thumbnail's sampling step, so the two compare at one scale
    let step = match (map(tw as f64 / 2.0, th as f64 / 2.0), map(tw as f64 / 2.0 + 1.0, th as f64 / 2.0)) {
        (Some(a), Some(b)) => (a.0 - b.0).hypot(a.1 - b.1),
        _ => return None,
    };
    let r = ((step / 2.0).round() as isize).clamp(0, 12);
    let src: Vec<f32> = copy.data.iter().map(|v| *v as f32).collect();
    let blurred: Vec<f32> = if r > 0 {
        let at = |x: isize, y: isize| src[(y.clamp(0, ch as isize - 1) as usize) * cw + x.clamp(0, cw as isize - 1) as usize];
        let tmp: Vec<f32> = (0..cw * ch).map(|i| (-r..=r).map(|k| at((i % cw) as isize + k, (i / cw) as isize)).sum::<f32>() / (2 * r + 1) as f32).collect();
        let at2 = |x: usize, y: isize| tmp[(y.clamp(0, ch as isize - 1) as usize) * cw + x];
        (0..cw * ch).map(|i| (-r..=r).map(|k| at2(i % cw, (i / cw) as isize + k)).sum::<f32>() / (2 * r + 1) as f32).collect()
    } else {
        src
    };
    // the copy resampled onto the thumbnail grid (NaN where it doesn't reach)
    let mut warped = vec![f32::NAN; tw * th];
    for ty in 0..th {
        for tx in 0..tw {
            let Some((x, y)) = map(tx as f64, ty as f64) else {
                continue;
            };
            if x < 0.0 || y < 0.0 || x > (cw - 1) as f64 || y > (ch - 1) as f64 {
                continue;
            }
            let (x0, y0) = (x.floor() as usize, y.floor() as usize);
            let (x1, y1) = ((x0 + 1).min(cw - 1), (y0 + 1).min(ch - 1));
            let (fx, fy) = ((x - x0 as f64) as f32, (y - y0 as f64) as f32);
            let top = blurred[y0 * cw + x0] * (1.0 - fx) + blurred[y0 * cw + x1] * fx;
            let bot = blurred[y1 * cw + x0] * (1.0 - fx) + blurred[y1 * cw + x1] * fx;
            warped[ty * tw + tx] = top * (1.0 - fy) + bot * fy;
        }
    }
    let covered: Vec<bool> = warped.iter().map(|v| v.is_finite()).collect();
    if covered.iter().filter(|c| **c).count() < 300 {
        return None;
    }
    // fill the uncovered part with the covered mean so the detail filter doesn't see a cliff
    let mean = warped.iter().filter(|v| v.is_finite()).sum::<f32>() / covered.iter().filter(|c| **c).count() as f32;
    let filled: Vec<f32> = warped.iter().map(|v| if v.is_finite() { *v } else { mean }).collect();
    let a = detail(&filled, tw, th);
    let b = detail(&thumb.data.iter().map(|v| *v as f32).collect::<Vec<_>>(), tw, th);
    // correlate over pixels well inside the covered part (2 px clear of its edge)
    let inside = |i: usize| {
        let (x, y) = ((i % tw) as isize, (i / tw) as isize);
        (-2..=2).all(|j| {
            (-2..=2).all(|k| {
                let (xx, yy) = (x + k, y + j);
                xx >= 0 && yy >= 0 && (xx as usize) < tw && (yy as usize) < th && covered[yy as usize * tw + xx as usize]
            })
        })
    };
    let (mut sab, mut saa, mut sbb, mut n) = (0.0f64, 0.0f64, 0.0f64, 0usize);
    for i in 0..tw * th {
        if inside(i) {
            sab += (a[i] * b[i]) as f64;
            saa += (a[i] * a[i]) as f64;
            sbb += (b[i] * b[i]) as f64;
            n += 1;
        }
    }
    if n < 200 || saa < 1e-6 || sbb < 1e-6 {
        return None;
    }
    Some((sab / (saa * sbb).sqrt()) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(w: u32, h: u32, seed: u64) -> RgbImage {
        let mut r = Rng(seed);
        let blobs: Vec<(f32, f32, f32, f32)> = (0..300).map(|_| (r.unit() as f32 * w as f32, r.unit() as f32 * h as f32, 4.0 + r.unit() as f32 * 30.0, r.unit() as f32 * 255.0)).collect();
        RgbImage::from_fn(w, h, |x, y| {
            let mut v = 128.0;
            for (bx, by, rad, c) in &blobs {
                if (x as f32 - bx).abs() < *rad && (y as f32 - by).abs() < *rad * 0.6 {
                    v = *c;
                }
            }
            image::Rgb([v as u8, v as u8, v as u8])
        })
    }

    /// A real copy agrees with the registered thumbnail pixel for pixel; an unrelated picture
    /// forced into the same alignment doesn't.
    #[test]
    fn picture_agreement_tells_copies_from_strangers() {
        let a = checker(800, 600, 3);
        let b = checker(800, 600, 4);
        let reference = fingerprint_at(&a, 1024, 1500, 9);
        let copy = image::imageops::resize(&a, 560, 420, image::imageops::FilterType::Triangle);
        let fc = fingerprint(&copy);
        let m = compare(&fc, &reference);
        assert!(m.is_same(), "{m:?}");
        let thumb = thumbnail(&a);
        let good = picture_agreement(&gray(&copy, 768), (fc.width, fc.height), &m, &thumb, (reference.width, reference.height)).unwrap();
        assert!(good > 0.6, "copy: {good}");
        let fb = fingerprint(&b);
        let bad = picture_agreement(&gray(&b, 768), (fb.width, fb.height), &m, &thumb, (reference.width, reference.height)).unwrap();
        assert!(bad < 0.2, "stranger: {bad}");
    }

    /// The perspective fit recovers a known slant, and inverting it maps points back.
    #[test]
    fn perspective_fit_and_inverse() {
        let h = [0.9, 0.05, 30.0, -0.04, 1.1, -12.0, 0.0002, -0.0001];
        let apply = |h: &[f64; 8], (x, y): (f64, f64)| {
            let w = h[6] * x + h[7] * y + 1.0;
            ((h[0] * x + h[1] * y + h[2]) / w, (h[3] * x + h[4] * y + h[5]) / w)
        };
        let from: Vec<(f64, f64)> = (0..40).map(|i| ((i * 37 % 1000) as f64, (i * 91 % 700) as f64)).collect();
        let to: Vec<(f64, f64)> = from.iter().map(|p| apply(&h, *p)).collect();
        let fit = fit_homography(&from, &to).unwrap();
        for (p, q) in from.iter().zip(&to) {
            let r = apply(&fit, *p);
            assert!((r.0 - q.0).hypot(r.1 - q.1) < 1e-6, "{r:?} vs {q:?}");
        }
        let inv = invert_homography(&fit).unwrap();
        let back = apply(&inv, apply(&fit, (512.0, 300.0)));
        assert!((back.0 - 512.0).abs() < 1e-6 && (back.1 - 300.0).abs() < 1e-6, "{back:?}");
        assert!(fit_homography(&from[..5], &to[..5]).is_none(), "too few points");
    }

    /// A copy matches its original; an unrelated picture doesn't.
    #[test]
    fn copies_match_and_strangers_do_not() {
        let a = checker(800, 600, 1);
        let b = checker(800, 600, 2);
        let fa = fingerprint(&a);
        assert!(fa.points.len() > 100, "{}", fa.points.len());
        let half = image::imageops::resize(&a, 400, 300, image::imageops::FilterType::Triangle);
        let m = compare(&fingerprint(&half), &fa);
        assert!(m.is_same() && m.inliers >= MIN_INLIERS * 3, "{m:?}");
        // both are measured at the standard size, so a resized copy lines up at scale 1
        assert!((m.scale() - 1.0).abs() < 0.05, "{}", m.scale());
        let s = compare(&fingerprint(&b), &fa);
        assert!(!s.is_same(), "{s:?}");
    }
}
