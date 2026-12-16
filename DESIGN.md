# Rakkan: design

*Draft, 25 October 2026. Thinking in progress, not a spec. A working prototype of all three
layers is in `prototype/` (see the README).*

**Rakkan** is an export option ("Export JPEG with Frame") for LightCraft and PhotoCraft. Like the
glass over a framed print, it protects the photo without changing how it looks. It does three
jobs:

1. **Proves who made the photo**, even after the photo's metadata has been stripped.
2. **Carries the photographer's terms**, especially "may AI be trained on this?", in a form
   machines can read.
3. **Leads anyone who finds a copy back to the photographer**, by phone scan, upload or
   automated check.

## Why metadata alone can't do it

Platforms don't remove metadata from a file. They decode the image to a grid of pixel colours,
resize and re-compress it, and write a brand-new file, copying nothing else across.
Screenshots do the same. So nothing hidden in the file container survives: no extra
section, pseudo-file or format trick, however clever.

Only two things survive re-sharing:

- **The pixels.** Anything machines can still read afterwards must be a change to the pixels,
  however faint.
- **Records kept somewhere else**, which a copy can be matched against.

Rakkan uses both.

## Three layers

| Layer | What it is | Survives stripping? | Job |
|---|---|---|---|
| **Signed record** | A statement signed with the photographer's private key and embedded in the file's metadata. It says who made it, when, the licence and the AI-training terms. | No | The full, provable details while the file is intact. |
| **Watermark** | An invisible ID woven into the pixels (the prototype in `prototype/`). | Yes: JPEG, resizing, crops, screenshots, phone photos of a screen | Points to the record in the registry, so stripped copies get their details back. |
| **Fingerprint** | A short code computed from the picture's own content (its distinctive shapes and features). The signed record includes it. | Yes, even if the watermark is damaged | Finds the record from the picture alone ("the picture is its own key"). |

The fingerprint is signed together with the record, so a stolen copy still matches a record
that only the photographer's key could have signed. That is the "image as public key" idea in
practical form.

### Standards to build on, not reinvent

- **C2PA / Content Credentials** is the open standard for signed records ("manifests")
  embedded in media. It already treats a watermark as a *soft binding*: the way to recover a
  manifest after the metadata has been stripped. That is exactly the watermark's job here.
- **CAWG training-and-data-mining assertion** (`cawg.training-mining`) states inside a C2PA
  manifest whether AI training is allowed, not allowed or constrained.
- **IPTC Photo Metadata 2023.1** added a **Data Mining** property using the PLUS vocabulary
  (`DMI-ALLOWED`, `DMI-PROHIBITED-AIMLTRAINING`, `DMI-PROHIBITED-GENAIMLTRAINING`,
  `DMI-PROHIBITED`, …). Write it as well, because many existing tools read IPTC.

Open question for the LightCraft maintainers: C2PA's reference implementation is led by Adobe,
and the ArtCraft projects avoid Adobe material. A clean-room, pure-Rust implementation of the
published specification would sidestep that, but the call is theirs.

## Export flow (what the photographer sees)

1. In Export, tick **Frame this photo** and pick the AI-training terms:
   **Not allowed** / **Ask me** / **Allowed**. A default can be set once in Preferences.
2. The first time only, the app creates the photographer's key and walks them through backing
   it up (below).
3. On export, the app:
   - checks the photo isn't already framed (by watermark and fingerprint), and stops if it is;
   - records the trust level from the source (camera-signed, raw, or a processed file);
   - computes the fingerprint;
   - gets an ID from the registry;
   - embeds the watermark;
   - signs and embeds the record (C2PA manifest plus the IPTC Data Mining field);
   - registers the record.
4. The photographer gets the file plus the link to its public certificate page.

**Rakkan runs last in the export pipeline**, after resizing (whatever resampling filter is chosen)
and output sharpening, so the watermark and the fingerprint are made from the final pixels.
Marking the full-size photo and then shrinking it would shrink the pattern too. That is the
weakness the double re-sharing test exposes, and it would be self-inflicted.

Offline export still works: it signs and watermarks with a locally reserved ID and registers
the record when the app is next online.

## The photographer's key

Most people won't manage a key file, so the app does it for them and asks for one thing only:
a backup.

- **Storage:** the operating system's password store (Keychain on macOS, Credential Manager on
  Windows, the Secret Service keyring on Linux). There's no file to look after day to day.
- **Backup:** a recovery phrase of 12 to 24 plain words to write down, shown when the key is
  created. The app reminds the photographer later if they skipped it. A password-protected
  backup file is the alternative.
- **Teaching:** one plain sentence at creation, repeated in the reminder: *"These words are the
  only way to prove these photos are yours if you change computers. Write them down and keep
  them somewhere safe. We can't recover them for you."*
- **Lost key:** photos already signed stay provable, because signatures don't expire. The
  photographer makes a new key and links it to their registry account, so new photos carry on
  under the same name.
- **Stolen key:** the registry marks the key revoked from a given date, like cancelling a bank
  card. Records signed after that date aren't trusted.

## The public registry: a PSA for photos

The model is PSA card grading. The slab label carries a certificate number, and anyone can look
it up and see the card, its grade and its history. Here the watermark is a label that can't be
peeled off.

**Certificate page** for each framed photo:
- thumbnail;
- photographer and contact;
- licence and AI-training terms;
- a **Request permission** button;
- proof that the record was signed by the photographer's key, and when.

**Three ways in:**

1. **ID:** read from the watermark by a phone app or browser extension.
2. **Upload:** match a copy by its fingerprint, even with the watermark gone.
3. **API for AI companies:** "may I train on this?" returns allowed, not allowed or ask, in
   bulk, so honest crawlers can respect it at scale.

**What it stores:** the signed record, the fingerprint, the public key and a thumbnail. It
never stores the full photo, so the registry can't become a library worth scraping.

**Who runs it:** to begin with, one registry run by the project. Design for several from the
start: each ID carries a registry prefix, like the domain in an email address. Then no single
company owns photographers' records, and records can be mirrored and exported so the registry
can't hold anyone hostage.

**Disputes** (someone steals a photo and frames it first): settled by evidence level first and
time second. See *Proving ownership* below.

### The ledger, the index and the photographer's copy (#15, decided 3 November 2026)

Three places, three jobs: **the ledger is the forever proof, the public index is the public
reference, the photographer's computer is for their own use.** The owner's decisions:

1. **The ledger holds proofs, not data.** An append-only Merkle log (as in Certificate
   Transparency) of hashes: one leaf per signed item (record, profile version, amendment,
   hand-over, takeover), leaf = SHA-256 of the signed item. The data behind it (records,
   fingerprints, layout codes, thumbnails) lives in the index, where it can be corrected or
   deleted (privacy law) while the hash stays. Fingerprints are never published in bulk, so
   nobody can download them to test edited copies against; the verify service is rate-limited.
   No one can browse the log to learn who framed what, or confirm a guess: every item includes
   a signature only its key could make.
