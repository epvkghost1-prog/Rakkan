"""Make the hard-case watermark test set.

Usage: python3 -I make_hard_set.py MARKED_DIR ORIGINALS_DIR OUT_DIR

MARKED_DIR holds marked-0.png ... (one per photo, in the same order as the sorted files in
ORIGINALS_DIR). Writes OUT_DIR/pos/<photo>-<attack>.jpg (marked copies that are hard to read)
and OUT_DIR/neg/<photo>-<attack>.jpg (the same attacks on unmarked originals, which must read
nothing). Needs Pillow and NumPy.
"""
import glob
import importlib.util
import io
import os
import sys

from PIL import Image

spec = importlib.util.spec_from_file_location("phone_sim", os.path.join(os.path.dirname(os.path.abspath(__file__)), "phone_sim.py"))
ps = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ps)


def jpeg(img, q):
    buf = io.BytesIO()
    img.save(buf, "JPEG", quality=q)
    buf.seek(0)
    return Image.open(buf).convert("RGB")


def long_edge(img, n, f=Image.LANCZOS):
    s = n / max(img.size)
    return img.resize((round(img.width * s), round(img.height * s)), f)


def scale(img, k, f=Image.LANCZOS):
    return img.resize((round(img.width * k), round(img.height * k)), f)


def crop(img, fx, fy, fw, fh):
    w, h = img.size
    return img.crop((int(w * fx), int(h * fy), int(w * (fx + fw)), int(h * (fy + fh))))


ATTACKS = {
    "reshared2": lambda i: jpeg(long_edge(jpeg(long_edge(i, 1080), 75), 720), 70),
    "quarter": lambda i: jpeg(scale(crop(i, 0.21, 0.13, 0.5, 0.5), 0.5), 60),
    "third-bilinear": lambda i: jpeg(scale(i, 0.33, Image.BILINEAR), 85),
    "third-box": lambda i: jpeg(scale(i, 0.33, Image.BOX), 85),
    "phone-slight": lambda i: ps.phone(i, -4, 0.03, 0.7, 1.0, 4, 2),
    "phone-strong": lambda i: ps.phone(i, 7, 0.06, 0.6, 1.2, 5, 3),
    "enlarge-300": lambda i: jpeg(scale(i, 3.0), 85),
    # controls (pass today)
    "social": lambda i: jpeg(long_edge(i, 1080), 75),
    "crop30": lambda i: jpeg(crop(i, 0.41, 0.33, 0.3, 0.3), 80),
}
NEG = ["reshared2", "quarter", "social", "phone-strong", "third-box"]

if __name__ == "__main__":
    marked_dir, orig_dir, out = sys.argv[1:4]
    origs = sorted(glob.glob(os.path.join(orig_dir, "*.jpg")) + glob.glob(os.path.join(orig_dir, "*.png")))
    os.makedirs(os.path.join(out, "pos"), exist_ok=True)
    os.makedirs(os.path.join(out, "neg"), exist_ok=True)
    for n, o in enumerate(origs):
        name = os.path.splitext(os.path.basename(o))[0]
        m = Image.open(os.path.join(marked_dir, f"marked-{n}.png")).convert("RGB")
        for a, f in ATTACKS.items():
            f(m).save(os.path.join(out, "pos", f"{name}-{a}.jpg"), quality=95)
        u = Image.open(o).convert("RGB")
        for a in NEG:
            ATTACKS[a](u).save(os.path.join(out, "neg", f"{name}-{a}.jpg"), quality=95)
