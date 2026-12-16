"""Simulate photographing a marked image on a screen with a phone.

Usage: python3 phone_sim.py marked.png out-prefix

Writes three versions: straight on, a slight slant (3 % keystone) and a strong slant (6 %).
Each is turned, cropped, shrunk, blurred, tone-shifted, given sensor noise and saved as JPEG.
Needs Pillow and NumPy.
"""
import io
import sys

import numpy as np
from PIL import Image, ImageFilter


def keystone(img, k):
    """Make the top edge narrower by a fraction k of the width (a phone tilted back)."""
    w, h = img.size
    src = [(0, 0), (w, 0), (w, h), (0, h)]
    dst = [(w * k, 0), (w * (1 - k), 0), (w, h), (0, h)]
    a, b = [], []
    for (x, y), (sx, sy) in zip(dst, src):
        a.append([x, y, 1, 0, 0, 0, -sx * x, -sx * y])
        b.append(sx)
        a.append([0, 0, 0, x, y, 1, -sy * x, -sy * y])
        b.append(sy)
    c = np.linalg.solve(np.array(a, float), np.array(b, float))
    return img.transform((w, h), Image.PERSPECTIVE, tuple(c), Image.BICUBIC)


def jpeg(img, q):
    buf = io.BytesIO()
    img.save(buf, "JPEG", quality=q)
    buf.seek(0)
    return Image.open(buf).convert("RGB")


def phone(img, rot, k, scale, blur, noise, seed):
    rng = np.random.default_rng(seed)
    i = keystone(img, k).rotate(rot, resample=Image.BICUBIC)
    w, h = i.size
    i = i.crop((int(w * 0.08), int(h * 0.08), int(w * 0.92), int(h * 0.92)))
    i = i.resize((int(i.width * scale), int(i.height * scale)), Image.LANCZOS)
    i = i.filter(ImageFilter.GaussianBlur(blur))
    a = np.asarray(i, float)
    a = 255 * ((a / 255) ** 0.9) * 1.05 + rng.normal(0, noise, a.shape)  # tone + sensor noise
    return jpeg(Image.fromarray(np.clip(a, 0, 255).astype(np.uint8)), 82)


if __name__ == "__main__":
    src, prefix = sys.argv[1], sys.argv[2]
    m = Image.open(src).convert("RGB")
    phone(m, 2.5, 0.00, 0.8, 0.8, 3, 1).save(f"{prefix}-a-straight-on.png")
    phone(m, -4, 0.03, 0.7, 1.0, 4, 2).save(f"{prefix}-b-slight-slant.png")
    phone(m, 7, 0.06, 0.6, 1.2, 5, 3).save(f"{prefix}-c-strong-slant.png")
