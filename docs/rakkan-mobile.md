# Rakkan on iOS and Android: design (photos)

*Draft, 29 October 2026. Design only: nothing here is built. The desktop app (v0.4.2) is
unchanged. Video and music on mobile are sketched at the end and follow their own designs
([video](rakkan-for-video.md), [music](rakkan-for-audio.md)).*

## 1. What the mobile apps are for

The desktop app is where photographers **frame** their work. The phone is where everyone else
meets that work: scrolling Instagram, getting a photo in a message, seeing a print on a wall. So
the mobile apps start as **readers**. Point them at any photo and they answer three questions:

1. **Is this a framed photo?** Found by the signed metadata, the invisible watermark, or the
   fingerprint.
2. **Whose is it, and on what terms?** The photographer, contact, date, title, AI-training
   terms.
3. **How sure can I be?** The trust level, in plain words ("verified from the camera's raw
   file", or "declared by the photographer"), whether the signature checks, and when the record
   was logged.

Framing on the phone (for example iPhone ProRAW, which counts as a verified original) comes in
a later phase (section 11). It needs the key on the phone, which is a separate design problem.

### What "embedded in the photo" means

This matters for what the app can show offline, so it is worth being precise:
- **The watermark carries an ID**, not the whole certificate: a 64-bit number that survives
  screenshots and re-sharing. The certificate (name, terms, trust level) is in the **signed
  record**, which lives in the file's metadata when it survived and always in the **registry**.
- **Offline**, with only a screenshot, the app can say *"Frame found, ID 8f3c 790e …"*.
  It needs the registry for the name and terms. With the planned watermark version 2, the
  **AI-training terms** are also coded in the watermark at no cost (the sync-variant idea in
  the music design), so *"AI training: not allowed"* can show even offline.
- **When the original file is shared** (not a screenshot), its metadata usually still holds the
  whole signed record. The app then shows the full certificate offline and checks the signature
  on the phone.

## 2. How people will use it

| # | Situation | How they get the photo to the app |
|---|---|---|
| A | Sees a photo on Instagram, X, Facebook or a website | screenshot, then **Check a photo** (or share the screenshot to Rakkan) |
| B | Gets a photo in a message or email, or has it in the camera roll | **Share → Rakkan**, or the in-app photo picker |
| C | Sees a photo on someone's screen, a print, a poster or a gallery wall | **Live scan**: point the camera at it |
| D | Sees a verify link in a caption or bio (#25) | tapping it opens the app (or the web page if the app isn't installed) |
| E | Is a photographer showing their work | **My certificates**: shows the record and a QR code that opens the verify link (needs sign-in to their registry account; later) |

Instagram doesn't hand images to other apps from its share button (it shares a link), so
**screenshots and verify links** are how most Instagram checks will happen. Both are designed
for: the watermark survives screenshots (11 of 11 test copies traced in v0.4), and verify links
need no image at all.

## 3. Screens

1. **Home**: one big **Check a photo** button (opens the photo picker), **Scan with camera**
   below it, and the recent checks.
2. **Checking…**: a progress line in plain steps (*Reading the photo → Looking for a Frame →
   Fetching the certificate*), cancellable. Target: under 2 seconds for a screenshot.
3. **Result**: a verdict banner, then the certificate card (section 6).
4. **Live scan**: the camera view with a frame guide, *"Fill the frame with the photo and hold
   steady"*. When it locks: a haptic tap and the result card slides up.
5. **History**: past checks, kept on the phone only, with a thumbnail and the verdict. Can be
   cleared.
6. **Settings**: online lookups on or off, history on or off, about, and how Rakkan works.

## 4. Architecture

```
┌──────────────── iOS app (SwiftUI) ─────────────┐   ┌────────── Android app (Jetpack Compose) ─────┐
│ screens · Share extension · PhotosPicker ·     │   │ screens · share target · Photo Picker ·      │
│ AVFoundation camera · Universal Links          │   │ CameraX · App Links                          │
│ image decode (ImageIO: JPEG, HEIC, PNG, …)     │   │ image decode (ImageDecoder: JPEG, HEIF, …)   │
└───────────────┬────────────────────────────────┘   └───────────────┬──────────────────────────────┘
                │  RGBA pixels + original bytes                        │
        ┌───────▼──────────────────────────────────────────────────────▼───────┐
        │                frames-core (Rust, shared, the same code as desktop)   │
        │  read_metadata(bytes) · read_watermark(pixels) · fingerprint(pixels)  │
        │  verify_record(record) · confirm_match(pixels, entry) · live session │
        └───────────────────────────────┬──────────────────────────────────────┘
                                        │ HTTPS (ID or compact fingerprint only)
                              ┌─────────▼──────────┐
                              │ Rakkan registry API │  #8 (records, fingerprint index)
                              │ + transparency log  │  #15 (inclusion proofs)
                              └────────────────────┘
```

- **One Rust core for every platform.** The watermark reader, fingerprint, record and signature
  checks are the same code as the desktop app (`frames` crate: `wm`, `fp`, `record`), compiled for
  iOS (`aarch64-apple-ios`, the simulator targets, packaged as an XCFramework) and Android
  (`aarch64-linux-android`, `armv7`, `x86_64`, packaged as an AAR with `cargo-ndk`). A result read
  on a phone is then exactly what the desktop and the registry would read. No second
  implementation can drift.
- **Thin native shells.** SwiftUI and Jetpack Compose for the screens, because share extensions,
  the photo pickers, the camera and deep links are native APIs either way. A cross-platform UI
  toolkit would still need native code for all of those. The shells are small: screens plus
  the platform hooks.
- **The bridge.** A small C-compatible interface over the core, with Swift and Kotlin bindings
  generated by UniFFI (or written by hand: the surface is about ten functions). FFI needs `unsafe`
  at the boundary, so it lives in one thin crate (`frames-ffi`) that only converts types and
  catches panics, and the core keeps `#![forbid(unsafe_code)]`. The same isolation rule ArtCraft
  uses.
- **The platforms decode images**, the core doesn't. ImageIO and ImageDecoder read JPEG, PNG and
  **HEIC** natively, which settles HEIC on mobile with no extra decoder. The core receives RGBA
  pixels plus, when there is one, the original file's bytes (for the metadata). Orientation is
  applied by the shell before handing over.

### The core interface (draft)

```rust
pub struct Pixels<'a> { width: u32, height: u32, rgba: &'a [u8] }

pub fn read_metadata(file: &[u8]) -> Option<SignedRecord>;           // XMP in JPEG/PNG/HEIC
pub fn read_watermark(px: Pixels, cancel: &AtomicBool) -> WatermarkRead; // id, terms (v2), strength
pub fn fingerprint_query(px: Pixels) -> CompactFingerprint;          // for the registry search
pub fn verify_record(r: &SignedRecord) -> SignatureCheck;            // Ed25519, on the phone
pub fn confirm(px: Pixels, entry: &RegistryEntry) -> Confirmation;   // fingerprint + picture check
pub fn straighten_and_read(px: Pixels, entry: &RegistryEntry) -> Option<u64>; // phone shots (#7)

pub struct LiveSession { … }                                         // section 5.3
impl LiveSession { pub fn push_frame(&mut self, px: Pixels) -> LiveState; }
```

Every function returns a result and never panics across the bridge. A hostile image (a
corrupt file, huge dimensions) gives an error the app can show.

## 5. Reading a photo on the phone

### 5.1 The order of checks

1. **Metadata** (instant, offline): if the file still carries a signed record, check its
   signature on the phone. Valid: the certificate is known, so carry on to confirm it belongs to
   *these* pixels (step 3). Shared originals land here; screenshots never do.
2. **Watermark** (about 1 s, offline): read the ID from the pixels.
3. **Registry lookup by ID** (online, a few hundred bytes): fetch the signed record, its
   fingerprint and the thumbnail. On the phone:
   - check the signature;
   - check the transparency-log inclusion proof (#15);
   - **confirm the fingerprint matches these pixels**. If it doesn't, the watermark was copied
     onto another picture, and the verdict is *Not genuine*, as on desktop.
4. **No watermark?** Fingerprint search (online): send a **compact fingerprint**, a few
   kilobytes of feature points and *never the photo*, to the registry's index (#8). Confirm the
   candidates on the phone with their fingerprints and thumbnails (the picture check from #6).
   Then try the watermark again after straightening (#7).
5. **Nothing found:** *"No Frame found."* Not proof of anything, and the app says so: the photo
   may simply not be framed.

### 5.2 Speed and memory

- **Work on a reduced copy:** the reader is built to find the pattern at any scale (it searches
  up to 6×), so the app reads a copy with a long edge of about 2,048 pixels. That's 12 MB of
  pixels however big the original. Full resolution is only used if the reduced read fails and
  memory allows.
- **Use the cores:** the reader tries several candidate scales and turns, which are
  independent and run in parallel (phones have 6–8 cores).
- **Targets:** a screenshot fully checked in under 2 s on a three-year-old phone. A live-scan
  lock within 3 s of holding steady.
- **The iOS share extension** runs with tight memory (on the order of 100 MB). It only reduces
  the image and reads metadata and the watermark, and hands anything heavier to the main app.

### 5.3 Live scan (camera)

Photographing a screen or a print is the phone shot the desktop already handles (#7: slants,
moiré, blur), with one big advantage: the camera gives many frames, not one.
- Rakkan come from the camera at about 1920 × 1080, a few per second, on a background thread.
- **Add frames up** before decoding, like the video design: a hand-held camera moves slightly,
  so sensor noise and moiré average out while the watermark builds up. Each frame is aligned to
  the first using the fingerprint's perspective map.
- **Guide the user** from what the reader sees: *"Move closer"* (cells too small), *"Hold
  steady"* (blur), *"Tilt less"* (strong slant), *"Avoid reflections"* (glare).
- When the watermark locks, fetch the certificate. If it doesn't lock after a few seconds,
  search by fingerprint from the sharpest frame.
- Pausing the camera stops all work, so live scan doesn't drain the battery.

### 5.4 Offline

Steps 1 and 2 and live scan work offline. The app shows what it can (*"Frame found: ID … —
connect to see whose it is"*) and queues the lookup until the phone is online, if the person
allows it. A small cache of recently seen certificates makes repeat checks instant.

## 6. The result card

**Verdict banner** (colour plus words, never colour alone):

| Verdict | When |
|---|---|
| **Verified original** | framed from the camera's raw file (trust level), signature valid, matches these pixels |
| **Framed by the photographer** | self-declared frame, signature valid, matches |
| **Framed: details not checked** | metadata or watermark found, but the registry couldn't be reached |
| **Not genuine** | it carries a Frame's watermark or metadata, but it isn't that photo |
| **No Frame found** | nothing found (not proof either way) |

**Certificate card:**
- photographer name and contact. Tap to email or open their website: *"Ask about licensing"*;
- title, date framed, and the date logged in the public log;
- **AI training: Not allowed / Ask first / Allowed**, large and unmissable;
- **how sure**: the trust level explained in one line (*"Framed from a Nikon D750 raw file. The
  photographer held the camera original."*);
- **how it was found**: watermark, fingerprint or metadata, and whether the pictures agree;
- **signature**: valid or not, and which key;
- actions: **Open verify link**, **Share certificate** (an image or link, never the photo), and
  **Report misuse** later.

**Wording rules, as on desktop:** never "100 % original" or "not AI". Always say what was checked
and how.

## 7. Privacy and security

- **On the phone by default:** the photo never leaves the device. Online lookups send only an
  ID or a compact fingerprint.
- **No account needed to check a photo.** No tracking or analytics by default. History stays on
  the phone and can be turned off.
- **Fewest permissions:**
  - the system photo pickers (iOS PhotosPicker, Android Photo Picker) give access only to the
    photo chosen, with no photo-library permission;
  - the camera is asked for only when live scan is first used;
  - no location.
- **Trust nothing it can't check:**
  - registry answers are signed records the app verifies itself;
  - inclusion in the transparency log is checked with a proof;
  - a watermark alone never "proves" a photo: the fingerprint must match the pixels.
- **Hostile input:** the core treats every image and every server response as untrusted
  (Rakkan's never-crash approach: errors, not crashes; size limits before decoding).
- **The photographer's contact details** show only what they chose to publish in their record.

## 8. Platform notes

**iOS** (iOS 16 or later; iPhone and iPad)
- PhotosPicker, a **Share extension** for images, and an Action extension in Photos (*"Check with
  Rakkan"*).
- AVFoundation for live scan. Universal Links for verify links (`frames.photo/v/…`).
- A widget or Control Center button for *"Check last screenshot"* is possible (the user picks
  it; the app doesn't watch screenshots).
- App Store review: the purpose is clear (verify ownership and terms). No photo uploads makes
  the privacy label simple.

**Android** (Android 9 / API 28 or later; phones and tablets)
- The Photo Picker (built into Android 13+, backported through Google Play services), a **share
  target** for `image/*`, and CameraX for live scan.
- App Links for verify links. A Quick Settings tile *"Check last screenshot"* (reads only the
  photo the user picks).
- Many chip and memory classes: test on low-end devices, where the reduced working copy matters
  most.

**Both:** arm64 first. The Rust core adds a few MB to each app. Accessibility: VoiceOver and
TalkBack labels for every verdict, Dynamic Type and font scaling, and verdicts never shown by
colour alone. Localisation from the start (all text in string tables).

## 9. What the registry must provide (#8)

- `GET /records/{id}` → the signed record, fingerprint, thumbnail and log inclusion proof.
- `POST /search` with a compact fingerprint → up to *n* candidate IDs with their fingerprints and
  thumbnails, for confirming on the phone.
- `GET /v/{short}` → the verify page (web), which also opens the app (#25).
- Rate limits, and no logging of who looked up what beyond what abuse protection needs.

**Compact fingerprint for search:** the current reference fingerprint is about 1,500 points
(~60 KB). A query needs far fewer, about 200 points and a few KB, plus a compact global
descriptor for the index's first pass. This needs designing and a false-match test, like #6.

## 10. Testing

- **Golden tests:** the core must give identical results on desktop, iOS and Android for the
  same pixels. Run the desktop test-copies corpus through each platform's build in CI (iOS
  simulator, Android emulator).
- **Real screenshots** from Instagram, X, Facebook, WhatsApp and Messenger, on both platforms:
  each platform compresses differently.
- **Live scan** on real phones, against laptop screens, phone screens, prints and gallery
  lighting, using the photographer's test photos.
- **Speed and memory budgets** on a low-end Android and a three-year-old iPhone. Run the share
  extension against its memory limit.
- **Privacy check:** a network capture confirms that only IDs and compact fingerprints leave
  the device.

## 11. Phases

1. **Core on mobile:** the FFI crate, XCFramework and AAR, and offline watermark reading from
   the photo picker on both platforms (a developer build). Proves speed and identical results.
2. **Registry lookup (needs #8):** certificate cards, signature and log checks, the share
   extension and share target. *First public beta.*
3. **Live scan:** frame averaging, guidance, straightening.
4. **Fingerprint search:** the compact fingerprint, search API, confirmation on the phone.
5. **Verify links (#25):** Universal Links and App Links, QR codes.
6. **Photographer features:**
   - *My certificates*;
   - framing on the phone (iPhone ProRAW and Android DNG count as verified originals; HEIC and
     JPEG as self-declared, following the evidence policy in #20);
   - the key kept in the Keychain or Android Keystore and unlocked with Face ID or a fingerprint.
     Apple's Secure Enclave doesn't support Ed25519 (and Android's hardware keystores don't on
     every device), so the key is encrypted at rest under a hardware-held key rather than kept
     inside the chip;
   - moving a key from the desktop with a QR code and a passphrase.
7. **Video and music** (below).

## 12. Video and music later

The same app grows two modes, each with the same result card:
- **Video:** live scan pointed at a TV, laptop or phone playing a video, or a video file shared
  from the camera roll. The frame-averaging reader from the [video design](rakkan-for-video.md)
  suits a camera well: a few seconds of footage give it hundreds of frames.
- **Music and recordings:** a **Listen** button, like a song-recognition app. The microphone hears
  a song playing nearby, and the app reads the inaudible watermark, or falls back to the audio
  fingerprint, from about 10–15 seconds of sound ([music design](rakkan-for-audio.md)). Shared
  audio files are checked the same way.

The core interface gains `read_video_watermark` and `read_audio_watermark` sessions. The shells
gain a microphone permission (Listen only). Nothing in the photo design needs to change for
them.

## Open questions for the owner

- **Readers first, framing on the phone later:** is that the right order, or do you want
  photographers to frame from their phones in the first release?
- **Live scan** is the most impressive feature to demonstrate and the most work. Phase 3 as
  planned, or earlier?
- **Free or paid?** A free reader makes verification spread, the "is this original?" habit you
  described; framing and registry use would carry the cost (#15). Free reader, paid framing?
- **The name in the stores:** "Rakkan" may be taken in the app stores. Worth checking early.
