"""Read every copy in a hard set and score it.

Usage: python3 -I hard_eval.py WMPROTO HARD_DIR IDS_JSON [jobs] [label]
       python3 -I hard_eval.py --score RAW_FILE HARD_DIR IDS_JSON

IDS_JSON maps photo name -> expected ID (decimal). Environment variables (WM_*) pass through to
the reader. Prints a table of attack x photo, and false IDs on the unmarked copies.
"""
import json
import os
import re
import subprocess
import sys
import time

wm, d, ids_path = sys.argv[1:4]
if wm != "--score":
    ids = json.load(open(ids_path))
files = [] if wm == "--score" else sorted(os.path.join(d, s, f) for s in ("pos", "neg") for f in os.listdir(os.path.join(d, s)))
t0 = time.time()
if wm == "--score":
    out = open(sys.argv[2]).read()
    d = sys.argv[3]; ids = json.load(open(sys.argv[4]))
    files = sorted(os.path.join(d, s, f) for s in ("pos", "neg") for f in os.listdir(os.path.join(d, s)))
else:
    jobs = int(sys.argv[4]) if len(sys.argv) > 4 else 2
    label = sys.argv[5] if len(sys.argv) > 5 else "run"
    chunks = [files[i::jobs] for i in range(jobs)]
    procs = [subprocess.Popen([wm, "read", *c], stdout=subprocess.PIPE, text=True) for c in chunks if c]
    out = "".join(p.communicate()[0] for p in procs)
    open(os.path.join(os.path.dirname(d.rstrip("/")), f"{label}.raw"), "w").write(out)
res = {}
for line in out.splitlines():
    m = re.match(r"(.+?): Detection \{ id: (Some\((\d+)\)|None), sync_z: ([\d.]+)", line)
    if m:
        res[m.group(1)] = (int(m.group(3)) if m.group(3) else None, float(m.group(4)))
names = sorted(ids)
def attack_of(f):
    base = os.path.basename(f)[:-4]
    name = max((n for n in names if base.startswith(n + "-")), key=len)
    return base[len(name) + 1:]


attacks = sorted({attack_of(f) for f in files if "/pos/" in f}, key=lambda a: (a in ("social", "crop30"), a))
print(f"{'attack':<16}" + "".join(f"{n[:9]:>10}" for n in names) + "   total")
tot = 0
for a in attacks:
    row, ok = "", 0
    for n in names:
        r = res.get(os.path.join(d, "pos", f"{n}-{a}.jpg"))
        good = r is not None and r[0] == ids[n]
        ok += good
        row += f"{('✔' if good else ('✘!' if r and r[0] is not None else '✘')) + format(r[1] if r else 0, '.1f'):>10}"
    tot += ok
    print(f"{a:<16}{row}   {ok}/{len(names)}")
neg = [(f, r) for f, r in res.items() if "/neg/" in f]
false = [f for f, r in neg if r[0] is not None]
print(f"positives read: {tot}/{len(names) * len(attacks)}   false IDs on unmarked copies: {len(false)}/{len(neg)}   max unmarked z: {max((r[1] for f, r in neg), default=0):.1f}   ({time.time() - t0:.0f} s)")
for f in false:
    print("  FALSE:", f)
