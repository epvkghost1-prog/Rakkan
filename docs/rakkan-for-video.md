# Rakkan for video: approach (issue #18)

*Draft, 28 October 2026. Design only: nothing here is built, and the photo app is unchanged.*

The goal is the same as for photos. A film, clip or reel keeps its creator and its AI-training
terms after a platform re-encodes it, strips its metadata, crops it to vertical, or someone films
it off a screen. Video comes next after photos; music follows (see
[rakkan-for-audio.md](rakkan-for-audio.md)).

## The short version

- **The same three layers as photos.** A signed record in the file, an invisible watermark in the
  picture that carries the record's ID, and a fingerprint of the content to find the record when
  the watermark is gone.
- **The watermark is the photo watermark, spread over time.** A photo has one picture to hold the
  mark. A 10-second clip has 300. The reader adds the frames up, so each frame can carry a much
  fainter mark than a photo does. That is the big advantage video has, and it is how the
  "minimal impact" rule from #19 can hold.
- **The codecs already exist in pure Rust, in FilmCraft** (the ArtCraft video editor, MIT OR
  Apache-2.0): H.264 decode and encode, HEVC, AV1, VP9 and ProRes decode, AAC, MP4 and MKV
  containers. Rakkan would use them the way it uses LightCraft's raw decoder today.