2. **Secret-mark seeds stay with the photographer.** They come from the recovery words (#9), so
   public verify uses the watermark and the two fingerprints, and the secret mark is produced in
   a dispute by the photographer. A public service never holds a key that could strip marks.
3. **Timestamps from OpenTimestamps on Bitcoin** (not an Ethereum L2): free, batched, no wallet,
   the most durable chain. The log's root is stamped daily (more often is free too); a stamp
   confirms within a few hours, when the next Bitcoin batch lands. The project can run its own
   calendar server beside the public ones. A second chain can be added later without changing
   anything else.
4. **Sync.** Everything is already signed and append-only, so there are no conflicts to resolve:
   the app uploads new signed items with their index data and gets back a receipt (leaf index,
   Merkle path, signed tree head), which it keeps with the item in the local registry (and so in
   the encrypted backups). It collects the stamp proof once the stamp confirms. Order in the log
   settles "framed before or after the key was revoked" (#32).
5. **One operator to start, mirrorable by anyone.** Signed tree heads let any mirror or auditor
   check the log was only ever appended to, never rewritten; more operators can join later
   without changing the format.
6. **Pricing: a yearly subscription, cheap (about A$10–20).** Verifying is always free for
   everyone, AI companies' checks included.

**Claiming a timestamp.** The photographer shows the signed item (hashing it gives the leaf), the
receipt (climbing it gives the root, which matches the Bitcoin stamp: the item existed by then,
unchanged), and that they hold the key (signing a fresh challenge, or by their recovery words).
The log stays anonymous until they choose to show their copy, which lives in the framed file's
metadata, the local registry and its backups, and the index.

**How a verifier checks** (no trust in the operator): hash the item → apply the receipt's path →
compare with the tree head → check the tree head's signature and its OpenTimestamps proof against
the Bitcoin block header. Milliseconds, with a receipt of about 20 hashes (under 1 KB) at a
million items a day.

**Built (prototype, 3 November 2026).** `rakkan-registry` (feature `registry`) serves the
ledger and the index over HTTP, and `rakkan sync URL` (or *Sync now* on the Key & data tab)
sends a photographer's signed items:
- **Ledger** (`ledger.rs`): RFC 6962's tree (Certificate Transparency), with inclusion and
  consistency proofs checked as in RFC 9162; tested against the RFC's own values and for every
  leaf of trees up to 33 items. Leaf = SHA-256 of `rakkan-ledger-v1 <kind>\n` plus the signed
  item's JSON. The operator's Ed25519 key signs tree heads (size, root, time).
- **Receipts**: each uploaded item comes back with its leaf index, the proof path and the signed
  tree head. Rakkan checks it against the registry's log key (pinned on the first sync: a
  registry that changes its key is refused) and keeps it in `receipts/`, so it travels with the
  registry folder and the encrypted backups. `rakkan receipt ID` checks one offline; Verify
  shows "in the public ledger as item N of M".
- **Index** (`registry_api.rs`): the same format as the local registry, filled by the same rules:
  a record must carry the fingerprint it signed and can't take another record's ID; only the key
  holding a record (after hand-overs and takeovers) can amend it; nothing is overwritten; seeds
  are never sent or stored. Re-sending an item changes nothing.
- **API**: `POST /v1/items`; `GET /v1/head`; `GET /v1/consistency?from=N`; `GET /v1/records/ID`
  (as it stands now, with its receipt); `GET /v1/terms/ID` and `POST /v1/terms` (up to 1,000 IDs:
  the "may I train on this?" check, in the CAWG words `notAllowed`, `constrained`, `allowed`);
  `POST /v1/search` (a copy's fingerprint and a grey copy of at most 768 px: never the photo;
  feature points with the picture check, then the layout fingerprint); `GET /r/ID`, the
  certificate page (thumbnail, photographer, terms, trust, capture, signature, ledger place,
  Request permission).
- **Stamps** (#32): the server stamps the ledger's root with OpenTimestamps once a day when it
  has grown, and upgrades pending stamps hourly until Bitcoin confirms them; see *Trusted
  timestamps* below. `GET /v1/stamps`, `GET /v1/stamps/SIZE` (signed head and `.ots`),
  `GET /v1/proof?leaf=HEX&size=N` (an item's proof under a stamped head).
- **Limits of the prototype:** plain HTTP (put it behind a TLS proxy), files on disk, linear
  search, a per-address rate limit (600 requests a minute, 30 searches), no subscriptions yet.

**Costs (rough, to check when built).** Per photo the index holds about 100 KB (fingerprint
~70 KB, thumbnail ~17 KB, record and layout codes a few KB). 100 photographers × 5,000 photos =
500,000 photos ≈ 50 GB. One modest server (4 cores, 8 GB, 100 GB disk) plus off-site backups and
a domain: roughly A$600–1,200 a year; OpenTimestamps is free. 100 subscribers at A$10–20 cover
that, before payment fees and GST (if registered); worth proper advice on payments and consumer
law before launch. Search at that size needs indexes rather than today's linear scan: the 63-bit
layout codes allow fast Hamming search, the feature points an inverted index.

## Proving ownership: originals and trust levels

*Added 25 October 2026.* Framing alone proves only that someone held a copy. Anyone with a
JPEG could frame it, and if the earliest frame won, a thief who framed a published JPEG first
would beat the photographer. Ownership has to rest on something a thief almost never has: the
**camera original**.

A raw file is that original:
- it has the full sensor resolution, while published copies are usually smaller;
- it carries the sensor's own noise and colour-filter data;
- it records the camera's make, model, serial number and capture time;
- it usually sits among the frames shot just before and after it.

### Trust levels

Every record states how strong its evidence is. The certificate page shows the level, and a
dispute is decided by level first, time second: a lower level never beats a higher one.

| Level | Framed from | What it proves |
|---|---|---|
| **Camera-signed** | A photo signed by the camera or phone at capture (Content Credentials; supported by some newer cameras and phones) | That device took it. The strongest evidence. |
| **Verified original** | A raw file (or DNG), or for film a full-resolution scan of the negative | The framer held the camera original at framing time |
| **Self-declared** | A JPEG, HEIC or other processed file | Only that the framer held a copy and made a claim |

### How a verified frame works

1. LightCraft frames from the raw in the catalog, which is where the photographer already
   works.
2. The signed record commits to the original:
   - a SHA-256 hash of the raw file (the raw itself is never uploaded);
   - the camera make, model and serial number, and the capture time;
   - the original's resolution.
3. The registry adds a trusted timestamp.
4. **In a dispute, the photographer produces the raw.** Its hash matches the one recorded at
   framing time, and its resolution and camera details match the record. A thief can't produce
   it.

*Built 26 October 2026 (#4).* Raw files are read with LightCraft's pure-Rust raw decoder
(`lightcraft-raw`, MIT OR Apache-2.0, pinned to a LightCraft commit). A frame becomes **verified**
in two ways: framing an export together with the raw it came from, or framing straight from the
raw (a neutral development: as-shot white balance, the camera matrix, sRGB). The signed record
gains `trust` and `original`: the raw's SHA-256, size, format, file name, camera make, model and
serial (when the file records it), lens, capture time, developed size, bit depth, the checks it
passed and, for an export, how closely the export matched the raw (picture agreement). Older
records leave both fields out, so their signatures still check, and count as self-declared.

Before a verified frame Rakkan checks:
- **the raw is a camera raw:** colour-filter (mosaic) data; the fine levels of a 10- to 16-bit
  sensor just above black (an 8-bit JPEG spread over 14 bits leaves most of them empty); and
  noise in the flattest areas that grows with brightness, as shot noise does (a smoothed or
  synthetic file shows almost none, or the same amount everywhere); at least 1600 px;
- **the export came from it:** the fingerprint matches and the pictures agree after alignment
  (edits to tone and colour, crops and down-sizing are fine), and the export isn't larger than
  the raw;
- **nobody framed it already:** the same raw (by hash) or the same picture (watermark,
  fingerprint) under another key is refused. If that frame is self-declared and you have the
  raw, the refusal says the raw outranks it.

**Verify** takes raw files too: a raw whose hash a record holds is "the camera original of"
that frame; a genuine raw that shows a photo someone else framed as self-declared is the
evidence for a dispute; a raw showing a photo whose frame recorded a different raw is flagged
(compare serials and capture times).

On the photographer's Nikon D750 NEF (24 MP, 14-bit lossless compressed): all checks pass (85 %
of the levels above black used; noise 7.7 levels in the shadows rising to 86 in the
highlights); an edited, cropped, brightened export matched it at 98 % picture agreement and
framed as verified; Verify recognised the NEF as that frame's original by its hash. Synthetic
tests (`prototype/tests/raw.rs`) cover a JPEG wrapped as a mosaic DNG (fails the levels and
noise checks), an already-developed DNG (fails the sensor-data check), a mismatched export,
the dispute message, and framing straight from a raw. On the 2-core test machine a verified
frame from an export took about 23 s and framing a 24 MP raw directly about 70 s.

Not yet: the camera serial from maker notes (the D750 keeps it there, so this NEF records none),
camera-signed (Content Credentials) frames, trusted timestamps (#9), and a dispute review
process: Verify gives the evidence, a person still has to weigh it.

### Already framed? Stop

Before signing, export checks the photo against the registry by watermark and fingerprint. If
it is already framed, export stops and shows "already framed by …". If the existing frame is
only self-declared and the new one would be verified, the photographer can open a dispute
instead. This also stops anyone re-framing a photographer's published images.

*Built 26 October 2026 (#5).* `rakkan export` checks three ways before marking: a validly signed
record in the file's metadata, a Frame watermark in its pixels (one this registry doesn't know
is refused too: it was framed elsewhere, and a second watermark would damage both), and a
fingerprint match against the registry (stripped, resized, cropped or mirrored copies). Someone
else's frame → refused, naming the photographer, record and date. The photographer's own earlier
frame (same key) → allowed with a note, since re-exporting at a new size or with new terms is
legitimate. A record whose signature doesn't check is ignored, so a forged record can't block
the real owner. Tested end to end (`prototype/tests/reframe.rs`) and on a real photo's
social-media copy, refused by its watermark. The dispute path waits on trust levels (#4).

### Caveats

- **A raw can be faked.** Tools can wrap a JPEG's pixels in a DNG. Such a fake has the JPEG's
  lower resolution and lacks real sensor noise and colour-filter structure, so it can be
  detected, and a verified frame should run those checks. It isn't impossible, though, which is
  why camera-signed sits above it.
- **Not everyone shoots raw.** Many phone photos exist only as JPEG or HEIC, and film exists
  only as a negative and its scans. Self-declared frames still carry the terms and the
  watermark; they just can't win a dispute against stronger evidence.
- **Raw files are private.** The registry only ever sees a hash. Producing the raw for a
  dispute should go to the reviewer, not the public.

### The evidence gate (#20, built for v0.5)

*Added 30 October 2026.* The user story: someone generates an image with AI and frames it to
claim it. So a picture must show evidence of being a photo before Rakkan frames it at all
(`src/evidence.rs`):

- **Accepted:** a raw file that passes the camera-raw checks; a processed file whose camera
  details hang together (make and model, a capture time not in the future and not after the
  file was last saved); a film or print scan that names its scanner (no capture time needed).
- **Refused:** no make or model; no capture time (unless a scanner); screenshots (EXIF/XMP user
  comment, the IPTC `screenCapture` type, or a screenshot file name in several languages); the
  IPTC source types for generated or synthetic media (`trainedAlgorithmicMedia`,
  `compositeSynthetic`, `algorithmicMedia`, `digitalArt`, …), found in XMP or a Content
  Credentials manifest; an image generator named in Software, CreatorTool or PNG text
  (whole-word match, so "Imagenomic" isn't "Imagen"); and the PNG text chunks that AI image
  tools write (`parameters`, `prompt`, `workflow`).
- **Labelled, not refused:** `compositeWithTrainedAlgorithmicMedia` (generative fill or expand)
  is framed as "camera photo with AI-generated parts"; `algorithmicallyEnhanced` (AI noise
  reduction) as "AI-enhanced".
- **Recorded:** the signed record gains `capture` (IPTC source type, make, model, lens, capture
  time, and the basis: raw file, camera details, or scanner details). The framed copy carries
  the camera details again in EXIF and XMP (make, model, capture time, lens; never GPS) and the
  IPTC digital source type.

On the owner's batch 1 (379 photos and raw-named JPEGs): 265 pass, 114 refused, all for missing
camera details: 64 saved through Picasa, 36 Lightroom exports made with camera info excluded,
11 Instagram downloads, 3 others. As the owner decided, losing those is the accepted collateral;
re-exporting with full metadata, or adding the raw, frames them.

Metadata is easy to forge: the gate stops the casual case only. Raw-backed verified frames and
disputes remain the real defence.

### Burst shots and duplicates (#23, built for v0.5)

*Added 31 October 2026.* The fingerprint and the picture check say "same picture", and they are
right: they can't tell a burst's shots apart by eye. What tells them apart is the shot
(`ops::Shot`): the capture time to a fraction of a second (EXIF SubSecTimeOriginal), the
file's counter (`_DSC6299` vs `_DSC6300`; an edit such as `_DSC6299-Edit` keeps it), and the raw
file's hash. The record's `capture` now keeps the fraction and the framed file's name.

- **Same photographer:** a different shot frames with no note; the same shot again gets "you
  framed this photo before".
- **Another photographer:** still refused, with the reason that it looks like a different shot
  but capture times and file names can be edited. Allowed only when both frames come from
  different raw files (two genuine camera originals), with a note naming the other frame.
- **False-match scan:** a pair whose unaltered photos confirm each other with picture agreement
  of 0.85 or more is "the same picture in two files" (duplicates and re-edits measured
  0.93–1.00), listed apart as a duplicate or a burst, and left out of the wrong-match counts.

## ID size

- 32 bits gives about 4.3 billion IDs. That's fine for a start, but tight for a successful
  registry, especially with registry prefixes taking some of the bits.
- **64 bits** covers the long tail (about 1.8 × 10¹⁹ IDs). It costs some robustness, because
  the same watermark energy is shared between more bits. See *64-bit results* below.
- An error-correcting code wins that loss back and more: see *Error correction results* below.

## 64-bit results

Same 6 demo photos and tests as the README. "32-bit" is at strength 4.5; the 64-bit runs carry
an 80-bit payload (ID + CRC-16).

| Test | 32-bit, 4.5 | 64-bit, 4.5 | 64-bit, 5.5 |
|---|---|---|---|
| Image quality (PSNR) | ~43 dB | ~43 dB | ~41.5 dB |
| JPEG to q45, resize 35–150 %, crops, blur, noise, tone | all 6/6 | all 6/6 | all 6/6 |
| Social media (1080 px + JPEG 75) | 6/6 | 6/6 | 6/6 |
| Screenshot (shrink + blur + JPEG 85) | 6/6 | 6/6 | 6/6 |
| Re-shared twice (1080 px / q75, then 720 px / q70) | 6/6 | 4/6 | 5/6 |
| Phone shot, straight on | 6/6 | 6/6 | 6/6 |
| Phone shot, slight slant | 5/6 | 2/6 | 2/6 |
| Phone shot, strong slant | 0/6 | 0/6 | 0/6 |
| Quarter crop shrunk to 400 px + JPEG 60 | 0/6 | 0/6 | 0/6 |
| False IDs on unmarked photos | 0/6 | 0/6 | 0/6 |

What this shows:
- **64 bits is workable.** Everyday re-sharing still reads back every time, and the CRC still
  prevents wrong IDs.
- **It costs margin in the hardest cases.** Double re-sharing and slanted phone shots both fail
  more often.
- **A stronger mark barely helps.** Strength 5.5 looks worse and gains little, so the margin
  has to come from elsewhere:
  - a proper error-correcting code (the prototype only retries its 3 weakest bits);
  - a larger tile with more cells per bit;
  - for phones, straightening the photo before reading.

## Real-photo results (8 photos)

*Added 25 October 2026.* The photographer's own photos, tested with the full suites. Rakkan
uses 64-bit IDs, so those are the main figures.

| # | Photo | Source | Character |
|---|---|---|---|
| 1 | Bark | Phone | Dense texture everywhere |
| 2 | Walls and shadow | 35 mm film scan | Large flat painted walls, film grain |
| 3 | Window and wall | 35 mm film scan | Large flat rendered wall, film grain |
| 4 | Old house | Phone | Half clean blue sky, corrugated roof, grass |
| 5 | Porta-loo at dusk | Digital camera | Big sky, deep shadows |
| 6 | Painted heart | Phone | Textured court surface |
| 7 | Drain | Phone | Coarse asphalt everywhere |
| 8 | Sunset clouds | Digital camera | Almost all smooth sky |

### Headline

**Every altered copy in every test (8 photos × 26 tests) was identified by at least one layer.**
The fingerprint and the watermark fail in different places, so together they cover each
other.

### Fingerprint

- **207 of 208 tests matched.** The one miss was a 30 % × 30 % crop of the flat film walls,
  and the watermark read that one.
- **No false matches:** 0 of 182 unrelated originals, and 0 of 4,732 altered copies compared
  with other photos (this run also included the 6 demo scenes).
- **Repetitive pictures are the risk.** The house's corrugated roof attracted the most chance
  agreements (up to 20 points). The coverage rule held: those agreements never spread over
  more than 4 of the 64 areas, against a threshold of 6. That margin is narrower than it
  looks, so the rule needs testing on a large photo set.

### Watermark visibility

*Only small 100 % crops of the photos are published here, never the full photos.*

Checked by eye on each photo's smoothest area at 100 % zoom:
- **Invisible in texture and film grain:** bark, asphalt, the painted court, and both film
  scans.
- **Visible as faint grain in clean digital skies** at the first setting: the house, porta-loo
  and sunset photos. Those skies have almost no noise of their own to hide behind.
- **Fix: a gentler flat-area setting** (strength multiplier in flat areas 0.35 → 0.15). The
  skies then looked the same as the originals; PSNR on the sunset photo went from 43.4 to
  49.7 dB. Textured areas are unchanged.

![The smoothest area of all 8 photos, original and first setting (photos 1–4)](docs/images/visibility-first-setting-1.png)
![The smoothest area of all 8 photos, original and first setting (photos 5–8)](docs/images/visibility-first-setting-2.png)

*First setting, every photo's smoothest area at 100 % zoom: original (left), watermarked
(right). The grain shows in the house sky (4), the porta-loo's dusk sky (5) and the sunset
(8). In texture and film grain it doesn't.*

![Four skies: original, first setting, gentler setting](docs/images/visibility-skies.png)

*The gentler flat-area setting (right) on the four smoothest photos.*

![Bark at 100 % zoom, original and watermarked](docs/images/visibility-bark.png)

*Dense texture (the bark photo): original (left), watermarked (right). PSNR here is only
31.6 dB, because a lot of pattern fits in busy texture, and it still can't be seen.*

### Watermark robustness (64-bit)

| Test | First setting | Gentler flat areas | Gentler + pattern sized to the photo |
|---|---|---|---|
| JPEG q45–90, resize 35–150 %, blur, noise, tone, screenshot | 8/8 each | 7–8/8 (all misses on the asphalt photo) | 150 % enlargement drops to 2/8 |
| Crop 60 % / 30 % | 7/8, 7/8 | 7/8, 7/8 | 7/8, 1/8 |
| Social media (1080 px + JPEG 75) | 8/8 | 6/8 | 7/8 |
| Quarter crop shrunk + JPEG 60 | 6/8 | 4/8 | 2/8 |
| Re-shared twice (1080 then 720 px) | 2/8 | 3/8 | 4/8 |
| Phone: straight on / slight slant / strong slant | 8, 2, 0 of 8 | 8, 1, 0 of 8 | 8, 1, 0 of 8 |
| False IDs on unmarked photos | 0/8 | 0/8 | 0/8 |

The first setting at 32 bits did better in the hard cases (re-shared twice 5/8, quarter crop
8/8), which again shows the cost of 64 bits.

### What the results show

1. **Real photos are harder than the demo images for double re-sharing.** The originals are
   bigger (2,576 px against 1,600), so a 720 px copy has shrunk to about a quarter. The
   pattern's 4-pixel cells end up smaller than a pixel.
2. **Sizing the pattern to the photo helps that case** (2/8 → 4/8 at 64 bits) **but breaks
   enlargements and tight crops.** The bigger pattern falls outside the size range the reader
   searches, and a tight crop holds too few repeats. It needs reader changes first: a wider
   scale search and a larger analysis window. Kept as an opt-in test switch (`WM_RELATIVE=1`)
   for now.
3. **Many failures are bit errors, not a lost pattern.** On the asphalt photo the reader found
   the pattern strongly (sync strength about 14, where 6 is the threshold) but misread enough of
   the 80 bits for the check code to fail. The coarse texture is noise to the reader. **This is
   the strongest case for error correction**, which would turn most of these into reads.
4. **The gentler sky setting costs some robustness on sky-dominated photos** (social media 8/8
   → 6/8; the misses are the porta-loo and sunset photos). The fingerprint still identifies
   those copies. Invisibility matters more than a perfect watermark score, so the
   recommendation is the gentler setting plus error correction to win the margin back.
5. **Phone shots:** straight-on shots read every time; slanted ones need the app to straighten
   the photo first (or fall back to the fingerprint, which read every phone shot).

## Error correction results

*Added 25 October 2026 (issue #1).* The watermark payload was rebuilt:

- **Code:** the ID plus a **CRC-24** goes through a **convolutional code** (constraint length 7,
  rate 1/3; for a 64-bit ID, 88 message bits become 282 coded bits). It is read back with a
  **soft-decision Viterbi decoder**, which uses how strongly each bit read, not just its sign.
- **Orthogonal patterns:** each coded bit, and the sync, is a scrambled **Walsh–Hadamard** row
  over the tile's 1,024 cells. The old independent random patterns leaked into each other a
  little; these are exactly orthogonal, and all 282 are read in one fast transform.
- **Energy split:** the sync keeps a fixed 12 % of the pattern's energy, and the bits share the
  rest.
- **Reading:** the 6 strongest alignments with sync strength at least 4 are decoded in turn,
  and the first that passes the CRC wins. With a 24-bit check, a chance pass is about 1 in 16
  million per decode. In Rakkan the fingerprint must also agree.
- **Format change:** photos marked by earlier versions don't read with this one.

### Results on the 8 real photos (64-bit, strength 4.5)

| Test | Before, first setting | **After, first setting** | Before, gentler | **After, gentler** |
|---|---|---|---|---|
| JPEG q45–90, resize 35–150 %, blur, noise, tone | 7–8/8 | **8/8 each** | 7–8/8 | **8/8 each** |
| Crop 60 % / 30 % | 7/8, 7/8 | **8/8, 8/8** | 7/8, 7/8 | **8/8, 8/8** |
| Social media / screenshot | 8/8, 8/8 | **8/8, 8/8** | 6/8, 8/8 | **8/8, 8/8** |
| Quarter crop shrunk + JPEG 60 | 6/8 | **8/8** | 4/8 | **5/8** |
| Re-shared twice | 2/8 | **6/8** | 3/8 | **5/8** |
| Phone: straight / slight slant / strong slant | 8, 2, 0 | **8, 7, 1** | 8, 1, 0 | **8, 4, 1** |
| False IDs on unmarked photos | 0/8 | **0/8** | 0/8 | **0/8** |

"First setting" is flat-area multiplier 0.35, "gentler" is 0.15. For comparison, the old 32-bit
watermark (first setting) managed re-shared twice 5/8 and the quarter crop 8/8. The 64-bit ID
now does better than the old 32-bit one.

- **The asphalt photo's bit errors are gone.** The code corrected up to 52 of the 282 coded
  bits in a single read.
- **Every remaining failure is a weak sync** (strength 4.6–5.5): the reader no longer finds the
  pattern reliably, rather than misreading it. The next gains are in the sync. Options:
  - give it a bigger share of the energy;
  - search more alignments;
  - use the decoded code itself to confirm an alignment.

  Logged as issue #11.
- **The gentler setting is now the default** (issue #2). With error correction it beats the
  old default in every test except the shrunk quarter crop (6/8 → 5/8), and it keeps clean
  skies free of visible grain.

## Reader tuning (#11, #3)

*Added 25 October 2026.* Changes to how the reader finds the pattern, each measured on a
hard-case set: the 8 real photos marked, then put through the copies that failed before
(scripts `make_hard_set.py` and `hard_eval.py`), plus 40 unmarked copies that must read nothing.

| Change tried | Effect | Kept? |
|---|---|---|
| **Search copies up to 4.5× (was 2.2×; now 6×, see below) and estimate the period over the largest square that fits (up to 2,048 px)** | 3× enlargements 0/8 → 8/8; slight-slant phone shots better; about 3× faster | **Yes, now the default** |
| Finer scale refinement (two passes around the best candidates) | Sync strength +0.3 on average, no extra reads | No (option `WM_REFINE`) |
| More sync peaks and alignments decoded | No extra reads | No (`WM_PEAKS`, `WM_DECODES`) |
| Sync share 20 % or 8 % of the energy (12 % now) | Both worse: 45 and 55 of 72 against 55 at 12 %. More sync starves the bits; less loses the alignment | Keep 12 % |
| Smaller reading windows and an angle pass for slanted phone shots | No gain on strong slants | No (`WM_WIN2`, `WM_ANGLE_REFINE`) |

### Full suite on the 8 photos

| Test | Before | New defaults | Pattern sized to the photo (`WM_RELATIVE=1`) |
|---|---|---|---|
| Everyday tests (JPEG, resize 35–150 %, crop 60 %, blur, noise, tone, social, screenshot) | 8/8 each | 8/8 each | 8/8 each |
| Crop 30 % | 8/8 | 8/8 | 6/8 |
| Quarter crop shrunk + JPEG 60 | 5/8 | 6/8 | 6/8 |
| Re-shared twice | 5/8 | 5/8 | **8/8** |
| Phone: straight / slight / strong slant | 8, 4, 1 | 8, 5, 1 | 8, 4, 1 |
| False IDs on unmarked photos | 0/8 | 0/8 | 0/8 |

- **Sizing the pattern to the photo now works** with the wider search: it reads every
  double-re-shared copy. The cost is tight crops (30 %: 8/8 → 6/8), because a crop of a big photo
  holds fewer repeats of a bigger pattern.
- **Decision (25 October 2026): re-sharing is the target, so the pattern is now sized to the
  photo by default.** Tight crops are still covered by the fingerprint. A middle ground (a
  pattern scaled partly with the photo) is issue #12.
- With the pattern already scaled up (1.6× on a 2,576 px photo), a 3× enlargement puts it at about
  4.8× its base size, past the 4.5× search. **The search now goes to 6×**: both test enlargements
  read, and the hard set still shows 0 false IDs on 40 unmarked copies.
- **Strong phone slants** stay at 1/8: they need real straightening (#7). The fingerprint reads
  them all.

## Phone shots: straightening (#7)

*Added 26 October 2026.*

- **The watermark alone can't measure the slant reliably.** Measuring the pattern's size in a
  3 × 3 grid of patches gave estimates scattered by ±30 %, against the 6 % change a strong slant
  causes. Each patch holds too few repeats once blur, perspective and JPEG have done their work.
  Smaller reading windows failed for the same reason. That approach was dropped.
- **The fingerprint can.** When `rakkan verify` can't read the watermark but the fingerprint finds
  the photo, the matched points give a perspective map (fitted to the agreeing pairs). The copy is
  warped into the registered photo's frame and the watermark read there, at its original size and
  angle. That gives an independent second confirmation, and catches a pasted watermark on a phone
  shot too.
- **The match score stays on the affine fit.** Scoring with the more flexible perspective fit let
  chance agreements line up: 10 false matches in 4,732 comparisons against 0. The perspective map
  is used only to straighten a copy that has already matched.

| Simulated phone shot (8 photos each) | Watermark read directly | Read after straightening | Fingerprint only |
|---|---|---|---|
| Slight slant | 4 | 3 | 1 |
| Strong slant | 1 | 4 | 3 |
| Very strong slant (12 % keystone, 12° turn) | 0 | 6 | 2 |
| **Total (24)** | **5** | **13** | **6** |

Every phone shot is identified, and the watermark now confirms 18 of 24 (up from 5). The
fingerprint-only ones are mostly the dark, sky-heavy porta-loo photo, whose watermark is weak
everywhere. Still to do: real phone shots of a screen and of prints.

## False matches at scale (#6)

*Added 26 October 2026.* `rakkan fp-scan` compares each photo in a folder, and 4 altered copies of
it (social media, 60 % crop, 20° turn, steep phone shot), against every other photo's registered
fingerprint. Run on 308 photos: 294 from standard image benchmarks (Urban100: buildings, full of
repeated windows and tiles; BSD100; Set14; Sun-Hays80; used only for testing, not stored here),
the photographer's 8, and the 6 demo scenes. That is 472,780 comparisons with unrelated photos.

- **The fingerprint alone made 3 false matches** (13–18 points over 6–8 areas), all involving the
  repetitive building photos. 3 in 470,000 sounds small, but a registry compares a copy with every
  photo it holds: at 100,000 photos, about one search in two would turn up a false candidate.
- **Fix: a picture check.** The registry keeps a 160 px grey thumbnail of each framed photo. A
  fingerprint match counts only if the copy, lined up by the match, agrees with the thumbnail
  pixel for pixel (correlation of fine detail ≥ 0.5). Where too little is covered to judge, the
  fingerprint must clear a stricter bar (40 points over 10 areas).

| | Picture agreement |
|---|---|
| Real copies: original, social, crop, turned | 0.87–0.98 |
| Real copies: steep phone shots | 5th percentile 0.80, median 0.91 |
| Unrelated photos with 10+ agreeing points (634 pairs) | highest 0.60, nearly all under 0.25 |
| The 3 false fingerprint matches | 0.03, −0.08, not judged |

| Result with the picture check | |
|---|---|
| Wrongly called the same photo | **0** of 472,780 |
| Copies confirmed as their own photo | 100 % (original, social, crop, turned); 298/308 steep phone shots |
| 24 phone shots of the 8 real photos (`rakkan verify`) | all identified; watermark confirms 22 (5 directly, 17 after straightening) |

Still needed: the photographer's own library (thousands of photos) through `fp-scan`, and
near-duplicates (burst shots, the same scene minutes apart), which are the true test of where
"the same photo" ends.

## Resampling filters

*Added 25 October 2026.* Framed photos resized by someone else with different filters: 4 real
photos (house, film walls, porta-loo, sunset), the current watermark at default settings,
each copy saved as JPEG 85.

| Resized | Nearest | Box | Bilinear | Hamming | Bicubic | Lanczos |
|---|---|---|---|---|---|---|
| Enlarged 200 % | 4/4 | 4/4 | 4/4 | 4/4 | 4/4 | 4/4 |
| Shrunk to 50 % | 4/4 | 4/4 | 4/4 | 4/4 | 4/4 | 4/4 |
| Shrunk to 33 % | 4/4 | 3/4 | 3/4 | 4/4 | 4/4 | 4/4 |

- **The filter barely matters**: the reader measures the copy's scale from the pattern itself.
  The two misses are the sky-heavy photos at a third of the size, the same weak sync as double
  re-sharing (#11).
- **Enlargements beyond about 2.2×** (an AI upscaler, say) fall outside the reader's scale search
  and rely on the fingerprint until the search is widened (#3).

## Image quality (#19)

*26–27 October 2026.* The photographer found many framed photos looking pixelated, above all
grainy walls, ribbed surfaces, buildings and photos that already had noise in them. The cause was
the texture mask: it measured the photo's spread pixel by pixel, so grain, sensor noise and fine
ribbing all read as busy texture and got the pattern at full strength (up to 1.6 × 4.5 levels,
peaks near 25 levels where the tile's own values peak). On a ribbed wall that turned the ribs into
a speckled grid; on large photos, where the cells grow with the photo (#3), into visible squares.

**What changed:**
- **The mask looks at the pattern's own scale.** Spread is measured on a copy blurred to the
  cell size, so grain, noise and ribs finer than a cell no longer count as cover. It is also
  measured on the pixels in small windows and the smaller value wins, so a smooth patch between
  two edges (the slots of a grate, a pane between frames) doesn't borrow the edges' busyness.
- **Grain still allows a faint pattern** (at most 0.4 × the strength, about 2 levels), which the
  grain itself hides. Without it, dark, noisy photos (night scenes, deep shadows) carried too
  little to read.
- **The reader weights quiet areas.** Each pixel of the high-passed copy is weighted by
  1 / (local variance + 1.5²): in busy texture the photo's own detail swamps the pattern, in
  quiet areas a small pattern reads cleanly. On its own this lifted the old marks from 98 to 105
  of 108 test copies, and it reads photos framed with earlier versions better too.
- **The reader also tries the framed scale** (long edge ÷ 1600) for copies still at the framed
  size, which rescued weakly marked large photos whose repetition period didn't show clearly.
- **Strength 5** (was 4.5) with the new mask.
- **Re-framing a framed copy is refused**, even by its owner: a second watermark on top would
  lower the quality. Owners re-frame from their original.

**Results** (14 photos: the 8 earlier ones plus the photographer's 6 new examples, all 18
attacks; visibility on the marked PNG against the original):

| | Copies read (of 252) | PSNR | Change (RMS levels) | Worst 2 % of areas (SSIM) |
|---|---|---|---|---|
| Before (v0.3) | 237 | 38.7 dB | 3.73 | 0.961 |
| **After (v0.4)** | **236** | **42.7 dB** | **2.29** | **0.988** |

On the worst examples the change fell by half or more: the ribbed wall (original_2) 6.6 → 3.1
levels, the noisy wall (original_4) 3.1 → 1.4, the grainy concrete (heart) 6.9 → 2.5, the night
photo (original_3) 4.7 → 2.2. Re-shared-twice copies now read 14/14 (12/14 before); tight crops
(30 %) stay the weak spot at 8/14, where the fingerprint still identifies the photo. Phone shots
of a screen (14 photos × 3 angles, through `rakkan verify`): all 42 traced before and after;
the watermark took part in 41 now (15 read directly, 26 after straightening) against 39 before.
The largest changes left are in genuinely coarse texture (bark, foliage, a drain grate), where
the mark is hard to see; the grate's smooth slots still show a faint mottle at 3× zoom.

**Batch review and stripes (v0.4.2, 28 October 2026).** The photographer's batch of 349 JPEGs
was framed with the v0.4 settings and every photo compared with its original. Median change
1.46 levels RMS (PSNR 44.8 dB); no photo's worst 2 % of areas fell below SSIM 0.97. Looking at
the most changed areas, the one surface where the pattern still showed was **regular stripes**:
corrugated and ribbed walls, where any break in their regularity is visible. Such stripes have
very high orientation coherence (0.93–0.99 from the gradient structure tensor over 9 × 9
pixels), against 0.2–0.45 for grass, bark, foliage, gravel, concrete and grain and about 0.6 for
brick. So above 0.75 the strength now falls, smoothly, by up to 80 % at 0.9 and over
(`WM_STRIPES`). Unlike the line and edge damping tried earlier, this leaves ordinary texture
alone. Results: 35 of the 349 photos changed less by more than 0.3 levels (the corrugated wall
3.8 → 1.4, the ribbed walls 3.1 → 1.3); median 1.46 → 1.31. The cost is on photos that are
almost all stripes: over the 14-photo attack set 230 of 252 copies read against 236, mostly
the ribbed-wall photo, which still reads uncropped, in social-media and screenshot copies,
and is always found by its fingerprint.

**Tried and dropped:** soft-edged (raised-cosine) cells, which cost more reading than they saved
in visibility; damping the pattern along lines and edges (structure-tensor coherence), nearly
invisible but read only 45 of 108; bilinear up-scaling of large cells, which hurt crops; a lower
texture cap (1.2), a small gain in visibility for a clear loss in reading. Tools: the `WM_BAND`,
`WM_BANDMIN`, `WM_NOISECAP`, `WM_RWEIGHT` and `WM_TEXCAP` knobs, `wmproto` with `WM_ATTACKS`, and
a visibility script (PSNR, SSIM and the worst 2 % of 32-pixel areas). Only crops of the
photographer's photos are shown anywhere; the photos themselves are never published.

## Hard to strip: the secret mark (#29)

*Added 1 November 2026, built for v0.6.* Rakkan is meant to be open, and the public watermark's
reading key ships in every copy of the app, so anyone can read a photo's ID, rebuild its exact
pattern and embed it again with the opposite sign. Tested on 5 batch-1 photos: the public mark
was gone from 4 and the picture unharmed. Averaging many framed photos would reveal the shared
sync pattern the same way. Keeping the code private only delays this: the app carries the key.

**The secret mark.** At framing, Rakkan draws a random 64-bit seed and embeds a second pattern
from it: ±1 cells (4 px at 1600 px, scaled with the photo like the public cells) that never
repeat across the picture and differ for every photo. The seed is kept only in the registry
entry (never in the file or the signed record). It shares the public mark's texture mask at
0.37 of its strength, and the public mark drops to 0.93, so the total change is the same:
sqrt(0.93² + 0.37²) ≈ 1. (A first split of 0.87 / 0.5 cost the public mark 8 of 196 reads on
the #19 set, mostly on its two hardest photos; 0.93 / 0.37 costs 3.)

**Reading it.** Without the seed there is nothing to compute, subtract or average. With it:
the fingerprint finds the candidate record, the copy is straightened into the registered frame
with the fingerprint's map, and the seed's pattern is correlated with the copy's high-passed,
noise-weighted residual: a z-score, about 0 ± 1 without the mark. The fingerprint's map is good
to a few pixels, not a fraction of a cell (one dark photo drifted 5 px across: 0.2° and a little
perspective), so the reader fine-tunes it on a grid of quarter-cells: the best shift overall,
then the best shift per block (6 × 6), fitted with an affine correction. 0.3 s per check.

**Results** (6 batch-1 photos at 3000 px, 10 copies each; a find is a score of 6 or more):

| copy | public mark | fingerprint | secret mark | lowest score |
|---|---|---|---|---|
| framed (JPEG 92) | 6/6 | 6/6 | 6/6 | 15.3 |
| social (1080 px, JPEG 75) | 6/6 | 6/6 | 6/6 | 16.1 |
| crop 50 % | 6/6 | 6/6 | 6/6 | 8.0 |
| turned 20° | 6/6 | 6/6 | 6/6 | 15.3 |
| phone, strong slant | 0/6 | 6/6 | 6/6 | 11.3 |
| mirrored | 0/6 | 6/6 | 6/6* | 15.3 |
| **public mark subtracted** | **1/6** | 6/6 | **6/6** | **16.2** |
| blur + JPEG 70 | 6/6 | 6/6 | 6/6 | 17.5 |
| median filter + 720 px + JPEG 70 | 4/6 | 6/6 | 6/6 | 7.2 |
| screenshot, re-saved 3 times | 6/6 | 6/6 | 6/6 | 16.5 |

Wrong seeds (600 scores on the same copies): never above 4.2. (*One mirrored copy scored 1.8
in the bench, whose simple matcher took a weak unmirrored fingerprint match (22 points, against
294 mirrored) and its wrong map. Rakkan's matcher now tries the mirror image whenever a match is
weak, and reads that copy at 17.5.)

**Image quality** (the 14-photo #19 set): unchanged. v0.4.2: PSNR 43.80 dB, SSIM 0.9947,
worst 2 % of areas 0.9883, rms 2.07; with both marks: 43.76, 0.9947, 0.9882, 2.08. Public-mark
reads over the 14 attacks: 177/196 for v0.4.2, 174/196 with both marks.

**Limits.**
- The registry holds the seeds, so whoever holds a seed could remove that photo's mark. A
  public ledger must keep seeds private and check marks as a service, never publish them.
- A generative redraw washes out both marks once it repaints enough; the fingerprints are then
  the defence, because a redraw keeps the composition. Tested below (v0.8).

### The layout fingerprint, the public mark's position, and AI redraws (#29, v0.8)

*Added 3 November 2026.*

**Layout fingerprint.** The feature-point fingerprint is built from fine detail, which is what
heavy blur, tiny copies and AI redraws destroy. The second fingerprint describes the picture's
broad layout instead: a 63-bit code, the signs of the 8 × 8 lowest DCT frequencies (DC dropped)
of a 32 × 32 reduction, against their median, as in perceptual hashing. Each registered photo
gets codes for the whole picture and for windows at 1, 0.85, 0.7, 0.55 and 0.4 of its size (in
its own shape and square), so a copy that is a crop of it can still meet one; a copy gets codes
for itself, for its centre at 0.85 and 0.7 (a screenshot with a border) and for its mirror image.
Everything is computed from the 160 px thumbnail the registry already keeps, so it covers every
photo framed so far with nothing new stored.

A code within 9 bits is only a candidate. It counts when the pictures agree: the correlation of
their detail at a twentieth of the picture (each minus its local 9 × 9 mean, on the thumbnail),
after fine-tuning the placement (size ±8 %, position ±3 thumbnail pixels), must be at least 0.6.
Where the registry holds the seed, the copy is also redrawn into the registered frame from that
placement and checked for the secret mark (with a wider shift search: the placement is rougher
than a fingerprint map). Verify uses it only when the watermark and the feature points both fail,
and says when a copy was found by likeness alone.

Measured on batch 1 (349 photos; copies made at 1080 px):

| copy | found (≤ 9 bits) | median bits | agreement ≥ 0.6 | lowest agreement |
|---|---|---|---|---|
| social (JPEG 75) | 349 | 0 | 349 | 0.99 |
| blur σ4 + 720 px | 349 | 0 | 349 | 0.91 |
| 120 px thumbnail | 349 | 2 | 349 | 0.91 |
| JPEG quality 5 | 349 | 2 | 349 | 0.81 |
| noise σ25 | 349 | 0 | 349 | 0.92 |
| mirrored | 349 | 0 | 349 | 0.99 |
| repainted from 240 px | 349 | 0 | 349 | 0.99 |
| redrawn from 50 px | 349 | 0 | 347 | 0.47 |
| crop 60 % | 183 | 8 | 156 | – |
| square crop | 41 | 14 | 25 | – |

Crops are the feature points' job; the layout code is for what they lose. Unrelated photos (the
social and blurred copy of each against every other photo, 242,472 pairs): 36 within 8 bits,
and of the candidates within 9 bits none agreed above 0.50 (a nearly black frame with one bright
band), except two files that turned out to be the same nearly black photo exported twice, which
the feature points had missed for lack of points.

**The public mark's position.** The public tile used to start at the same place in every photo,
so many framed photos could be lined up and averaged to estimate it. Each photo now starts its
tile at a random offset, in whole chips (1,024 positions). The reader finds the tile's position
anyway (it has to after a crop), so nothing is stored, and it reports it (`Detection::tile_at`).
That also means the offset only stops naive averaging: someone running the public reader can line
photos up again, which is why the secret mark, not the offset, is the defence against stripping.

On the 14-photo #19 set (18 attacks, 252 reads): offset 0, 225 reads (as v0.7); offsets anywhere
in the tile, 222 in two runs (a grid that starts part-way through a chip reads a little worse);
offsets in whole chips, 225 and 226. Image quality unchanged (PSNR 43.80 / 43.77 dB, SSIM 0.9947).

**AI redraws.** Six batch-1 photos framed at 1600 px, then redrawn two ways with real models (run
in NumPy in the test environment; test tooling only, never part of Rakkan):
- *Real-ESRGAN* (an AI upscaler that repaints texture): ×2 from an 800 px copy, ×4 from 400 px.
- *A Stable Diffusion latent round trip* (TAESD, a small model of SD's autoencoder): the picture
  encoded into SD's latent space (8× smaller, 4 channels, stored as 8 bits) and decoded again,
  which is how diffusion tools see and redraw a photo. At full size, from an 800 px copy, and from
  800 px with noise added to the latents (a rougher redraw: faces and texture visibly repainted).

| redraw | public mark | secret mark (≥ 6) | feature points | layout | found |
|---|---|---|---|---|---|
| ESRGAN ×2 from 800 px | 6/6 | 6/6 (13–33) | 6/6 | 6/6 | 6/6 |
| ESRGAN ×4 from 400 px | 3/6 | 5/6 (4.8–13) | 6/6 | 6/6 | 6/6 |
| SD latents, full size | 5/6 | 4/6 (4.8–28) | 6/6 | 6/6 | 6/6 |
| SD latents from 800 px | 0/6 | 1/6 (2.0–7.4) | 6/6 | 6/6 | 6/6 |
| SD latents from 800 px + noise | 0/6 | 0/6 | 4/6 | 6/6 (0.67–0.88) | 6/6 |

Wrong seeds on the same copies: never above 3.9. So the marks survive upscalers and a light pass
through SD's latent space, and are gone after a rougher one, as expected; every redraw was still
found, the last two by the feature points (four) and the layout fingerprint alone (two). A full
diffusion redraw at high strength changes the composition too and is beyond any of these; what
it keeps of a photo, a person can judge by eye against the registered thumbnail, which is why the
report says when a find rests on likeness alone.

## Content Credentials (C2PA) (#36)

*Added 3 November 2026.* C2PA is the open standard behind Content Credentials: a signed
manifest inside the file that cameras, editors, platforms and the Content Credentials inspect
tools read. It's also where the industry puts "do not train": the Creator Assertions Working
Group's `cawg.training-mining` assertion (formerly `c2pa.training-mining`). Every framed photo
now carries one, beside the watermark, the record and the IPTC field:

- **`cawg.training-mining`** from the photo's AI terms, for generative training, training,
  inference and data mining alike: "no" → `notAllowed`; "ask" → `constrained`, with "Ask the
  photographer first: <contact>"; "yes" → `allowed`.
- **`c2pa.actions.v2`**: `c2pa.created` with the photo's IPTC digital source type
  (`digitalCapture` for a camera photo, from the evidence gate, #20), and
  `c2pa.watermarked.unbound` for the Rakkan marks. ("Bound" would mean a soft binding with an
  algorithm on the C2PA list; the link here is the next assertion instead.)
- **`cawg.metadata`**: the photographer (`dc:creator`), the title and a rights line.
- **`rakkan.record`**: the Rakkan record ID (the watermark's ID), the photographer's public key,
  and SHA-256 hashes of the signed record and the fingerprint. When a platform strips the
  manifest, the watermark still leads to the same record; when the manifest survives, it names
  the record without a watermark read. (The label is provisional until the project has a domain
  for a reverse-DNS one.)
- **The source's own credentials carry on**: when the file being framed has valid Content
  Credentials (a camera that signs its photos, an editor's export), they become the parent
  ingredient (`c2pa.opened`), so the chain of provenance continues through Rakkan.

**Signing.** With the photographer's own Ed25519 key, so the manifest and the Rakkan record are
signed by the same key. C2PA needs an X.509 certificate from a certificate authority (the SDK
refuses self-signed ones), so Rakkan issues one locally: an authority per photographer whose key
is derived from theirs (so it comes back with the key, from backups or the recovery words), and a
certificate for their key (Ed25519, digital signature, the e-mail-protection purpose C2PA
accepts), valid 2020–2099. The certificates are about 60 lines of DER. Validators report such a
manifest as **valid** (signature and hashes check out) but not **trusted**: the signer isn't on
the C2PA trust list. Getting there means a project authority that issues photographers'
certificates through the public registry (#8) and joins the C2PA conformance programme.

**Reading.** Verify reports any Content Credentials (by Rakkan or anyone else): valid, trusted or
altered, who signed them, the AI terms and the source type, and warns when they don't check out
or name a different record from the watermark's. The evidence gate already refused files whose
metadata, Content Credentials included, declare generative AI.

**Cost:** about 12 KB per file and 0.05 s per photo (3 batch-1 photos, 0.7–5.8 MB). The pixels
are untouched: the manifest is added after encoding and its hash covers every other byte, so it
must be the last change to the file.

**Limits.** Most social platforms strip C2PA along with all other metadata (a few keep it or
show a "CR" badge); the watermark and the fingerprints remain the backbone. And "not allowed" in
C2PA is a declaration, not a lock: it strengthens a claim (the terms were stated in the
industry's own standard, signed, inside the file), but nothing forces a crawler to honour it.
SDK: `c2pa` (contentauth/c2pa-rs, MIT OR Apache-2.0) with its pure-Rust crypto backend.

## Details that change after framing (#30) and open fields (#28)

*Added 1 November 2026, built for v0.6.* The pixels carry only an ID and the fingerprint is of
the picture, so details change without re-framing (`src/profile.rs`):
- **Profile:** name, contact, website, social links, default licence, copyright line and open
  "label: value" fields, signed by the photographer's key. Every save is a new version; Verify
  shows the latest under **NOW**, for old photos too.
- **Amendments:** signed changes to one record (AI-training terms, title, details). The
  original record stays as the dated proof; the newest amendment wins.
- **Succession:** the old key signs everything over to a new key. Changes the old key signs
  after that are ignored, so a copied key that has been handed over can't change anything.
  A key lost outright can't sign over yet: the recovery option (a recovery key made at setup,
  or proof by raw files) is still to decide.
- **Per-photo details:** caption, place (words, never GPS), licence and open fields, in the
  signed record, and written to the standard XMP fields (dc:description, dc:rights,
  xmpRights:UsageTerms and WebStatement, Iptc4xmpCore:Location) that photo tools already show.
- Caps: 40 fields, 60-character labels, 500-character values. Rakkan warns about text that
  looks like a phone number, an email address or a street address, because all of it is public.

## Recovery words, backups and trusted timestamps (#9)

*Added 2 November 2026, built for v0.7.* Raw proof (#31) can't be the main way back from a lost
key: many photographers delete raws to save space, and a drive failure takes the raws with the
key. So the main path is **24 recovery words** kept in a password manager (`src/recovery.rs`).

**From the words** (256 random bits; HKDF-SHA256 with separate labels):
- the **recovery key** (Ed25519). Its public half is registered in the profile and can never be
  replaced there: the first profile version that names one decides, so a stolen daily key can't
  swap in its own;
- the **backup key**: backups are ChaCha20-Poly1305-encrypted and deflate-compressed, written
  after each batch and change, newest five kept. Since 0.10.2 (#40) a backup is a small
  **manifest** (the key file, the registry's small files, and for each big file its path,
  SHA-256 and the pack holding it) plus **packs** of the big files (the photos' entries), up to
  48 MB each before compression and never rewritten. A backup packs only entries that are new
  or changed since the newest manifest the key can open; pruning keeps the packs any kept
  manifest names, and every pack locked with a key whose manifest it can't read (each file
  starts with a 4-byte key ID). A restore checks every path and that every pack is present
  before it writes anything, checks each entry's hash, and writes the key last. The first
  format (one file holding everything) still restores. Measured with entries of real size
  (310 KB): at 3,000 photos a backup after 20 new photos takes 1.1 s and adds 2 MB (was 63 s
  and 294 MB every time, five kept), with 148 MB of memory (was 2.7 GB); at 350 photos, 0.3 s
  (was 4.5 s). Not done: repacking, so entries that were replaced stay in old packs until those
  packs age out;
- the **secret-mark key**: a photo's seed is HKDF(mark key, record ID), so after a total loss
  the words alone make every secret mark checkable again. (v0.6 frames keep stored random seeds.)

The words and the recovery secret are never stored. The computer keeps the recovery key's public
half, the backup key and the mark key (in the Keychain or Credential Manager when moved there).

**The recovery key outranks the daily key.** A takeover, signed by the recovery key, hands every
key that registered it to a new key and revokes them **from a date**. It applies to keys that
registered the recovery key before it was signed, and it overrides any hand-over the old key
signed (a thief's first move). Amendments the old key signs after that date are ignored; photos
it frames after it are flagged in Verify. New keys are saved and registered before a takeover
points to them.

**Restore:** the words + a backup bring back the same key and the registry; the words alone
make a new key that takes over, with an empty local registry.

### Trusted timestamps (#32, built 3 November 2026)

The weak point left is **backdating**: `framed_at` and `amended_at` are the signer's own claims.
A thief holding a key before it's revoked could frame a stolen photo and date it last year, or
date an amendment before the revocation. Only an outside clock fixes that:

- **What gets stamped:** after each batch, a Merkle root of the batch's signed records,
  amendments, profile versions and takeovers (hashes only; nothing identifying leaves the
  computer). The registry keeps each item's Merkle path.
- **Who stamps it:** the public ledger, when it exists: it stamps a daily root of everyone's
  items with OpenTimestamps on Bitcoin (decided 3 Nov 2026, in place of an Ethereum L2: free,
  no wallet), so one stamp a day covers every photographer. Until then nothing is stamped
  (owner's decision, 2 Nov 2026). See *The ledger, the index and the photographer's copy*.
- **How it's used:** Verify shows "existed by <stamp time>" next to a record. Disputes compare
  stamp times, not claimed times. A record or amendment by a revoked key counts only if its
  stamp is earlier than the revocation date. Takeovers are stamped too, so "revoked from" can't
  be moved later.
- **Privacy:** stamps prove a record existed; they never publish the record, the photo or the
  seed.

**Built.** `ots.rs` reads and writes the standard `.ots` format (the reference client's),
replays its operations (SHA-256, RIPEMD-160, SHA-1, append, prepend, reverse, hexlify), stamps
with the public calendars and upgrades pending stamps, asking only calendars on an allowlist
(a proof can name any address). The registry stamps its signed tree heads (*The ledger…*
above). A photographer's proof that a record existed by a date is a chain anyone can check:
the record hashes to a leaf → the inclusion proof leads to a tree head the log signed → the
head's root is the `.ots` proof's digest → the proof's operations end in a Bitcoin block's
Merkle root → that block's time. `ledger::check_dated` checks it; `rakkan receipt ID --bitcoin`
fetches the proof and a block header (from an Esplora explorer) and shows "existed by Bitcoin
block N (date)". Tests: the whole chain against a fake calendar (every tampered link refused),
and a live job on GitHub Actions (the build machine can't reach the calendars): the reference
client's example proof checks out against Bitcoin block 358,391 (28 May 2015), and the public
calendars stamp a test root.

Still to do: Verify showing the date beside the ledger line (it needs the network, so it's an
explicit check for now), and using stamp times in disputes and revocations automatically.

## What Rakkan can't do

- **It can't stop training on its own.** It makes ownership provable and permission
  machine-readable. Honest crawlers can check; dishonest ones can be called out with evidence.
  Tools that actively degrade training (e.g. Glaze and Nightshade) are a separate approach,
  and could sit alongside this.
- **It isn't tamper-proof.** The method is open source, so a determined attacker can study it.
  It's built to survive ordinary copying and re-sharing, not deliberate removal by an expert.
  The fingerprint layer is the backstop when the watermark is attacked.
- **It needs the registry to exist and be trusted.** The technology is the easier half.

## Next steps

Done (25 October 2026), see the README:
- ~~Fingerprint prototype~~: feature points with rotated BRIEF descriptions and geometric
  checking. 0 false matches in 1,134 comparisons on the test set.
- ~~Signed records and a local registry~~: the `rakkan` tool exports with a Frame and verifies
  copies by metadata, watermark or fingerprint, catching forged watermarks and altered records.
- First real photo: the watermark is invisible on it at 100 % zoom and passed every test.

Done since (25–26 October 2026): tested on 8 real photos; trust levels and the raw requirement
designed; **error correction (#1)**; **the gentler flat-area default (#2)**; **reader tuning and
the photo-sized pattern (#3, #11)**; **fingerprint-guided straightening of phone shots (#7,
partly)**; **refusing already-framed photos (#5)**; **the picture check against false matches
(#6)**; **a desktop app, v0.2 (#13)**: frame photos in batches, verify copies, make and verify
the standard test copies in one click, run the false-match scan, browse the library and look
after the key, on macOS, Windows and Linux; **verified frames from raw files (#4, v0.3)**;
**a much fainter watermark on grainy, noisy and patterned surfaces (#19, v0.4), and on regular
stripes (v0.4.2)**.

Still to do (each is logged as a GitHub issue):
1. Verified-frame follow-ups: camera serials from maker notes, camera-signed frames, and a
   dispute review process.
2. Test the fingerprint on thousands of real photos (#6): 308 done (see *False matches at
   scale*); the photographer's own library next, with the app's False-match scan.
3. Real phone shots of a screen (#7), now easy to verify in the app.
4. A middle-ground pattern size for tight crops (#12).
5. Batch work beyond framing (#14) and the ledger decision for the public registry (#15).
   Video next, then music: approaches drafted in [docs/rakkan-for-video.md](docs/rakkan-for-video.md)
   (#18) and [docs/rakkan-for-audio.md](docs/rakkan-for-audio.md) (#17).
   Mobile apps (iOS and Android, reading photos first): [docs/rakkan-mobile.md](docs/rakkan-mobile.md).
6. A sketch of the registry API and certificate page, with a fingerprint index for search at
   scale (#8).
7. Keys in the OS password store with a recovery phrase; trusted timestamps (#9).
8. Talk to the LightCraft and PhotoCraft maintainers about the C2PA question and where Rakkan
   would live in the export code (#10).
