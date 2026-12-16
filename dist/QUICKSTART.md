# Rakkan: quick start

Rakkan keeps your name and AI-training terms attached to a photo, even after a platform strips
its metadata: an invisible watermark, a fingerprint of the photo's own content, and a record
signed with your key. This is a **prototype**. Version 0.2 adds a desktop app; the
command-line tool is still included.

## 1. Unzip and allow it to run

The app isn't signed with an Apple or Microsoft developer certificate yet, so your computer
will warn you the first time.

- **Mac:** move **Rakkan.app** to Applications (or anywhere). Then open Terminal and run once:
  `xattr -dr com.apple.quarantine /Applications/Rakkan.app`
  (this removes the "downloaded from the internet" flag from Rakkan only). For the
  command-line tools in the `cli` folder, `cd` into it and run `xattr -dr com.apple.quarantine .`
- **Windows:** double-click `rakkan-app.exe`. If SmartScreen appears, choose
  **More info → Run anyway**.
- **Linux:** run `./rakkan-app` (`chmod +x rakkan-app frames wmproto` if needed). It works on
  X11 and Wayland; the file pickers use your desktop's portal.

## 2. Using the app

The window has six tabs:

- **Key & data:** create your signing key the first time (your name and a contact). **Back it
  up** with the button there and keep it private: it is the only way to prove your framed
  photos are yours, and anyone with a copy could sign photos as you. If you already made a key
  with the command-line tool, use **Import a key…**. **Your details** (name, contact, website,
  social links, default licence, copyright line and any fields of your own) can be changed
  any time; see "Your details, changes and new keys" below.