- **The natural home is the export step of a video editor.** At export the editor knows the
  camera original clips behind every frame, so it can make a *verified* frame (#4) without
  asking the creator for anything.

## 1. The signed record

The same signed record as photos: who, when, terms, trust level, plus the video's ID. It is
written into the container as XMP: MP4/MOV take XMP in a `uuid` box, Matroska and WebM in a tag.
IPTC `plus:DataMining` carries the AI-training terms, as in photos. Platforms usually drop all of
this on upload, which is why the next two layers exist.

What the record adds for video:
- **duration, frame rate, size**;
- the **fingerprint hash** (section 3) instead of a single picture's;
- for verified frames, the **camera originals**: a SHA-256 of each source clip, camera make,
  model and serial, and capture time. Like a raw photo, the clips never leave the creator's
  computer.

## 2. The watermark

### What carries over from photos unchanged

- The 64-bit ID with CRC-24, the K=7 rate-1/3 convolutional code and Viterbi decoding (#1).
- The 128-pixel tile of 4-pixel cells, the sync pattern, and the reader's scale and turn search.
  These cover resizing (1080p → 720p), cropping (16:9 → 9:16) and slanted phone recordings.
- The #19 texture mask: the pattern only goes where there is texture at its own scale, never
  into grain or noise.
- Fingerprint-guided straightening of phone shots (#7), done frame by frame.

### What is new: time

**Adding frames up.** The reader folds every frame onto the tile and averages the folds. If the
picture changes from frame to frame, the photo's own detail averages out while the mark doesn't.
The signal then grows with the square root of the number of frames: 300 frames give about 17×,
which is 25 dB. In practice frames within a shot are similar, so the real gain depends on how
much moves. The next point deals with still shots.

**A pattern that breathes, slowly.** If the mark is identical on every frame, a still shot gives
the reader nothing new to average: frame 2 adds the same picture as frame 1. A fixed pattern can
also show as a faint "dirty window" when the camera pans, because it stays put while the scene
slides past. The design instead turns the pattern's sign on and off along a keyed time sequence.
It changes about every half second, with a soft crossfade, never frame to frame, since fast
changes would flicker. The reader multiplies each frame by the same sequence before adding them
up. A still background then cancels itself out, and only the mark remains. To test:
visibility on pans and still shots, and how encoders treat a slowly changing pattern. At low
bitrates an encoder may smooth away changes it thinks are noise.

**Motion masking.** The eye sees less detail in fast motion, so frames with large motion can
carry a little more. This is a second-order gain, to measure before using.

**Time sync.** A clip can start anywhere, so the time sequence must be found as well as the
tile position. The plan: a short repeating sequence (for example 16 steps of half a second), the
reader trying each phase, and the CRC deciding, as it does for alignments in photos today.

**Unpredictable timing for the secret mark** (suggestion, 3 November 2026). Marks on a fixed
rhythm (every Xth frame, or a short repeating sequence) can be found and stripped: drop or replace
just those frames, or average along the rhythm. So:
- **Public mark:** on every frame (with the slow breathing above), so there are no frames to strip.
  Its sequence has to be readable without a secret, so it stays short and repeating; each video
  gets its own random tile position, as photos do since #29.
- **Secret mark** (#29's second layer): driven by the video's seed. Its pattern changes from frame
  to frame along a sequence that never repeats and only the seed predicts. Dropping frames removes
  only their share of the signal; averaging finds nothing to estimate. If quality ever calls for
  marking only some frames, the seed chooses which, never a fixed rhythm.
- **Finding its place after cuts:** the reader locates the clip in the original first (with the
  video fingerprint), then runs the seed's sequence from that point, so a trimmed or re-cut clip
  doesn't throw it off. Tying the sequence to the content (shot cuts) rather than raw frame
  numbers also survives frame-rate changes.

**Strength.** Start well below photos: about a third of photo strength per frame. Measure the
shortest clip that still reads (target: 5 seconds re-shared at 720p) and raise only if needed.

### What a video meets out in the world (the test set)

- Re-encoding: H.264 at CRF 23, 28 and 35; HEVC; AV1; platform-like bitrates (about 2–4 Mbit/s
  at 1080p and 1 Mbit/s at 720p).
- Resizing (1080p → 720p → 480p), cropping to 9:16 (centre and off-centre), letterboxing and
  pillarboxing.
- Captions, stickers and a picture-in-picture overlay over part of the frame.
- Speed changes (0.5×, 1.25×, 2×), frame-rate conversion (24 → 30 → 60), a 5-second clip cut
  from a long video, frames dropped or duplicated.
- A screen recording, and a phone filming a screen: perspective, blur, moiré, noise, and a
  wobbling hand, per frame.
- Grading: brightness, contrast, LUTs.

H.264 re-encodes use FilmCraft's own encoder, in pure Rust. FilmCraft has no software HEVC or AV1
encoder yet, so those attacks need an external encoder, in the test tooling only, never in the
product.

### Visibility measures

Per-frame PSNR, SSIM and the worst 2 % of areas (as in #19), plus a flicker measure: how much the
difference between consecutive frames changes with the mark on. Then real viewing at 100 % on
pans, still shots, skies, grainy night footage and walls, the cases that went wrong for photos.

## 3. The fingerprint

A photo's fingerprint is about 1,500 feature points. Storing that for every frame would be far
too big (roughly 60 KB × 30 frames a second). Video instead uses two parts:

- **Keyframe fingerprints:** the photo fingerprint, smaller (about 200 points), on one frame
  every second and on the first frame of every shot. That's about 8 KB per second, or roughly
  30 MB per hour of video. It handles crops, overlays and phone recordings, and can find a clip
  from a single frame.
- **A time signature:** each frame's coarse brightness layout (a 4 × 4 grid of averages), plus
  where the shots change. That's a few bytes per frame. It is robust to re-encoding and resizing,
  and lines a clip up with the original to the frame.

**Matching:** the keyframe fingerprints find candidate videos (this needs the fingerprint index
from #8). The time signature then confirms the match and finds the clip's position. Like the
picture check in #6, the time signature also guards against false matches. Two different videos
can share a frame (logos, black frames, stock shots), but not a run of shots in the same order.
Black and near-uniform frames are left out of the fingerprint.

## 4. Trust levels and the evidence gate (#4, #20)

- **Verified original:** made from the camera originals, i.e. camera files with their own
  metadata (phone MOV/HEVC, camera H.264/HEVC, ProRes RAW, BRAW and similar). At export, the
  editor knows which clips are in the cut and hashes them. Keyframes of the export must match
  the clips' frames. This is the video counterpart of "the export came from this raw".
- **Camera-signed:** some cameras and phones sign video at capture with Content Credentials
  (C2PA). Reading those is the same C2PA work as for photos.
- **The #20 evidence gate for video:** refuse a file with no camera evidence. That means no
  camera make or model in the container, or AI markers: C2PA manifests from video generators, the
  IPTC "trained algorithmic media" source type, or generator names in the metadata. As with
  photos, metadata can be forged, so the gate stops the casual case and verified originals are
  the real defence.

## 5. Where it lives

1. **Inside a video editor's export (FilmCraft):** frames are watermarked as they are rendered,
   before the encoder, so there's no extra generation of compression. The source clips are known,
   so frames come out verified. This is the best path.
2. **A standalone "frame a video file" in the Rakkan app:** decode, watermark, re-encode with
   FilmCraft's H.264 encoder. Re-encoding costs a little quality, so use a high bitrate.
   Self-declared unless the creator adds the camera originals.
3. Verify (any copy) and the false-match scan work like the photo tabs, on video files.

## 6. Plan

1. **Prototype on frame sequences** (no codecs yet): embed and read on decoded frames from a
   public-domain or CC0 test set (for example NASA footage, or Blender open movies, which are
   CC-BY). Measure clip length versus reading, the breathing pattern versus a fixed one, and
   visibility.
2. **Add codecs** through FilmCraft's crates, then run the attack set in section 2.
3. **The fingerprint**: keyframes plus time signature, and a false-match scan over a few hundred
   clips (as #6 did for photos).
4. **Records and trust**: XMP in MP4/MKV, camera-original hashes, the evidence gate.
5. Only then any interface.

## Open questions for the owner

- **Shortest clip worth protecting:** 5 seconds (a reel snippet), or is 15 seconds enough?
- **Is cropping to vertical a must?** It costs strength, because a 9:16 crop of a 16:9 video
  keeps about a third of the picture.
- **Audio:** should a video's soundtrack also carry the audio watermark (rakkan-for-audio)? That
  gives a second, independent way to find a clip, which helps when the picture is heavily cropped
  or overlaid.
