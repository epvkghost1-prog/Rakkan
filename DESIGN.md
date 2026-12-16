# Rakkan: design

How Rakkan works, for anyone who wants to look under the bonnet: what each part does, how it
does it, the numbers it was tuned to, and where its limits are. It describes Rakkan as of
version 0.12. The code is in `prototype/src/`; each section names the files.

**Contents**

1. [The problem](#1-the-problem)
2. [The layers](#2-the-layers)
3. [Framing a photo](#3-framing-a-photo)
4. [What can be framed: the evidence gate](#4-what-can-be-framed-the-evidence-gate)
5. [Trust levels and camera originals](#5-trust-levels-and-camera-originals)
6. [The signed record](#6-the-signed-record)
7. [The watermark](#7-the-watermark)
8. [The secret mark](#8-the-secret-mark)
9. [The point fingerprint](#9-the-point-fingerprint)
10. [The layout fingerprint](#10-the-layout-fingerprint)
11. [Verifying a copy](#11-verifying-a-copy)
12. [Content Credentials (C2PA)](#12-content-credentials-c2pa)
13. [Keys, recovery words and backups](#13-keys-recovery-words-and-backups)
14. [The registry and the public ledger](#14-the-registry-and-the-public-ledger)
15. [Evidence packs](#15-evidence-packs)
16. [Privacy: what leaves the photographer's computer](#16-privacy-what-leaves-the-photographers-computer)
17. [How it's tested](#17-how-its-tested)
18. [Limits](#18-limits)

## 1. The problem

Platforms don't remove metadata from a photo: they decode it to a grid of pixels, resize and
re-compress it, and write a brand-new file, copying nothing else across. Screenshots do the
same. So nothing hidden in the file container survives re-sharing, however clever.

Only two things survive:

- **The pixels.** Anything a machine can still read afterwards has to be a change to the
  pixels, however faint.
- **Records kept somewhere else**, which a copy can be matched against.

Rakkan uses both, and adds the evidence a photographer needs to prove a copy is theirs.

## 2. The layers

| Layer | What it is | Survives stripping? | Its job |
|---|---|---|---|
| **Signed record** | A statement signed with the photographer's key, in the file's metadata: who, when, the terms (AI training included), the camera. | No | The full, provable details while the file is intact. |
| **Watermark** | An invisible 64-bit ID woven into the brightness. | Yes: JPEG, resizing, crops, screenshots, phone shots of a screen | Leads a stripped copy back to its record. |
| **Secret mark** | A second, fainter pattern only the photographer's key can find. | Yes, including deliberate removal of the watermark | Proof that survives an expert stripping the public mark. |
| **Point fingerprint** | Hundreds of distinctive points of the picture itself. | Yes, even with the watermark gone | Finds the record from the picture alone; catches a watermark pasted onto another picture. |
| **Layout fingerprint** | A code for the picture's broad arrangement of light and dark. | Yes, through heavy blur, tiny copies and AI redraws | The last resort, when the fine detail is gone. |
| **Content Credentials** | The industry-standard signed manifest (C2PA), with the AI terms in its "do not train" form. | Only where a platform keeps it | Speaks the language other tools already read. |
| **Public ledger** | An append-only log of every synced record, stamped on Bitcoin. | Independent of the file | Proves a record existed, unchanged, by a date nobody can move. |

The fingerprint is signed into the record, so a copy matches a record only the photographer's
key could have made: the picture is its own key.

Standards used rather than reinvented: **IPTC Photo Metadata** (the Data Mining property and
the digital source types), **C2PA** with the Creator Assertions Working Group's
`cawg.training-mining` assertion, **RFC 6962/9162** (Certificate Transparency's Merkle log), and
**OpenTimestamps**.

## 3. Framing a photo

*Code: `ops.rs` (`frame`), `evidence.rs`, `record.rs`.*

1. **Check the photo is a photo** (the evidence gate, section 4), and work out its trust level
   (section 5).
2. **Check it isn't already framed**, three ways: a validly signed record in its metadata, a
   Rakkan watermark in its pixels (an unknown one too: a second watermark would damage both),
   and a fingerprint match against the registry. Someone else's frame is refused, naming them,
   the record and the date. The photographer's own earlier frame is allowed with a note (a new
   size or new terms is legitimate), but a framed copy is never framed again, even by its owner:
   they re-frame from the original. A record whose signature doesn't check is ignored, so a
   forged record can't block the real owner.
3. **Tell shots apart.** The fingerprint can't tell a burst's frames apart, so the shot decides:
   the capture time to a fraction of a second, the file's counter (`_DSC6299` vs `_DSC6300`;
   `_DSC6299-Edit` keeps it), and the raw file's hash. Another photographer's photo of what looks
   like the same picture is allowed only when both frames come from different genuine raw files.
4. **Fingerprint** the photo (both fingerprints) and make its 160-pixel grey thumbnail.
5. **Embed the watermark and the secret mark** (sections 7 and 8).
6. **Sign the record** and embed it with the IPTC fields (section 6), then add the Content
   Credentials manifest last, since its hash covers every other byte (section 12).
7. **Register** the photo in the photographer's local registry, and later sync it to the public
   ledger (section 14).

Rakkan marks the final pixels: it runs after any resizing and output sharpening, because marking
a full-size photo and shrinking it afterwards would shrink the pattern with it.

## 4. What can be framed: the evidence gate

*Code: `evidence.rs`.*

Anyone could generate an image with AI and frame it to claim it. So a picture must show evidence
of being a photo before Rakkan frames it at all.

**Accepted:**
- a **raw file** that passes the camera-raw checks (section 5);
- a **processed file whose camera details hang together**: make and model, and a capture time
  that isn't in the future or after the file was last saved;
- a **film or print scan** that names its scanner (Nikon Coolscan, Epson, Plustek, Hasselblad
  Flextight, Noritsu, Fujifilm Frontier and others; a Frontier names only a model code such as
  `SP500`). A scan needs no capture time.

**Refused:**
- no camera make or model; no capture time (unless a scanner);
- screenshots: an EXIF or XMP comment saying so, the IPTC `screenCapture` type, or a screenshot
  file name in several languages;
- the IPTC source types for generated or synthetic media (`trainedAlgorithmicMedia`,
  `compositeSynthetic`, `algorithmicMedia`, `digitalArt` and others), in XMP or in a Content
  Credentials manifest;
- an image generator named in Software, CreatorTool or PNG text (whole words, so "Imagenomic"
  isn't "Imagen"), or the PNG text chunks AI image tools write (`parameters`, `prompt`,
  `workflow` and others).

**Labelled, not refused:** generative fill or expand (`compositeWithTrainedAlgorithmicMedia`) is
framed as "camera photo with AI-generated parts"; AI noise reduction
(`algorithmicallyEnhanced`) as "AI-enhanced".

**Recorded:** the signed record's `capture` holds the IPTC source type, make, model, lens,
capture time and the basis (raw file, camera details or scanner details). The framed copy
carries the camera details again in EXIF and XMP, never GPS.

Metadata is easy to forge, so the gate stops the casual case only. Raw-backed verified frames
are the real defence.

## 5. Trust levels and camera originals

*Code: `raw.rs`, `record.rs` (`Trust`, `Original`), `ops.rs`.*

Framing alone proves only that someone held a copy. If the earliest frame always won, a thief
who framed a published JPEG first would beat the photographer. So every record states how strong
its evidence is, and a dispute is decided by level first and time second:

| Level | Framed from | What it proves |
|---|---|---|
| **Verified original** | A camera raw file, or a photo framed together with the raw it came from | The framer held the camera original |
| **Self-declared** | A JPEG, HEIC, scan or other processed file | Only that the framer held a copy and made a claim |

A camera-signed level (photos signed by the camera at capture) is reserved for cameras that sign
with Content Credentials.

**A raw file is the original a thief almost never has:** full sensor resolution, the sensor's
own noise and colour-filter data, the camera's details, and its neighbours shot just before and
after. Raw files are read with [LightCraft](https://github.com/storytold/lightcraft)'s pure-Rust
decoder. Before a verified frame, Rakkan checks:

- **the raw is a camera raw:** colour-filter (mosaic) data; the fine levels of a 10- to 16-bit
  sensor just above black are in use (an 8-bit JPEG spread over 14 bits leaves most of them
  empty); noise in the flattest areas grows with brightness, as shot noise does (a smoothed or
  synthetic file shows almost none, or the same everywhere); at least 1,600 px;
- **an export came from it:** the fingerprint matches and the pictures agree after alignment
  (edits to tone and colour, crops and down-sizing are fine), and the export isn't larger than
  the raw;
- **nobody framed it already:** the same raw (by hash) or the same picture under another key is
  refused.

The record then commits to the original: the raw's SHA-256, size, format and file name, the
camera's make, model and serial (when recorded), lens, capture time, the developed size and bit
depth, the checks it passed, and for an export how closely it matched (picture agreement). The
raw itself never leaves the computer. In a dispute, the photographer produces the raw: its hash
matches the record, and a thief can't produce it.

Framing straight from a raw uses a neutral development (as-shot white balance, the camera's
colour matrix, sRGB).

**Processed raws** (Apple ProRAW, merged HDR DNGs) hold pixels already developed from several
shots, not the sensor's mosaic. They frame as self-declared, labelled "camera photo
(computational)" with the camera's details, and are never accepted as verified originals.

**Verify takes raw files too:** a raw whose hash a record holds is "the camera original of" that
frame; a genuine raw showing a photo someone else framed as self-declared is the evidence for a
dispute.

## 6. The signed record

*Code: `record.rs`, `profile.rs`.*

**The record** (JSON) holds:
- the record ID (the watermark's 64-bit ID, in hex), the photographer, their contact and public
  key, the time framed and the title;
- the AI-training terms (`no`, `ask` or `yes`) and the matching IPTC Data Mining value
  (`DMI-PROHIBITED-AIMLTRAINING`, `DMI-ALLOWED` with constraints, `DMI-ALLOWED`);
- the framed size, and SHA-256 hashes of the framed pixels and of the fingerprint;
- the trust level, the original (section 5), the capture (section 4) and the photo's details.

It is signed with the photographer's **Ed25519** key.

**In the file:** an XMP packet (JPEG APP1, PNG iTXt) holding `plus:DataMining` (and
`plus:OtherConstraints` for "ask"), which tools such as exiftool and Photo Mechanic already read;
the creator; the camera details; the per-photo details in the standard fields photo tools show
(`dc:description`, `dc:rights`, `xmpRights:UsageTerms` and `WebStatement`,
`Iptc4xmpCore:Location`); and the signed record itself (`rakkan:Record`, base64).

**Details that change after framing.** The pixels carry only an ID, so details change without
re-framing:
- **Profile:** name, contact, website, social links, default licence, copyright line and open
  "label: value" fields, signed by the photographer's key. Every save is a new version, and
  Verify shows the latest, for old photos too.
- **Amendments:** signed changes to one record (terms, title, details). The original record
  stays as the dated proof; the newest amendment wins.
- **Hand-over:** the old key signs everything over to a new key. Changes it signs after that are
  ignored, so a copied key that has been handed over can't change anything.
- **Caps:** 40 fields, 60-character labels, 500-character values. Rakkan warns about text that
  looks like a phone number, an email address or a street address, because all of it is public.

## 7. The watermark

*Code: `wm.rs`.*

**Payload.** The 64-bit ID plus a **CRC-24** (88 bits) goes through a **convolutional code**
(constraint length 7, rate 1/3: 282 coded bits). It's read back with a **soft-decision Viterbi
decoder**, which uses how strongly each bit read, not just its sign: it has corrected 52 of the
282 bits in a single read. The CRC means the reader returns the right ID or nothing; a chance
pass is about 1 in 16 million per decode, and a find must also agree with the fingerprint.

**Pattern.** A 128 × 128 tile of 32 × 32 cells (4 × 4 px on a 1,600 px photo). Each coded bit,
and a sync pattern, is a ±1 pattern over the 1,024 cells: scrambled **Walsh–Hadamard** rows, so
they are exactly orthogonal and reading one picks up none of the others. The sync keeps 12 % of
the energy and the bits share the rest. The tile repeats across the picture, and starts at a
random whole-cell offset in each photo (1,024 positions), so framed photos can't simply be lined
up and averaged.

**Sized to the photo.** Cells scale with the photo's long edge (base 1,600 px), so a big photo
re-shared down to 720 px still has cells larger than a pixel.

**Embedding.** The pattern is added to the brightness at strength 5, scaled by a texture mask:
- **Texture hides it**, so busy areas get up to 1.6× the strength. Texture is measured at the
  pattern's own scale (on a copy blurred to the cell size) and the smaller of two window sizes
  wins, so grain, sensor noise and fine ribbing don't count as cover, and a smooth patch between
  two edges doesn't borrow their busyness.
- **Flat areas get 0.15×**, below the grain of clean digital skies.
- **Grain allows a faint pattern** (up to 0.4×), which the grain itself hides; without it dark,
  noisy photos carry too little to read.
- **Regular stripes and grids** (corrugated and ribbed walls, blinds, grates) show any break in
  their regularity. They have very high orientation coherence (0.93–0.99 from the gradient
  structure tensor, against 0.2–0.45 for grass, bark, gravel or concrete), so above 0.75 the
  strength falls smoothly, by up to 80 % at 0.9.
- **Deep shadows and hard edges** get less.

**Reading.**
1. Measure how much the copy was resized and turned from the repeating lattice (whitened
   autocorrelation over the largest square that fits, up to 2,048 px), searching scales up to 6×
   enlargement; the framed scale is tried too.
2. Warp the copy back, fold it onto one tile, and find the tile's offset from the sync pattern.
   Pixels are weighted by 1 / (local variance + 1.5²), so quiet areas, where the pattern reads
   cleanly, count most.
3. Read every pattern at once with a fast Walsh–Hadamard transform, decode the 6 strongest
   alignments (sync strength at least 4) in turn, and keep the first that passes the CRC.
4. If the whole picture fails, try overlapping windows.
5. If it still fails but the fingerprint finds the photo, the matched points give a perspective
   map: the copy is warped into the registered photo's frame and read there. That straightens
   phone shots of a screen, which the watermark alone can't measure.

**How it looks.** On 349 photos of every kind, the median change is 1.3 brightness levels
(RMS), about 45 dB PSNR, and no photo's worst 2 % of areas falls below SSIM 0.97. It can't be
seen in texture or film grain, or in clean skies at 100 % zoom:

![The four smoothest skies at 100 % zoom: original, a stronger flat-area setting, and the
default](docs/images/visibility-skies.png)

*Clean skies at 100 % zoom: the original (left), a stronger flat-area setting that shows as
faint grain (middle), and the default (right).*

![Bark at 100 % zoom, original and watermarked](docs/images/visibility-bark.png)

*Dense texture holds the most pattern and still hides it: original (left), watermarked
(right).*

## 8. The secret mark

*Code: `wm.rs` (secret pattern), `recovery.rs` (seeds), `ops.rs` (reading).*

The public watermark's reading key ships with every copy of Rakkan, so anyone can read a photo's
ID, rebuild its exact pattern, and subtract it. Tested on real photos, that removes the public
mark cleanly. Keeping the code private would only delay it.

**The secret mark** is a second pattern of ±1 cells (4 px at 1,600 px, scaled like the public
cells) that never repeats across the picture and differs for every photo. It comes from a seed. Once
the photographer has made recovery words, the seed is HKDF-SHA256 of their secret-mark key (from
the words, section 13) and the record ID, so the words alone make every secret mark checkable
again; before that, it's random and kept in the photographer's local registry. Either way it's
never written to the file, the record or the public registry.

It shares the public mark's texture mask at 0.37 of its strength, with the public mark at 0.93,
so the total change is the same as one mark alone (0.93² + 0.37² ≈ 1).

**Reading it.** Without the seed there's nothing to compute, subtract or average. With it: the
fingerprint finds the record, the copy is straightened into the registered frame, the placement
is fine-tuned on a grid of quarter-cells (the best shift overall, then per block, fitted with an
affine correction), and the seed's pattern is correlated with the copy's noise-weighted detail.
The result is a z-score, about 0 ± 1 without the mark; **6 or more is a find**. About 0.3 s.

| Copy (6 photos, 3,000 px) | Public mark | Secret mark | Lowest score |
|---|---|---|---|
| Framed (JPEG 92) | 6/6 | 6/6 | 15.3 |
| Social media (1,080 px, JPEG 75) | 6/6 | 6/6 | 16.1 |
| Crop 50 % | 6/6 | 6/6 | 8.0 |
| Turned 20° | 6/6 | 6/6 | 15.3 |
| Phone shot, strong slant | 0/6 | 6/6 | 11.3 |
| Mirrored | 0/6 | 6/6 | 15.3 |
| **Public mark subtracted** | **1/6** | **6/6** | **16.2** |
| Median filter + 720 px + JPEG 70 | 4/6 | 6/6 | 7.2 |
| Screenshot re-saved 3 times | 6/6 | 6/6 | 16.5 |

Wrong seeds on the same copies never scored above 4.2.

## 9. The point fingerprint

*Code: `fp.rs`.*

**Points.** The photo is scaled to 1,024 px on its long edge and searched at 6 sizes (steps of
1.3×) for corner-like points (Harris), spread across the picture: up to 600 for a copy. A
registered photo is fingerprinted at up to 2,048 px, over 9 sizes, with up to 1,500 points, so
tight crops still find detail to match.

**Descriptions.** Each point gets an orientation and a 256-bit description of its surroundings
(rotated BRIEF, as in ORB), which stays the same through resizing, turning, JPEG, noise and tone
changes.

**Matching.**
1. Pair up points with close descriptions.
2. Keep the pairs that agree on one geometric transform (RANSAC, then an affine fit); each
   pair's own turn and scale must fit it too. The more flexible perspective fit is used only to
   straighten a copy that has already matched: scoring with it let chance agreements line up.
3. **"Same photo" means at least 12 agreeing pairs spread over at least 6 cells of an 8 × 8
   grid.** Chance agreements cluster on a few repeated objects (windows, tiles, a corrugated
   roof); real copies agree all over.
4. **The picture check.** The copy, lined up by the match, must agree with the registered
   photo's 160 px grey thumbnail pixel for pixel: a correlation of fine detail of at least 0.5.
   Where too little is covered to judge, the match must clear a stricter bar (40 pairs over 10
   cells).
5. The mirror image is tried whenever a match is weak.

**False matches.** 308 photos (294 from standard image benchmarks, full of repeated windows and
tiles, plus real photos), each with 4 altered copies, against every other photo: 472,780
comparisons with unrelated photos.

| | |
|---|---|
| Points alone, wrongly matched | 3 of 472,780 (all on repetitive buildings) |
| **With the picture check, wrongly matched** | **0 of 472,780** |
| Real copies confirmed (original, social, crop, turned) | 100 % |
| Steep phone shots confirmed | 298 of 308 |
| Picture agreement, real copies | 0.87–0.98 (phone shots: median 0.91) |
| Picture agreement, unrelated photos with 10+ agreeing points | highest 0.60, nearly all under 0.25 |

The check matters at scale: 3 in 470,000 sounds small, but a registry compares a copy with every
photo it holds.

## 10. The layout fingerprint

*Code: `layout.rs`, `ops.rs`.*

The point fingerprint is built from fine detail, which heavy blur, tiny copies and AI redraws
destroy. The layout fingerprint describes the picture's broad layout instead: a **63-bit code**,
the signs of the 8 × 8 lowest DCT frequencies (DC dropped) of a 32 × 32 reduction against their
median, as in perceptual hashing.

- A registered photo gets codes for the whole picture and for windows at 1, 0.85, 0.7, 0.55 and
  0.4 of its size (in its own shape and square), so a crop can meet one. A copy gets codes for
  itself, its centre at 0.85 and 0.7 (a screenshot with a border) and its mirror image. All come
  from the 160 px thumbnail.
- A code within **9 bits** is only a candidate. It counts when the pictures agree: the
  correlation of their detail (each minus its local 9 × 9 mean), after fine-tuning size (±8 %)
  and position, must be **at least 0.6**. The secret mark is checked from that placement too.
- Verify uses it only when the watermark and the point fingerprint both fail, and says the copy
  was **found by likeness alone**.

| Copy (349 photos, made at 1,080 px) | Found (≤ 9 bits) | Pictures agree ≥ 0.6 | Lowest agreement |
|---|---|---|---|
| Social media (JPEG 75) | 349 | 349 | 0.99 |
| Blur σ4 + 720 px | 349 | 349 | 0.91 |
| 120 px thumbnail | 349 | 349 | 0.91 |
| JPEG quality 5 | 349 | 349 | 0.81 |
| Noise σ25 | 349 | 349 | 0.92 |
| Repainted from 240 px | 349 | 349 | 0.99 |
| Redrawn from 50 px | 349 | 347 | 0.47 |

Unrelated photos (242,472 pairs): no candidate agreed above 0.50, apart from two files that were
the same photo exported twice.

**AI redraws.** Six photos framed at 1,600 px, then redrawn with real models: an AI upscaler
that repaints texture (Real-ESRGAN), and a round trip through Stable Diffusion's latent space
(the way diffusion tools see and redraw a photo).

| Redraw | Public mark | Secret mark | Points | Layout | Found |
|---|---|---|---|---|---|
| Upscaler ×2 from 800 px | 6/6 | 6/6 | 6/6 | 6/6 | 6/6 |
| Upscaler ×4 from 400 px | 3/6 | 5/6 | 6/6 | 6/6 | 6/6 |
| SD latents, full size | 5/6 | 4/6 | 6/6 | 6/6 | 6/6 |
| SD latents from 800 px | 0/6 | 1/6 | 6/6 | 6/6 | 6/6 |
| SD latents from 800 px + noise | 0/6 | 0/6 | 4/6 | 6/6 | 6/6 |

The marks survive upscalers and a light pass through the latent space and are gone after a
rougher one; every redraw was still found, the last ones by the fingerprints alone. A full
diffusion redraw at high strength changes the composition and is beyond all of these; what it
keeps of a photo, a person can judge by eye, which is why Verify says when a find rests on
likeness alone.

## 11. Verifying a copy

*Code: `ops.rs` (`verify`), `credentials.rs`.*

Verify reads every layer it can and cross-checks them:

1. **Metadata:** a signed record, checked against its signature; Content Credentials, checked
   and compared with the record.
2. **Watermark:** read directly, then after straightening if the fingerprint finds the photo.
3. **Point fingerprint** against the registry, with the picture check; mirrored if weak.
4. **Secret mark**, where the photographer's key holds its seed.
5. **Layout fingerprint**, only if the watermark and points both failed.

**Outcomes:**
- **Framed**, with how it was found, the record, its terms as they stand now (latest profile and
  amendments) and its place in the public ledger.
- **Not genuine:** the watermark names one photo but the picture is another (a watermark lifted
  and pasted elsewhere), or a record whose signature doesn't check.
- **No frame.**

The watermark doesn't depend on the picture, so it could be copied onto something else. A real
frame needs the watermark and the picture to agree.

## 12. Content Credentials (C2PA)

*Code: `credentials.rs`.*

C2PA is the open standard behind Content Credentials: a signed manifest inside the file that
cameras, editors, platforms and inspection tools read. Every framed photo carries one:

- **`cawg.training-mining`** from the AI terms, for generative training, training, inference
  and data mining alike: no → `notAllowed`; ask → `constrained` ("Ask the photographer first:
  <contact>"); yes → `allowed`.
- **`c2pa.actions.v2`**: `c2pa.created` with the photo's IPTC digital source type, and
  `c2pa.watermarked.unbound` for the marks.
- **`cawg.metadata`**: the photographer, title and rights line.
- **`rakkan.record`**: the record ID (the watermark's), the public key, and hashes of the signed
  record and the fingerprint. When a platform strips the manifest, the watermark leads to the
  same record; when it survives, it names the record without a watermark read.
- **The source's own credentials carry on:** if the file being framed has valid Content
  Credentials (a camera that signs, an editor's export), they become the parent ingredient.

**Signing.** With the photographer's own Ed25519 key, the same key as the record. C2PA needs an
X.509 certificate from an authority (self-signed is refused), so Rakkan issues one locally: an
authority per photographer whose key is derived from theirs (so it comes back with the key), and
a certificate for their key, valid 2020–2099. Validators report the manifest as **valid** but
not **trusted**: the signer isn't on the C2PA trust list.

About 12 KB and 0.05 s per photo, added after encoding, so it's the last change to the file.
Most social platforms strip it with the rest of the metadata, which is why the watermark and
fingerprints are the backbone. SDK: `c2pa` (contentauth/c2pa-rs) with its pure-Rust crypto.

## 13. Keys, recovery words and backups

*Code: `record.rs` (keys), `recovery.rs`.*

**The key** is an Ed25519 key pair, kept in the operating system's password store (Keychain on a
Mac, Credential Manager on Windows) or in a key file.

**24 recovery words** (256 random bits, BIP-39 words), meant for a password manager. From them,
with HKDF-SHA256 and separate labels:
- the **recovery key** (Ed25519). Its public half is registered in the profile, and the first
  profile version that names one decides, so a stolen daily key can't swap in its own;
- the **backup key**;
- the **secret-mark key** (section 8).

The words are never stored.

**Backups** are compressed and encrypted (ChaCha20-Poly1305), written after each batch and change
to iCloud Drive when there is one, otherwise Documents; the newest five are kept. Each backup is
a small **manifest** (the key file, the registry's small files, and for each photo's entry its
path, SHA-256 and the pack holding it) plus **packs** of entries, up to 48 MB each, never
rewritten. A backup packs only what's new or changed since the last one: at 3,000 photos, a
backup after 20 new photos takes about a second and adds 2 MB. A restore checks every path, that
every pack is there and every entry's hash before writing anything, and writes the key last.

**A stolen key.** A **takeover**, signed by the recovery key, hands every key that registered it
to a new key and revokes them from a date. It overrides any hand-over the stolen key signed (a
thief's first move). Amendments the old key signs after that date are ignored, and photos it
frames after it are flagged in Verify.

**A new computer:** the words and a backup bring back the same key and registry; the words alone
make a new key that takes over, with an empty registry.

## 14. The registry and the public ledger

*Code: `record.rs` (local registry), `ledger.rs`, `registry_api.rs`, `sync.rs`, `ots.rs`,
`bin/rakkan-registry.rs`.*

### The local registry

On the photographer's computer: one JSON file per framed photo with the signed record, both
fingerprints, the thumbnail and the ledger receipt. Lookup is by watermark ID, or by fingerprint
search over all entries.

### The public registry

Three places, three jobs: **the ledger is the permanent proof, the index is the public
reference, the photographer's computer is for their own use.**

**The ledger holds proofs, not data.** An append-only Merkle log, the tree of Certificate
Transparency (RFC 6962, with inclusion and consistency proofs checked as in RFC 9162, tested
against the RFC's own values). One leaf per signed item (record, profile version, amendment,
hand-over, takeover): SHA-256 of `rakkan-ledger-v1 <kind>\n` plus the item's JSON. The operator's
Ed25519 key signs the tree heads (size, root, time). Every item carries a signature only its key
could make, so nobody can browse the log to learn who framed what or confirm a guess.

**Receipts.** Each synced item comes back with its leaf index, the proof path and the signed
tree head. Rakkan checks it against the registry's log key (pinned on the first sync: a registry
that changes its key is refused) and keeps it with the photo, so it travels with the backups.

**A verifier trusts nothing:** hash the item → climb the receipt's path → compare with the tree
head → check the head's signature and its Bitcoin timestamp. Milliseconds, with a receipt of
about 20 hashes at a million items.

**Timestamps.** The registry stamps its signed tree head with **OpenTimestamps** on Bitcoin once
a day when the log has grown, and upgrades pending stamps hourly until Bitcoin confirms them. The
`.ots` format is read and written natively, and only calendars on an allowlist are asked. A
record's date is then a chain anyone can check: record → leaf → inclusion proof → signed tree
head → `.ots` proof → a Bitcoin block's Merkle root → that block's time. That settles backdating:
a record signed by a key after its revocation counts only if its stamp is earlier.

**The index** holds the data behind the ledger (records, fingerprints, layout codes,
thumbnails), where it can be corrected or deleted while the hash stays in the ledger.
Fingerprints are never published in bulk, so nobody can download them to test edited copies
against. Its rules: a record must carry the fingerprint it signed and can't take another
record's ID; only the key holding a record (after hand-overs and takeovers) can amend it;
nothing is overwritten; re-sending changes nothing; secret-mark seeds are never sent.

**API:**

| | |
|---|---|
| `POST /v1/items` | Sync signed items; returns receipts |
| `GET /v1/head`, `GET /v1/consistency?from=N` | The signed tree head; proof the log was only appended to |
| `GET /v1/records/ID` | A record as it stands now, with its receipt |
| `GET /v1/terms/ID`, `POST /v1/terms` | "May I train on this?" for one or up to 1,000 IDs, in the CAWG words `notAllowed`, `constrained`, `allowed` |
| `POST /v1/search` | Find a record from a copy's fingerprint and a grey copy of at most 768 px |
| `POST /v1/check`, `GET /check` | The Check a photo page and its search |
| `GET /r/ID` | The certificate page: thumbnail, photographer, terms, trust, capture, signature, place in the ledger |
| `GET /v1/stamps`, `GET /v1/stamps/SIZE`, `GET /v1/proof?leaf=…&size=N` | Timestamps and an item's proof under a stamped head |

Verifying is free for everyone, AI companies' checks included. The server rate-limits each
address (600 requests and 30 searches a minute) and expects a TLS proxy in front.

**Check a photo** (`/check`) lets anyone drop in a photo, or take one on a phone, and see who
owns it and its terms, with a link to its certificate. The page makes a grey copy of at most
1,024 px in the browser and sends only that; the registry fingerprints it, searches, and keeps
nothing.

## 15. Evidence packs

*Code: `pack.rs`.*

A PDF for a takedown request or a dispute, made from what Verify finds:

1. **The match:** the registered photo beside the copy, with the agreeing fingerprint points
   joined by lines (up to 60), and what matched: points and areas, picture agreement, watermark,
   secret mark and layout, with a plain notice when a find rests on likeness alone.
2. **The record:** the signed record and what has changed since, Content Credentials, the ledger
   receipt and the Bitcoin date.
3. **How anyone can check each item again**, and what the trust level does and doesn't show.

The signed record, the full Verify report and, once synced, the receipt and the Bitcoin stamp
proof are attached inside the PDF. The original and the secret-mark key are never included: the
registered photo is shown from the 160 px thumbnail, or from a framed copy, which must carry this
photo's signed record (so the original is refused).

## 16. Privacy: what leaves the photographer's computer

- **Never:** the original, the raw file (only its hash, inside the signed record), the
  secret-mark seeds or key, the recovery words, the private key.
- **When syncing to a public registry:** the signed items (records, profile versions,
  amendments, hand-overs) and their index data: fingerprints, layout codes and the 160 px grey
  thumbnail.
- **When searching or checking a copy:** the copy's fingerprint and a small grey copy, not kept.
- **In the framed file:** the signed record, the camera details (never GPS), the per-photo
  details and the Content Credentials. All of it is public, which is why Rakkan warns about
  personal details in text fields.

## 17. How it's tested

**In the app and the command-line tool:**
- **Test copies:** 12 copies of a framed photo like the ones it meets online (stripped, social
  media, screenshot, re-shared twice, a white square border, crops, turned, mirrored, phone shots
  at three slants), each verified.
- **False-match scan:** every photo in a folder, and 4 altered copies of each, against every
  other photo, reporting any wrong match, plus duplicates and burst shots found along the way.
- `wmproto`: the watermark on its own against an attack suite (JPEG, resizing, crops, blur,
  noise, tone, social media, screenshots, phone shots).

**Watermark on real photos** (phone, film scans and digital camera, 64-bit ID, default
settings):

| What happened to the copy | Read back |
|---|---|
| JPEG to quality 45; resized 35–150 %; cropped to 60 %; blur, noise, tone | every photo |
| Social media (1,080 px + JPEG 75); screenshot (shrink + blur + JPEG 85) | every photo |
| Re-shared twice (1,080 px / JPEG 75, then 720 px / JPEG 70) | every photo |
| Enlarged 3× | every photo |
| A quarter of the photo shrunk + JPEG 60 | 6 of 8 |
| Cropped to 30 % | 6 of 8 (the fingerprint finds the rest) |
| Unmarked photos wrongly reporting an ID | none |

**Phone shots of a screen** (14 photos at 3 angles, through Verify): all 42 traced, the
watermark taking part in 41 (15 read directly, 26 after straightening by the fingerprint).

**Across all layers,** every altered copy in every test was identified by at least one layer:
the fingerprint and the watermark fail in different places and cover each other.

The test suite (`cargo test`) covers each layer with generated pictures, plus fixed-answer tests
that pin the key derivations, so a change that would break photographers' recovery words,
backups or secret marks fails loudly.

## 18. Limits

- **It signals; it doesn't block.** Rakkan makes ownership provable and permission
  machine-readable. Honest crawlers can check; dishonest ones can be called out with evidence.
  Tools that degrade training (such as Glaze and Nightshade) are a different approach and can
  sit alongside it.
- **It isn't tamper-proof.** The method is open, and an expert can remove the public watermark.
  The secret mark and the fingerprints are the defence, and they're much harder to defeat without
  visibly changing the picture.
- **The evidence gate stops casual misuse,** not a determined forger editing metadata. Verified
  frames from raw files are the strong evidence.
- **A raw can be faked,** by wrapping a JPEG's pixels in a DNG. The camera-raw checks catch the
  usual tell-tales (resolution, sensor levels and noise), but not every possible forgery.
- **Tight crops and very small copies** can lose the watermark; the fingerprints usually find
  them.
- **A full AI redraw** that changes the composition is beyond any of the layers.
- **Content Credentials** show as valid but not trusted, because photographers' certificates
  come from a local authority, not one on the C2PA trust list.
- **Search scans every photo,** fine for a personal library and a small registry. A large public
  registry needs an index: the 63-bit layout codes allow fast Hamming search, and the feature
  points an inverted index.
- **The false-match rate** is measured on hundreds of photos (472,780 comparisons), not millions.