- **Frame photos:** drop photos or a whole folder onto the window, pick the AI-training terms
  and (optionally) a title, caption, place, licence and fields of your own (e.g. "series:
  Walls"), and click **Frame**. Framed copies go to a "Framed photos" folder
  (change it with **Change…**); your originals are not touched. A photo someone else has
  already framed is refused, and says by whom. Only photos that show they came from a camera
  are framed (see "What Rakkan will frame" below).
- **Verify copies:** drop in any copy (a download from Instagram, a screenshot, a photo of your
  screen) to see whether the metadata, the watermark and the fingerprint survived, and the
  signed certificate. **Details** shows the full report; **Save report…** saves the reports
  of every file checked as one text file.
- **Make evidence pack…** (under a copy Verify traced to your photo): a PDF for a takedown
  request or a dispute. It shows your photo beside the copy with the matching points joined by
  lines, what matched, your signed record, the ledger receipt and Bitcoin date once synced, and a
  page on how anyone can check it all. The signed record and receipt travel inside the PDF. It
  never includes your original or your secret-mark key: the picture of your photo is the framed
  copy Rakkan made, or the registry's small grey thumbnail.
- **Test copies:** pick a framed photo (or click **Test copies** next to one) and Rakkan makes
  12 copies like the ones a photo meets out in the world (social media, screenshot, re-shared
  twice, a white square border, crops, turned, mirrored, phone shots at three slants) and verifies every one.
  **Open the copies' folder** to look at them or post them somewhere and verify what comes back;
  **Save report…** saves the results as a text file.
- **False-match scan:** choose a folder of photos and Rakkan checks that no two different
  photos are ever mistaken for each other (see "Test Rakkan on your own photo library" below).
  **Save report…** writes the results to a text file to send back (**Copy the report** puts
  them on the clipboard instead).
- **Library:** every photo you have framed, newest first. **Change…** on a photo changes its
  AI-training terms or caption.

Your key, the registry of framed photos and the test copies live in Rakkan's data folder
(Mac: `~/Library/Application Support/Rakkan`, Windows: `%APPDATA%\Rakkan`, Linux:
`~/.local/share/frames`); the **Key & data** tab shows it and can move it.

## Your details, changes and new keys

The mark in the pixels carries only an ID, and the fingerprint is of the picture, so neither
holds your details. That means you never re-frame to update anything:

- **Your details** (Key & data tab, or `rakkan profile`): every save is a new signed version.
  Verify shows the latest for all your photos, including ones framed before, under **NOW**.
- **One photo's terms or caption** (**Change…** in the Library, or `rakkan amend`): a signed
  change on top of the original record. The original stays as the dated proof; the newest
  change wins.
- **A new key** (**Move to a new key…**, or `rakkan new-key`), if your key may have been
  copied: the old key signs everything over to the new one, then it can't change anything
  any more. Back up the new key. (A key that's lost outright can't do this yet: keep your
  backup.)
- Everything in your details and fields is **public** and shown with every photo. Rakkan warns
  when something looks like a phone number, an email address or a street address.
- Framed copies already out there keep the details they were framed with in their metadata.
  That's harmless: the ID leads to the record, and the record to your latest details.

## Recovery words and backups

On the **Key & data** tab, **Make my recovery words** gives you 24 words to keep in your
password manager. Rakkan shows them once, checks three of them, and never stores them. With
them:

- **A new computer** (lost, broken, stolen): on its **Key & data** tab, type the words and
  choose your latest backup, then **Restore**. Your key, your registry and your details come
  back. No backup? **Start over with my words**: a new key takes over all your photos, and their
  secret marks still check, because they come from the words.
- **A stolen or copied key**: **Lost or stolen key?** → type the words and when it was taken →
  a new key takes over every photo, and anything the old key signs after that time is ignored,
  even if the thief tried to hand your photos to themselves first.
- **Automatic backups:** after every batch and every change, Rakkan writes an encrypted backup
  to a folder you choose (iCloud Drive when your Mac has it). Only your words open it, so a
  cloud folder is a good place. It keeps the newest five. Since 0.10.2 a backup only adds what's
  new: your photos' records go into `frames-pack-…` files that are written once, and each
  backup is a small `rakkan-backup-…` file that lists them. Keep the folder's files together;
  to restore, choose a `rakkan-backup-…` file and Rakkan finds the packs beside it. Backups made
  by earlier versions still restore.
- **Keep my key in the Keychain** (Mac) or **Credential Manager** (Windows) moves your key out
  of its file into the computer's password store, under a name you choose (default "Rakkan
  signing key", account "Your Name (key 0f0c4e3d)"). On a Mac, find it in **Keychain Access**
  (search Spotlight; the Passwords app doesn't list app passwords) → **login**. **Check it's
  there** confirms it; **Rename** changes the name. Backups and **Back up my key…** still save
  the whole key. (Keys moved with v0.7.0 are listed as "Rakkan", account = your public key,
  until renamed.)
- If you lose both the words and every backup, the last resort is proving ownership with your
  raw files (planned: issue #31). So keep the words safe.

## Hard to strip: the secret mark

Each photo framed with 0.6 also carries a **secret mark**: a second, fainter pattern that's
different for every photo and can only be computed with a secret kept in your registry (never
in the file). The public watermark can be removed by someone who knows how Rakkan works; the
secret one can't, because they don't have the secret. Verify finds the photo by its fingerprint
and then checks for its secret mark: "secret mark present (score 21)". 6 or more is a find,
and photos without the mark score about 0.

Keep your registry folder safe, and back it up with your key: it holds the secrets. The total change to the picture is the
same as before (the public mark is a little fainter to make room).

## The public registry (preview)

The public registry is where anyone will look up a framed photo, and where AI companies can ask
"may I train on this?". It keeps a **ledger**: every record you send gets a place in it and a
**receipt**, proof that the record existed, unchanged, by then. Anyone can check a receipt
without trusting the registry. It never receives your photos or the keys behind your secret
marks.

On the **Key & data** tab, put the registry's address under *Public registry (preview)* and
press **Sync now**. New photos and changes (new details, changed terms, a new key) go up the
next time you sync. Verify then shows "in the public ledger as item N of M" for your photos.

The registry also serves a **Check a photo** page (`/check`): anyone drops in a photo, or takes
one on their phone, and sees who it belongs to and its AI terms, with a link to its certificate.
Their photo stays on their device: only a small grey copy is sent to compare, and it isn't kept.

In a terminal:

```
./rakkan sync https://registry.example        # send your records, keep the receipts
./rakkan receipt 9513dcde5c0ff0a7             # check a photo's receipt, offline
./rakkan receipt 9513dcde5c0ff0a7 --bitcoin   # and its date, from the ledger's Bitcoin stamp
./rakkan terms https://registry.example 9513dcde5c0ff0a7
./rakkan search https://registry.example some-copy.jpg
```

Once a day the registry stamps its ledger on Bitcoin with OpenTimestamps (free, no wallet);
a few hours later `--bitcoin` can show that a record existed by that block's date, a date
nobody can backdate.

There's no public registry running yet. To try it on your own computer, start one with
`./rakkan-registry` (it listens on http://127.0.0.1:8480) and sync to that address.

## Content Credentials (C2PA)

Each framed photo also carries **Content Credentials**, the open standard (C2PA) that cameras,
Adobe apps and the Content Credentials inspect tools read. They state your AI terms in the
industry's standard "do not train" form, name you as the photographer, say it's a camera photo
with an invisible watermark added, and link to the Rakkan record, all signed with your key.
Verify shows them: "Content Credentials (C2PA): valid, signed by <you> (Rakkan), AI training not
allowed, camera photo". If the photo you frame already had Content Credentials (some cameras sign
their photos; Lightroom can add them), they're kept as its history.

Two things to know. Inspect tools show yours as **valid** but from a signer they don't know yet:
that changes once the public registry can issue recognised certificates. And most social
platforms strip them like any other metadata, which is why the watermark and fingerprints are
there too.

## Copies redrawn by AI

A copy can be changed so much that no mark survives: blurred into mush, shrunk to a thumbnail,
or repainted by an AI tool. Rakkan then looks for the photo two more ways. The fingerprint
matches the photo's own detail points, and since 0.8 a second **layout fingerprint** matches the
arrangement of its light and dark areas, which a redraw keeps. Verify shows **layout (redrawn or
heavily changed)** when that found it. Tested on AI upscalers and on Stable Diffusion's way of
re-encoding a picture, every redraw was still found.

When a copy is found by likeness alone (no mark survived), Verify says so: compare it with your
photo by eye before relying on it. Nothing to do on your side: it works for every photo you've
already framed.

## What Rakkan will frame

Rakkan protects photographs, so it only frames a picture that shows evidence of being one. That
stops someone generating an image with AI and framing it to claim it as theirs.

- **Framed:** a raw file from a camera; or a JPEG, HEIC, PNG or TIFF whose camera details are
  still in the file (make, model and capture time, as cameras, phones and most editors' exports
  keep them). A film or print scan whose file names the scanner is framed too.
- **Refused:** files with no camera details (stripped by an app, an export setting or a
  download); screenshots; files marked as AI-generated (the IPTC digital source type, or an AI
  image generator named in the file); and camera details that contradict themselves (taken
  after the file was last saved, or in the future).
- **Edited photos are fine.** Lightroom, Capture One, Photoshop and AI noise reduction or
  masking are all fine. A photo with generative fill or expand is framed and labelled
  "camera photo with AI-generated parts" when its file says so.
- **Burst shots:** every shot of a burst can be framed. Shots taken at different times (to a
  fraction of a second, when the camera records it) or with consecutive file numbers
  (`_DSC6299`, `_DSC6300`) are different photos. The same shot again (a re-edit or re-export)
  says "you framed this photo before". Another photographer's near-identical shot is refused,
  because capture times can be edited, unless both are framed from their own raw files.
- **Lightroom exports:** set **Metadata** to **All Metadata** (tick **Remove Location Info** to
  leave out GPS). "Copyright Only" strips the camera details and Rakkan will refuse the export.
  Or add the raw file, which is better still (a verified frame).
- A framed copy keeps the camera details (make, model, capture time and lens; never GPS), and
  its signed record says how the capture was established: "from the camera's raw file" or
  "from the camera details in the file".
- `./rakkan evidence FILE…` lists what Rakkan would frame and why it would refuse the rest.

Camera details can be forged, so this stops the casual case. The strong proof stays the raw
file: a verified frame outranks a self-declared one in a dispute.

Photos are also turned upright as the camera's orientation tag says (phones save portraits
sideways); before v0.5 such photos were framed sideways.

## 3. Verified frames from raw files

A frame made with the camera original (the raw file) is a **verified** frame, and it outranks
a frame someone made from a copy of your JPEG. Rakkan reads NEF, CR2, CR3, ARW, RAF, ORF, RW2,
PEF, DNG and other raw files.

- **Drop the edited photo and its raw file in together** (or keep the raw in the same folder):
  Rakkan pairs them by name (`_DSC6299.NEF` with `_DSC6299.jpg` or `_DSC6299-Edit.jpg`) and
  shows "verified with _DSC6299.NEF". It checks that the photo really was made from that raw
  (same picture, not enlarged), then records a unique hash (SHA-256) of the raw file,
  its camera, size and capture time in the signed record. The raw itself never leaves your
  computer. **Add its raw file…** pairs one by hand.
- **Drop a raw file on its own** and Rakkan frames it straight from the raw, with a plain,
  neutral development (your own edit will look better).
- Rakkan also checks the raw is a real camera raw and not a JPEG dressed up as one (colour-filter
  data, the fine levels of a sensor, and sensor noise).
- **Apple ProRAW** (and other processed raws, such as merged HDR DNGs) holds pixels the phone
  already developed from several shots, not the sensor's own data, so it can't be a verified
  original. Rakkan frames it as a **self-declared** frame labelled "camera photo (computational)"
  with the phone's model and capture time, and says so in the list.
- Some exports and syncs keep a raw file's name on what is really a JPEG (`IMG_0042.DNG`).
  Rakkan looks at what's inside, not the name: such a file is read as the JPEG it is and makes a
  self-declared frame, and the list says "named .DNG but it's really a JPEG".
- **Keep your raw files.** In a dispute, the raw whose hash matches the record is the proof.
  Drop a raw into **Verify copies** to see what it proves: "the camera original of your framed
  photo", or, if someone else framed a copy of your photo, that your raw outranks their frame.
- A verified frame takes longer than a plain one (the raw is developed and compared).

**HEIC** (iPhone photos): read on a Mac using macOS's own converter; elsewhere, save as JPEG
first. HEIC photos make self-declared frames, and so does an iPhone's ProRAW DNG (above).

## The command-line tool

Everything the app does is also available in a terminal (Terminal on a Mac, PowerShell on
Windows), from the `cli` folder on a Mac or next to the app elsewhere. On Windows type
`.\frames.exe` where these examples say `./rakkan`. To share the app's key and registry, add
the `--key` and `--registry` paths that the app's **Key & data** tab shows.

### Make your signing key (once)

```
./rakkan keygen --name "Your Name" --contact "you@example.com"
```

This writes `rakkan-key.json`. **Back it up and keep it private:** it is the only way to prove
your framed photos are yours, and anyone with a copy could sign photos as you.

### Frame a photo

```
./rakkan export photo.jpg framed.jpg --terms ask --title "Sunset"
./rakkan export photo.jpg framed.jpg --terms ask --original _DSC6299.NEF   # verified
./rakkan export _DSC6299.NEF framed.jpg --terms ask                        # straight from the raw
./rakkan raw-check _DSC6299.NEF                                            # the raw checks only
./rakkan evidence ~/Pictures/export/*.jpg                                   # would Rakkan frame these?
```

`--terms` is `no`, `ask` or `yes` (may AI be trained on it?). If the photo (or a copy of it) is
already framed by someone else, export refuses and says by whom; your own photos you can frame
again. Output can be `.jpg` or `.png`.
Each export is recorded in the `rakkan-registry` folder next to it: a local stand-in for the
public lookup service. Keep that folder; `verify` looks things up there.

### Check any copy

```
./rakkan verify framed.jpg some-copy-from-instagram.jpg
```

It reports whether the metadata survived, whether the watermark reads, whether the fingerprint
matches a registered photo, whether the secret mark is there, and shows the signed certificate
(photographer, AI terms, and whether the signature is valid) plus anything changed since.

```
./rakkan evidence-pack some-copy-from-instagram.jpg --framed framed.jpg
```

makes the evidence pack (a PDF) for that copy; `--bitcoin` adds the Bitcoin date once the photo
is synced and stamped.

### Your details and changes

```
./rakkan profile --website https://me.example --social "@me" --licence "All rights reserved" --field "agency=none"
./rakkan export photo.jpg framed.jpg --terms ask --caption "Peeling paint" --place "Harbourtown, NSW" --field series=Walls
./rakkan amend 36e6093cc4727e5b --terms no          # change one photo's terms (its record ID)
./rakkan new-key --new-key frames-key-2.json        # hand everything to a new key
./rakkan recovery                                   # make your 24 recovery words (once)
./rakkan backup --to "/path/to/iCloud Drive/Rakkan backups"
./rakkan restore --words "…24 words…" --backup rakkan-backup-2026-11-02-062434.fbk
./rakkan revoke --words "…24 words…" --from "2026-10-28 14:00"   # stop a stolen key
```

## Test Rakkan on your own photo library

The **False-match scan** tab (or `fp-scan` in a terminal) checks that the fingerprint never
mistakes one photo for another. It compares every photo in a folder (and four altered copies of
each) against all the others. Your photos stay on your computer; nothing is uploaded.

```
./rakkan fp-scan "/path/to/a/folder of photos" > scan-results.txt
```

- It reads the JPEG, PNG, TIFF and WebP files directly in that folder (not subfolders), and raw
  files too, though each raw is developed at full size, which is slow: a folder of JPEGs is
  quicker.
- The scan uses half your computer's cores (at most 4), so you can keep working while it runs.
- Time grows with the square of the number of photos: 300 photos took 25 minutes on a 2-core
  test machine (a recent Mac is several times faster), and 1,000 photos take about 11 times as
  long as 300. Start with a folder of a few hundred.
- The same picture saved twice (duplicates, re-edits, different sizes) and burst shots aren't
  wrong matches: the scan lists them separately as **"the same picture in two files"**, and
  leaves them out of the count.
- The line that matters is **"wrongly called the same photo"**: it should be **0**. The list of
  "closest unrelated pairs" shows which photos came nearest (repetitive subjects such as tiles,
  roofs and fences are the hardest). Send the results (**Save report…** in the app, or
  `scan-results.txt`) back for analysis.
- Google Drive for desktop shows your Drive as a folder (in Finder under Locations), so you can
  point the scan straight at a Drive folder (it downloads each photo as it reads it, so the
  first run over a big folder is slower).

## Other commands

- `./rakkan strip framed.jpg stripped.png`: re-save only the pixels, as a social platform does,
  to see that the Frame survives.
- `./wmproto read copy.jpg`: read just the watermark (`WM_ID_BITS=64` for Rakkan's 64-bit IDs).

## Good to know

- **Version 0.12** is the first release as **Rakkan** (earlier **Frames**). It's a clean start:
  make a new key; keys and backups from Frames don't carry over.
- **Version 0.11.1** frames film scans from a lab's Fujifilm Frontier scanner (SP500, SP-3000
  and others), which 0.11 refused for having no capture time.

- **Version 0.11 adds evidence packs** (a PDF proving a copy is yours, from Verify), the **Check
  a photo** page on the registry, and frames **Apple ProRAW** files (self-declared). Nothing to
  re-frame.

- **Version 0.10.2 makes backups incremental**: quick and small however big your library gets.
  The first backup after updating writes everything once; older backups still restore.

- **Version 0.10.1 is faster with a big library**: the Key & data tab, adding photos and
  checking copies. Nothing to re-frame.

- **Version 0.10 previews the public registry**: sync your records to get ledger receipts. No
  public registry is running yet; `rakkan-registry` runs one on your own computer.

- **Version 0.9 adds Content Credentials (C2PA)** to every photo framed from now on. Frame an
  original again to give an older framed photo them.

- **Version 0.8 adds the layout fingerprint** (copies redrawn or heavily changed are still
  found) and gives each photo's public watermark its own position. Nothing to re-frame.

- **Version 0.7 adds recovery words and automatic backups.** Make your words on the Key & data
  tab: until you do, there are no automatic backups. Photos framed afterwards get secret marks
  that your words alone can check.

- **Version 0.6 adds the secret mark.** Photos framed with 0.5 or earlier still verify (without
  a secret mark). Frame your original again to add one.

- **Version 0.4 changes the watermark** so it is much fainter on grainy walls, ribbed or
  patterned surfaces and noisy photos (issue #19). Photos framed with 0.3 or earlier still
  verify. To get the cleaner version, frame your **original** again (Rakkan allows that and notes
  that you framed it before); it won't frame a framed copy a second time, because a second
  watermark on top would lower the quality.

- The watermark is invisible at normal viewing. In very clean, smooth skies it may show as a
  faint grain at 100 % zoom.
- Checking a copy takes a few seconds.
- On the command line, run commands from the folder that holds `rakkan-key.json` and
  `rakkan-registry`, or point to them with `--key FILE` and `--registry DIR`.
