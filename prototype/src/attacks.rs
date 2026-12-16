//! Things that happen to a photo when it is copied and re-shared, for testing.

use image::{ImageEncoder, RgbImage, imageops};
use std::io::Cursor;

pub fn jpeg(img: &RgbImage, q: u8) -> RgbImage {
    let mut buf = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, q).write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgb8).unwrap();
    image::load(Cursor::new(buf), image::ImageFormat::Jpeg).unwrap().to_rgb8()
}

pub fn scale(img: &RgbImage, k: f64) -> RgbImage {
    let (w, h) = (((img.width() as f64) * k).round() as u32, ((img.height() as f64) * k).round() as u32);
    imageops::resize(img, w.max(1), h.max(1), imageops::FilterType::Lanczos3)
}

pub fn crop(img: &RgbImage, fx: f64, fy: f64, fw: f64, fh: f64) -> RgbImage {
    let (w, h) = (img.width() as f64, img.height() as f64);
    imageops::crop_imm(img, (w * fx) as u32, (h * fy) as u32, (w * fw) as u32, (h * fh) as u32).to_image()
}

/// The photo centred on a white square, with `margin` (a fraction of its long side) of white
/// around it as well, as square-border apps do before posting.
pub fn white_square(img: &RgbImage, margin: f64) -> RgbImage {
    let long = img.width().max(img.height());
    let side = long + 2 * (long as f64 * margin).round() as u32;
    let mut out = RgbImage::from_pixel(side, side, image::Rgb([255, 255, 255]));
    imageops::overlay(&mut out, img, ((side - img.width()) / 2) as i64, ((side - img.height()) / 2) as i64);
    out
}

pub fn noise(img: &RgbImage, amp: f32) -> RgbImage {
    let mut s: u64 = 12345;
    let mut o = img.clone();
    for p in o.pixels_mut() {
        for c in p.0.iter_mut() {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let u = ((s >> 33) as f32 / (1u64 << 31) as f32) * 2.0 - 1.0;
            *c = (*c as f32 + u * amp).round().clamp(0.0, 255.0) as u8;
        }
    }
    o
}

pub fn tone(img: &RgbImage, bright: f32, contrast: f32) -> RgbImage {
    let mut o = img.clone();
    for p in o.pixels_mut() {
        for c in p.0.iter_mut() {
            *c = (((*c as f32 - 128.0) * contrast + 128.0) + bright).round().clamp(0.0, 255.0) as u8;
        }
    }
    o
}

pub fn psnr(a: &RgbImage, b: &RgbImage) -> f64 {
    let mse: f64 = a.as_raw().iter().zip(b.as_raw()).map(|(x, y)| ((*x as f64) - (*y as f64)).powi(2)).sum::<f64>() / a.as_raw().len() as f64;
    10.0 * (255.0f64 * 255.0 / mse).log10()
}

pub type Attack = (&'static str, Box<dyn Fn(&RgbImage) -> RgbImage>);

pub fn attacks() -> Vec<Attack> {
    vec![
        ("none (PNG)", Box::new(|i: &RgbImage| i.clone())),
        ("JPEG q90", Box::new(|i: &RgbImage| jpeg(i, 90))),
        ("JPEG q75", Box::new(|i: &RgbImage| jpeg(i, 75))),
        ("JPEG q60", Box::new(|i: &RgbImage| jpeg(i, 60))),
        ("JPEG q45", Box::new(|i: &RgbImage| jpeg(i, 45))),
        ("resize 75%", Box::new(|i: &RgbImage| scale(i, 0.75))),
        ("resize 50%", Box::new(|i: &RgbImage| scale(i, 0.5))),
        ("resize 35%", Box::new(|i: &RgbImage| scale(i, 0.35))),
        ("resize 150%", Box::new(|i: &RgbImage| scale(i, 1.5))),
        ("crop 60% (off-centre)", Box::new(|i: &RgbImage| crop(i, 0.083, 0.191, 0.6, 0.6))),
        ("crop 30%", Box::new(|i: &RgbImage| crop(i, 0.41, 0.33, 0.3, 0.3))),
        ("blur σ1", Box::new(|i: &RgbImage| imageops::blur(i, 1.0))),
        ("noise ±10", Box::new(|i: &RgbImage| noise(i, 10.0))),
        ("brighter + contrast", Box::new(|i: &RgbImage| tone(i, 18.0, 1.15))),
        ("social: 1080px + JPEG 75", Box::new(|i: &RgbImage| jpeg(&scale(i, 1080.0 / i.width().max(i.height()) as f64), 75))),
        ("screenshot: 62% + blur + JPEG 85", Box::new(|i: &RgbImage| jpeg(&imageops::blur(&scale(i, 0.62), 0.7), 85))),
        ("heavy: crop 50% + 50% + JPEG 60", Box::new(|i: &RgbImage| jpeg(&scale(&crop(i, 0.21, 0.13, 0.5, 0.5), 0.5), 60))),
        (
            "re-shared twice (1080/q75, 720/q70)",
            Box::new(|i: &RgbImage| {
                let a = jpeg(&scale(i, 1080.0 / i.width().max(i.height()) as f64), 75);
                jpeg(&scale(&a, 720.0 / a.width().max(a.height()) as f64), 70)
            }),
        ),
    ]
}

/// Resample through a projective map: output pixel (x, y) reads the source at
/// `((a·x + b·y + c) / (g·x + h·y + 1), (d·x + e·y + f) / (g·x + h·y + 1))` (bilinear, black
/// outside).
pub fn warp_rgb(img: &RgbImage, ow: u32, oh: u32, m: [f64; 8]) -> RgbImage {
    let (w, h) = (img.width() as f64, img.height() as f64);
    let mut o = RgbImage::new(ow, oh);
    for (x, y, p) in o.enumerate_pixels_mut() {
        let (xf, yf) = (x as f64 + 0.5, y as f64 + 0.5);
        let den = m[6] * xf + m[7] * yf + 1.0;
        let sx = (m[0] * xf + m[1] * yf + m[2]) / den - 0.5;
        let sy = (m[3] * xf + m[4] * yf + m[5]) / den - 0.5;
        if sx < 0.0 || sy < 0.0 || sx > w - 1.0 || sy > h - 1.0 {
            continue;
        }
        let (x0, y0) = (sx.floor() as u32, sy.floor() as u32);
        let (x1, y1) = ((x0 + 1).min(img.width() - 1), (y0 + 1).min(img.height() - 1));
        let (fx, fy) = (sx - sx.floor(), sy - sy.floor());
        for c in 0..3 {
            let g = |xx: u32, yy: u32| img.get_pixel(xx, yy).0[c] as f64;
            let v = (g(x0, y0) * (1.0 - fx) + g(x1, y0) * fx) * (1.0 - fy) + (g(x0, y1) * (1.0 - fx) + g(x1, y1) * fx) * fy;
            p.0[c] = v.round().clamp(0.0, 255.0) as u8;
        }
    }
    o
}

/// Turn by `deg` degrees about the centre, keeping the original frame (corners go black).
pub fn rotate(img: &RgbImage, deg: f64) -> RgbImage {
    let (c, s) = (deg.to_radians().cos(), deg.to_radians().sin());
    let (cx, cy) = (img.width() as f64 / 2.0, img.height() as f64 / 2.0);
    // source = R(-deg)·(out - centre) + centre
    warp_rgb(img, img.width(), img.height(), [c, s, cx - c * cx - s * cy, -s, c, cy + s * cx - c * cy, 0.0, 0.0])
}

/// A phone tilted back: the top edge `k` (fraction of the width) narrower on each side.
pub fn keystone(img: &RgbImage, k: f64) -> RgbImage {
    let (w, h) = (img.width() as f64, img.height() as f64);
    // output corners (k·w, 0), ((1-k)·w, 0), (w, h), (0, h) come from the source corners
    let dst = [(k * w, 0.0), ((1.0 - k) * w, 0.0), (w, h), (0.0, h)];
    let src = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];
    let m = homography(dst, src);
    warp_rgb(img, img.width(), img.height(), m)
}

