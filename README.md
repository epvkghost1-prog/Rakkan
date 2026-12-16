# Rakkan

> **Rakkan** (落款) is the signature and seal an artist adds to a finished work: a calligrapher's
> name and a red seal stamped beside it, saying "this is mine, and I stand by it". Rakkan does the
> same for photos, in a way that survives being copied, cropped and stripped.

Keep a photo's authorship and AI-training terms attached to it after the metadata has been
stripped, and give photographers the evidence to prove a copy is theirs. **Rakkan** combines:

1. **A signed record** in the file's metadata: who made the photo, when, and on what terms
   (including AI training), signed with the photographer's key.
2. **An invisible watermark** in the pixels. It carries the record's ID and survives
   re-sharing.
3. **A content fingerprint.** The photo's own distinctive points let a copy be matched to its
   record even when the watermark is gone, and a second, **layout** fingerprint catches copies
   redrawn by AI.
4. **A secret mark** only the photographer's key can find, for when someone strips the public
   watermark on purpose.
5. **Content Credentials (C2PA)**, the industry standard, with the AI terms in its "do not train"
   form.
6. **A public ledger** (preview): every record gets a receipt anyone can check, stamped on
   Bitcoin so it can't be backdated.

Status: **version 0.11** (December 2026), a working app for macOS, Windows and Linux plus the
`rakkan` command-line tool. The public registry runs locally for now; hosting it is next (#39).
Downloads are under [Download](#download) below, and [dist/QUICKSTART.md](dist/QUICKSTART.md)
explains how to use them. The full design is in [DESIGN.md](DESIGN.md).

## What you can do with it

- **Frame photos:** drop in a batch, choose the AI-training terms (no, ask first, or yes), and
  Rakkan writes framed copies to publish. A frame made with the camera's raw file is
  **verified** and outranks any frame made from a copy; raw files are read with
  [LightCraft](https://github.com/storytold/lightcraft)'s pure-Rust decoder. Apple ProRAW frames
  too, as self-declared.
- **Verify copies:** drop in any copy (a download, a screenshot, a phone photo of a screen) to
  see whose it is, its terms, and which layers survived.
- **Make an evidence pack:** a PDF for a takedown request or a dispute, with the match drawn
  between your photo and the copy, your signed record, the ledger receipt, and how anyone can
  check it all. Your original never goes in it.
- **Test copies:** make the 12 kinds of copy a photo meets online and check each one.
- **Keep your key safe:** in the Keychain (Mac) or Credential Manager (Windows), with 24
  recovery words and automatic encrypted backups.
- **Edit later:** update your contact details or a photo's terms; Verify shows the latest.
- **Sync to the public registry** (preview): receipts, Bitcoin timestamps, a certificate page
  for each photo, a "may I train on this?" lookup for AI companies, and a **Check a photo** page
  where anyone drops in a picture and sees who owns it.

![Smooth areas of four real photos at 100 % zoom: original, first setting, gentler setting](docs/images/visibility-skies.png)

*The smoothest area of four of the photographer's own photos at 100 % zoom: original (left),
first watermark setting (middle: faint grain in the clean skies), gentler flat-area setting
(right). More in [DESIGN.md → Real-photo results](DESIGN.md#real-photo-results-8-photos).
Only small crops are published, never the full photos.*

## End to end

A real phone photo (1932 × 2576) was exported with a Frame ("AI training: ask first"). Copies
were then put through what platforms and thieves do, and `rakkan verify` was run on each:

| Copy | Metadata | Watermark | Fingerprint | Result |
|---|---|---|---|---|
| The exported file | ✔ | ✔ | ✔ | Framed photo: signature valid, pixels identical to the original |
| Re-saved without metadata | stripped | ✔ | ✔ | Framed photo, signature valid |
| Social media (1080 px, JPEG 75) | stripped | ✔ | ✔ | Framed photo, signature valid |
| Screenshot (45 %, blur, JPEG 85) | stripped | ✔ | ✔ | Framed photo, signature valid |
| Phone shot of a screen, strong slant | stripped | ✘ | ✔ | Framed photo, found by fingerprint |
| Tight crop (30 % × 30 %) | stripped | ✔ | ✔ | Framed photo, signature valid |
| Watermark "scrubbed" (blur 2, noise, JPEG 60) | stripped | ✔ | ✔ | Framed photo, signature valid |
| Mirrored | stripped | ✘ | ✔ | Framed photo, found by fingerprint |
| Someone else's photo | none | none | no match | No Frame |
| Watermark lifted and pasted onto another picture | none | ✔ (copied) | **mismatch** | **Not genuine** |
| Registry entry edited to say "AI training allowed" | | | | **Signature does not match** |

*(Run before the error-correcting code was added. Re-checked afterwards: stripped and
social-media copies still verify through the new watermark.)*

The fingerprint cross-check matters: the watermark doesn't depend on the picture, so it could
be copied onto something else. A real Frame needs the watermark and the picture to agree.

## How it works

### Watermark (`prototype/src/wm.rs`)

- **Payload:** a 32- or 64-bit ID plus a 24-bit CRC check code, so the reader returns either
  the right ID or nothing. Rakkan uses 64 bits. The payload is protected by an
  error-correcting code (convolutional, constraint length 7, rate 1/3: 282 coded bits for a
  64-bit ID).
- **Pattern:** each coded bit, and a sync pattern, is a ±1 pattern over a 128 × 128 tile of
  32 × 32 cells (4 × 4 px each on a 1,600 px photo; the pattern scales up with bigger photos, so
  re-shared copies keep readable cells). The patterns are scrambled Walsh–Hadamard rows, so they are
  exactly orthogonal and reading one bit picks up none of the others. The tile repeats across
  the whole photo.
- **Embedding:** the pattern is added to brightness, scaled by local texture. It's stronger in
  busy areas, weaker in flat skies (multiplier 0.15, below the grain of clean digital skies)
  and in deep shadows, and kept off hard edges.
- **Reading:**
  1. Measure how much the copy was resized and turned from the repeating lattice (whitened
     autocorrelation).
  2. Warp the copy back, fold it onto one tile, and find the crop offset from the sync
     pattern.
  3. Read every pattern at once (fast Walsh–Hadamard transform), decode with a soft-decision
     Viterbi decoder, and check the CRC. The strongest few alignments are tried in turn.
  4. If the whole picture fails, try overlapping windows, which handles photos taken at a
     slant.

### Fingerprint (`prototype/src/fp.rs`)

- **Points:** the photo is scaled to a standard size and searched at several sizes for
  corner-like points (Harris), spread across the picture.
- **Descriptions:** each point gets an orientation and a 256-bit description of its
  surroundings (rotated BRIEF, as in ORB). The description stays the same through resizing,
  turning, JPEG, noise and tone changes.
- **Matching:**
  1. Pair up points with close descriptions.
  2. Keep only pairs that agree on one geometric transform (RANSAC, then an affine fit). Each
     pair's own turn and size must also fit that transform.
  3. "Same photo" means at least 12 agreeing pairs spread over at least 6 cells of an 8 × 8
     grid. Chance agreements cluster on a few repeated objects; real copies agree all over.
  3b. The match is then confirmed pixel for pixel: the copy, lined up by the match, must agree
     with the registered photo's 160 px thumbnail (correlation of fine detail ≥ 0.5).
  4. Mirrored copies are tried too.
- **Registered photos** are fingerprinted at double resolution with more points (up to 1,500),
  so tight crops still find detail to match.

### Signed record, key and registry (`prototype/src/record.rs`)

- **Key:** an Ed25519 key pair, created once with `rakkan keygen` (or in the app), kept in the
  operating system's password store if you like, with 24 recovery words and encrypted backups.
- **Record:** the photographer, contact, time, title and AI-training terms, plus:
  - the matching IPTC Data Mining value;
  - the watermark ID;
  - SHA-256 hashes of the exported pixels and of the fingerprint.

  The record is signed with the photographer's key.
- **Embedded in the file:** an XMP packet in JPEG (APP1) or PNG (iTXt). It holds
  `plus:DataMining` (and `plus:OtherConstraints` for "ask"), which existing tools such as
  exiftool and Photo Mechanic read, plus the creator and the signed record.
- **Registry:** on your computer, one JSON file per framed photo holding the signed record,
  the fingerprints and the secret-mark seed. Lookup is by watermark ID, or by fingerprint search
  over all entries.

### Secret mark (`prototype/src/wm.rs`, #29)

The public watermark's reading key ships with the app, so an expert could rebuild a photo's
pattern and subtract it. Each photo therefore also gets a second pattern from a random seed that
never leaves the photographer's registry: it doesn't repeat, differs for every photo, and can only
be found with that seed. Verify finds the photo by its fingerprint, lines the copy up, and checks
for the mark. Details: [DESIGN.md → the secret mark](DESIGN.md#hard-to-strip-the-secret-mark-29).

### Layout fingerprint (`prototype/src/layout.rs`, #29)

The point fingerprint relies on fine detail, which heavy blur, tiny copies and AI redraws
destroy. The layout fingerprint describes the picture's broad arrangement of light and dark
instead, for the whole picture and for crops of it, and a candidate only counts when the
pictures agree pixel for pixel. A copy found this way is labelled "found by likeness alone".

### Public registry and ledger (`prototype/src/ledger.rs`, `registry_api.rs`, `ots.rs`, #8, #32)

`rakkan-registry` is the public registry server. It keeps an append-only ledger (the same kind of
log Certificate Transparency uses): each record you sync gets a receipt proving it was there,
unchanged, by then, which anyone can check without trusting the registry. Its roots are stamped
on Bitcoin daily with OpenTimestamps. It also serves each photo's certificate page, search by
copy, the "may I train on this?" lookup and the Check a photo page. It never receives your
photos or your secret-mark seeds; search sends only a fingerprint and a small grey copy.

### Content Credentials (`prototype/src/credentials.rs`, #36)

Every framed photo also carries a C2PA manifest signed by the photographer, so tools that read
Content Credentials show the authorship and the "do not train" terms.

## Test results

### Watermark on 8 real photos (64-bit ID, with error correction)

The photographer's own photos (phone, 35 mm film scans and digital camera), strength 4.5,
default settings. Details, the photos' character and the earlier runs are in
[DESIGN.md](DESIGN.md#error-correction-results).

| What happened to the copy | Read back |
|---|---|
| JPEG to q45; resized 35–150 %; cropped to 60 %; blur, noise, tone | 8/8 each |
| Social media (1080 px + JPEG 75) / screenshot (shrink + blur + JPEG 85) | 8/8 each |
| A quarter of the photo shrunk + JPEG 60 | 6/8 |
| Re-shared twice (1080 px / q75, then 720 px / q70) | 8/8 |
| Cropped to 30 % | 6/8 (8/8 with a fixed-size pattern) |
| Enlarged 3× | 8/8 |
| Phone shot: straight on / slight slant / strong slant | 8, 4, 1 of 8 (in `rakkan verify`, after straightening with the fingerprint: 7, 5 and 6 of 8 counting a very strong slant) |
| Unmarked photos wrongly reporting an ID | 0/8 |

With the stronger flat-area setting (`WM_FLAT_FLOOR=0.35`, faint grain visible in clean skies)
the shrunk quarter crop reads 8/8, re-shared twice 6/8, and slanted phone shots 7/8.

### Watermark on 6 demo renders (before error correction)

| What happened to the copy | 32-bit ID | 64-bit ID |
|---|---|---|
| JPEG to q45; resized 35–150 %; cropped to 60 % or 30 %; blur, noise, tone | 6/6 | 6/6 |
| Social media (1080 px + JPEG 75) / screenshot (shrink + blur + JPEG 85) | 6/6 | 6/6 |
| Re-shared twice (1080 px / q75, then 720 px / q70) | 6/6 | 4/6 |
| Turned 0.25° to 30° (one photo, 8 angles) | 8/8 | n/a |
| Phone shot: straight on / slight slant / strong slant | 6, 5, 0 of 6 | 6, 2, 0 of 6 |
| A quarter of the photo shrunk to 400 px + JPEG 60 | 0/6 | 0/6 |
| Unmarked photos wrongly reporting an ID | 0/6 | 0/6 |

### Fingerprint: the same 6 demo photos plus the bark photo

| What happened to the copy | Matched |
|---|---|
| JPEG to q45; resized 35–150 %; blur, noise, tone; social media; screenshot; re-shared twice | 7/7 each |
| Cropped to 60 % | 7/7 |
| Cropped to 30 % | 5/7 |
| A quarter of the photo shrunk to 400 px + JPEG 60 | 5/7 |
| Turned 5°, 20°, 90°; mirrored | 7/7 each |
| Phone shot: slight, strong, very strong slant (12 % keystone, 12°) | 7/7 each |
| Watermark scrub (blur 2 + noise + JPEG 60) | 7/7 |
| **Unrelated photos wrongly matched** | **0 of 42 originals, 0 of 1,092 altered copies** |

The tight-crop misses are on two demo scenes with large smooth areas; the bark photo passed
everything.

### Real photos

The photographer's own 8 photos are written up in [DESIGN.md → Real-photo results](DESIGN.md#real-photo-results-8-photos):
- Every altered copy in every test was identified by at least one layer.
- The fingerprint matched 207 of 208 tests with no false matches.
- The watermark is invisible in texture and film grain, and with the gentler flat-area
  setting (now the default) also in clean digital skies.

## Known limits

- **Test set still modest.** 308 photos for false matches (0 in 472,780 comparisons with the
  picture check, see DESIGN.md), 8 real photos for the full robustness suite. The false-match rate needs
  testing against thousands of real photos before anyone relies on it.
- **The phone part needs an app.** Reading a strongly slanted phone shot works through the
  fingerprint, but a real app would straighten the photo first and then read the watermark
  too.
- **It signals; it doesn't block.** A crawler has to choose to check.
- **It isn't tamper-proof.** The method is open. The watermark resists ordinary copying, not
  an expert removing it. The fingerprint is the backstop, and it's harder to defeat without
  visibly changing the picture.
- **The public registry isn't online yet.** Sync, the certificate page and the Check a photo
  page work against a registry you run yourself; hosting one for everyone is next (#39).
- **Search scans every photo.** Fine for a personal library and a small registry; a large
  public registry will need an index (#8).

## Download

**Version 0.12.0** (16 December 2026): the desktop app plus the command-line tools.

What's new:
- **0.12:** the first release as **Rakkan** (earlier **Frames**), and the first in this public
  repository. A clean start: keys and backups made with Frames don't carry over. Also a white
  square border among the test copies, and builds that upload straight to the release.
- **0.11.1:** film scans from a lab's Fujifilm Frontier scanner (SP500, SP-3000 and others)
  frame again; they were refused for having no capture time.
- **0.11:** evidence packs (#42); a Check a photo page on the registry (#43); Apple ProRAW
  frames, as self-declared (#24).
- **0.10.2:** incremental backups, quick and small however big the library gets (#40).
- **0.10.1:** faster with a big library (#40).
- **0.10:** a preview of the public registry (#8): ledger receipts, Bitcoin timestamps (#32),
  the "may I train on this?" lookup, search by copy and a certificate page.
- **0.9:** Content Credentials (C2PA) in every framed photo (#36).
- **0.8:** the layout fingerprint for AI redraws, and a per-photo watermark position (#29).
- **0.7:** recovery words and encrypted backups (#9); 0.7.1 parallel batches and a named
  Keychain item (#21, #22, #33).
- **0.6:** the secret mark, editable details and open fields (#28, #29, #30).

| Your computer | Download |
|---|---|
| Mac with Apple Silicon (M1 or later) | [rakkan-macos-apple-silicon.zip](https://github.com/epvkghost1-prog/Rakkan/releases/download/v0.12.0/rakkan-macos-apple-silicon.zip) |
| Mac with an Intel processor | [rakkan-macos-intel.zip](https://github.com/epvkghost1-prog/Rakkan/releases/download/v0.12.0/rakkan-macos-intel.zip) |
| Windows (64-bit) | [rakkan-windows-x64.zip](https://github.com/epvkghost1-prog/Rakkan/releases/download/v0.12.0/rakkan-windows-x64.zip) |
| Linux (64-bit) | [rakkan-linux-x64.zip](https://github.com/epvkghost1-prog/Rakkan/releases/download/v0.12.0/rakkan-linux-x64.zip) |

On a Mac, move **Rakkan.app** to Applications and run this once in Terminal (the app isn't signed
with an Apple developer certificate yet):

```sh
xattr -dr com.apple.quarantine /Applications/Rakkan.app
```

Each zip holds [QUICKSTART.md](dist/QUICKSTART.md). Older versions and release notes are on the
[Releases page](../../releases).

## Building it yourself

Requires Rust (stable).

```sh
cd prototype
cargo build --release
cargo test --release

# the desktop app: frame, verify, test copies, false-match scan, library, key
./target/release/rakkan-app

# make your signing key (once; back it up)
./target/release/rakkan keygen --name "Your Name" --contact "you@example.com"

# export a photo with a Frame (registers it in ./rakkan-registry)
./target/release/rakkan export photo.jpg framed.jpg --terms ask --title "Title"

# check any copies
./target/release/rakkan verify framed.jpg someone-elses-copy.jpg

# a PDF proving a copy is yours, for a takedown request or a dispute (the app: Verify › Make evidence pack…)
./target/release/rakkan evidence-pack someone-elses-copy.jpg --framed framed.jpg

# run a public registry locally, then send your records to it
cargo build --release --features registry --bin rakkan-registry
./target/release/rakkan-registry --dir pubreg --listen 127.0.0.1:8480   # open /check in a browser
./target/release/rakkan sync http://127.0.0.1:8480

# re-save the pixels only, as a platform does
./target/release/rakkan strip framed.jpg stripped.png

# fingerprint robustness test over a folder of photos
./target/release/rakkan fp-test photos/
```

`--terms` is `no`, `ask` or `yes`. `--key` and `--registry` choose other locations
(defaults: `rakkan-key.json`, `rakkan-registry/`). Both are listed in `.gitignore`: never
commit a key.

The watermark-only tool from the first prototype is still there:

```sh
./target/release/wmproto mark photo.jpg marked.png 00C0FFEE      # ID in hex
./target/release/wmproto read marked.png copy.jpg
./target/release/wmproto photos/ out/ 4.5                        # attack suite
WM_ID_BITS=64 ./target/release/wmproto ...                       # 64-bit IDs
python3 scripts/phone_sim.py marked.png out/phone                # needs Pillow + NumPy
```

## Earlier name

Rakkan was developed as **Frames** until version 0.11.1. Version 0.12.0 is a clean start under
the new name: keys, registries, backups and framed photos made with Frames don't carry over.

## What's next

Issue numbers in this README and in DESIGN.md (#29, #42, …) refer to the project's earlier,
private history; new work is tracked in this repository's [issues](../../issues). Contributions
are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md).

Roughly in order:

- **Host the public registry** (#39): a home server first, a small paid server later.
- **Verify links** (#25) for captions, and a **browser extension** (#44): right-click any image
  and ask "Who owns this?".
- **Lost-key recovery from raw files** (#31), and keys in **password managers** (#34).
- **Work with existing photo apps** (#10): recognise Lightroom, Photoshop, Affinity and
  LightCraft libraries.
- Later: **video** (#18), **music** (#17) and **phone apps** (#26).
