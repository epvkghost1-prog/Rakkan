# Rakkan for music and recordings: approach (issue #17)

*Draft, 28 October 2026. Design only: nothing here is built. Comes after video
([rakkan-for-video.md](rakkan-for-video.md)).*

The goal: a song, podcast or field recording keeps its creator and AI-training terms after a
platform strips its tags. That includes when it's compressed, trimmed to a short clip, sped up for
TikTok, mixed under a voice-over, or played through a speaker and recorded on a phone.

## The short version

- **The same three layers.** A signed record in the file's tags, an inaudible watermark carrying
  the record's ID, and a fingerprint of the sound itself.
- **The "sound bites" are inaudible, not audible.** An audible tag (like a producer's voice tag)
  spoils the music and is easy to cut out. The watermark is a quiet pattern spread through the
  whole track, kept under what the ear can notice, and repeated every few seconds so a short clip
  still carries it.
- **The watermark carries a short ID, not the full terms.** The ID points to the signed record,
  which says who made it and on what terms. The terms are also coded into the watermark in a way
  that costs nothing (see *Terms in the signal*), so a crawler can read "no AI training" without
  looking anything up.
- **Most of the photo machinery carries over**: the ID, CRC and error-correcting code, the
  repeating pattern with a sync signal, the period search that undoes resizing (here, speed
  changes), and the fingerprint with its false-match checks.

## 1. The signed record

The same signed record (who, when, terms, trust level, ID), written where each format keeps its
tags:

| Format | Where |
|---|---|
| MP3 | ID3v2: XMP in a `PRIV` frame, plus a readable `TXXX` frame |
| AAC / M4A | iTunes free-form `----` atoms, plus XMP |
| FLAC, Ogg (Vorbis, Opus) | Vorbis comments |
| WAV | the `bext` (Broadcast WAV) and XMP (`_PMX`) chunks |

IPTC `plus:DataMining` carries the terms, as for photos and video. FilmCraft (MIT OR Apache-2.0)
has pure-Rust AAC encode and decode, FLAC encode, Opus decode, and MP3/FLAC/ALAC/Vorbis decode
(the last through symphonia, MPL-2.0, for now).

## 2. The watermark

### How it hides

Sound is cut into short overlapping slices (about 46 ms) and turned into frequencies (a
short-time Fourier transform). The mark is a keyed ±1 pattern added to the loudness of each small
time-frequency cell, as photos add a ±1 pattern to cells of the picture. It hides under the music
by following a simple model of hearing:

- **Only between about 1 and 6 kHz.** Low enough that MP3, AAC and Opus keep it at ordinary
  bitrates, and that phone microphones pick it up. High enough that bass and kick drums don't
  swamp it. Codecs cut the top octave, so nothing goes there.
- **Under the masking threshold.** In each band and slice, the mark stays well below the music's
  own level: loud, busy passages carry more, quiet ones less, and silence nothing. This is the
  audio version of the #19 lesson: put it only where it truly hides.
- **Never in silence, fades or solo quiet notes**, where any added sound is audible.

*A data scientist reviewing the plan (3 November 2026) suggested exactly this split: spectrogram
profiles for the fingerprint, and the time-frequency picture as the place to mark. A per-recording
seed adds a secret second mark that never repeats, as for photos (#29).*

### What it carries

The same payload as photos: a 64-bit ID, CRC-24, and the K=7 rate-1/3 code, about 280 coded
bits. Each coded bit is spread over many time-frequency cells. A full copy fits in about 6 seconds
of music and repeats through the track. The reader adds the repeats up: a 15-second clip holds
two or three copies, a whole song thirty or more.

### Sync and speed changes

- **Sync:** a known pattern repeats every block, so the reader can find where a block starts in a
  clip that begins anywhere. This is the counterpart of finding the tile's position in a cropped
  photo.
- **Speed and pitch:** "sped-up" TikTok sounds play 1.1–1.35× faster, which also raises the pitch
  by the same factor. That stretches the pattern in time and shifts it in frequency. The fix
  copies photos:
  - lay the frequency bands out on a **log scale**, so a pitch change becomes a simple shift of
    the bands;
  - the pattern repeats, so its **repetition period** gives the speed, the way the tile's period
    gives a photo's scale.

  The reader searches speed and shift as it searches scale and turn today. Pitch shift alone
  (key change without tempo change) and tempo change alone (time stretching) are the same search
  along one axis.

### Terms in the signal

The sync pattern comes in three keyed variants, one each for **AI training not allowed / ask /
allowed**. The reader finds which variant is present while syncing, so the terms are readable
offline without costing payload bits. The same trick could later go into photos and video, as a
new watermark version.

### What a recording meets out in the world (the test set)

- MP3 at 320, 192, 128 and 64 kbit/s; AAC at 256, 128 and 96; Opus at 64 and 32 (voice-call
  quality).
- Resampling (48 → 44.1 → 22.05 kHz), mono downmix, loudness normalisation, a limiter.
- A 10- or 15-second clip from anywhere in the track; fade-in and fade-out.
- Speed 0.8–1.35× (with pitch), pitch shift alone ±2 semitones, time stretch alone.
- Mixed under a voice-over or another song at −6 to −12 dB.
- Played through a speaker and recorded on a phone: room echo, phone-mic frequency response,
  background noise.
- Equaliser: bass boost, a telephone band-pass.

AAC attacks can use FilmCraft's encoder. FilmCraft doesn't encode MP3 or Opus, so those attacks
need external encoders, in the test tooling only.

### Audibility measures

Signal-to-mark ratio per band; an objective perceptual-quality score where a permissively
licensed implementation exists (to check); and above all **listening tests** (blind ABX:
original against marked, on headphones) across genres. Quiet acoustic music, solo piano and
spoken word are the hard cases, the counterparts of the photos' clean skies.

## 3. The fingerprint

The well-known approach for audio, written from the published idea (not from any GPL or LGPL
code; Chromaprint, for example, is LGPL):

- **Peaks:** the loudest points in the time-frequency picture, each one louder than its
  neighbours.
- **Landmarks:** each peak paired with a few later peaks nearby. Each pair becomes a small hash
  (both frequencies and the time gap), stored with its time in the track.
- **Matching:** a clip's landmarks are looked up. If they belong to the same track, their time
  offsets line up (they all agree on where the clip starts), and the size of that agreement is
  the score. This is the counterpart of the photo fingerprint's geometric check.
- **Speed changes:** for sped-up audio, landmarks built from **three peaks** use ratios (time
  gaps divided by each other, frequencies on a log scale), so they don't change with speed or
  pitch.
- **Confirming a match:** after aligning, a coarse correlation of the two recordings' frequency
  profiles confirms or rejects the match. This is the counterpart of the picture check that took
  false matches to zero in #6. Then a false-match scan over a large library before release.

## 4. Trust levels and the evidence gate (#4, #20)

Music has no camera, and AI-generated music is the main risk this has to stop. Following the
photo policy (#20: a frame needs evidence of being made by a person):

- **Verified original:** framed with the **session or stems**: the DAW project, the multitrack
  stems or the unmastered mix, which only the creator has. Rakkan hashes them and checks that the
  release matches them (the release's fingerprint against a mix of the stems). For field
  recordings and podcasts, the **recorder's original files**: recorders write the device and
  start time into Broadcast WAV.
- **Self-declared:** only the finished file. Whether music should be framed at all without stems
  or a recorder original is the question to settle (see below). The photo rule would say no.
- **AI markers to refuse:** generator names in the tags, the IPTC "trained algorithmic media"
  source type, and C2PA manifests from music generators. As with photos, metadata can be forged:
  the stems requirement is the real defence. AI-music detection from the sound alone is no more
  reliable than AI-image detection, so Rakkan won't rely on it.

## 5. Where it lives

Inside an audio or video editor's export (FilmCraft has the audio path) with the stems at hand,
which gives verified frames. Or a standalone "frame an audio file" that re-encodes after marking.
Lossless formats (WAV, FLAC) are best: marking then encoding once to AAC or MP3 means only one
round of lossy compression.

## 6. Plan

1. **Prototype on WAV**: the embed and read loop, the masking model, and the shortest clip that
   reads, against a CC0 or CC-BY music set across genres.
2. **Codecs and the attack set** above, through FilmCraft's crates.
3. **Speed and pitch search**, then the speaker-to-phone test.
4. **The fingerprint**, with the false-match scan.
5. **Records, trust, and the evidence gate.**

## Open questions for the owner

- **No stems, no frame?** Applying the photo rule to music would refuse finished files with no
  stems or recorder original. That protects best against AI tracks, but locks out older releases.
- **Speech:** podcasts and voice are quieter and sparser than music, so they carry less mark.
  Same product, or a later step?
- **Shortest clip:** 10 seconds (a TikTok sound), or a whole track?