/// The 8 coefficients of the projective map taking points `from[i]` to `to[i]`.
fn homography(from: [(f64, f64); 4], to: [(f64, f64); 4]) -> [f64; 8] {
    let mut a = [[0.0f64; 9]; 8];
    for i in 0..4 {
        let ((x, y), (u, v)) = (from[i], to[i]);
        a[2 * i] = [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y, u];
        a[2 * i + 1] = [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y, v];
    }
    // Gauss-Jordan with partial pivoting
    for col in 0..8 {
        let piv = (col..8).max_by(|p, q| a[*p][col].abs().total_cmp(&a[*q][col].abs())).unwrap();
        a.swap(col, piv);
        for r in 0..8 {
            if r != col {
                let f = a[r][col] / a[col][col];
                for k in col..9 {
                    a[r][k] -= f * a[col][k];
                }
            }
        }
    }
    std::array::from_fn(|i| a[i][8] / a[i][i])
}

/// Simulated phone photo of a screen: slant, turn, crop, shrink, blur, tone, noise, JPEG.
pub fn phone(img: &RgbImage, deg: f64, k: f64, sc: f64, blur: f32, noise_amp: f32) -> RgbImage {
    let r = rotate(&keystone(img, k), deg);
    let c = crop(&r, 0.08, 0.08, 0.84, 0.84);
    let t = tone(&imageops::blur(&scale(&c, sc), blur), 6.0, 1.05);
    jpeg(&noise(&t, noise_amp), 82)
}

/// Mirror left-right.
pub fn mirror(img: &RgbImage) -> RgbImage {
    imageops::flip_horizontal(img)
}

/// Extra tests for the fingerprint: the watermark tests plus turns, mirroring, slanted phone
/// shots and an attempt to scrub the watermark.
pub fn fingerprint_attacks() -> Vec<Attack> {
    let mut v = attacks();
    v.push(("turned 5°", Box::new(|i: &RgbImage| rotate(i, 5.0))));
    v.push(("turned 20°", Box::new(|i: &RgbImage| rotate(i, 20.0))));
    v.push(("turned 90°", Box::new(|i: &RgbImage| imageops::rotate90(i))));
    v.push(("mirrored", Box::new(|i: &RgbImage| mirror(i))));
    v.push(("phone, slight slant", Box::new(|i: &RgbImage| phone(i, -4.0, 0.03, 0.7, 1.0, 4.0))));
    v.push(("phone, strong slant", Box::new(|i: &RgbImage| phone(i, 7.0, 0.06, 0.6, 1.2, 5.0))));
    v.push(("phone, very strong slant", Box::new(|i: &RgbImage| phone(i, 12.0, 0.12, 0.5, 1.2, 5.0))));
    v.push(("scrubbed: blur 2 + noise + JPEG 60", Box::new(|i: &RgbImage| jpeg(&noise(&imageops::blur(i, 2.0), 6.0), 60))));
    v
}
