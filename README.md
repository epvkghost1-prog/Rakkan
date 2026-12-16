# Rakkan

> **Rakkan** (落款) is the signature and seal an artist adds to a finished work: a calligrapher's
> name and a red seal stamped beside it, saying "this is mine, and I stand by it". Rakkan does the
> same for photos, in a way that survives being copied, cropped and stripped.

Every time a photo is shared online, the platform strips its metadata: the photographer's name,
the copyright, and any "do not use this to train AI". The photo travels on; who made it, and on
what terms, is lost.

**Rakkan keeps a photo's authorship and AI-training terms attached to it, even after the metadata
is gone, and gives photographers the evidence to prove a copy is theirs.** It's free and open
source, and runs on your own computer.

## What it does

- **Signs and marks your photos.** Choose your AI-training terms (not allowed, ask me first, or allowed)
  and Rakkan signs a record of who made the photo and on what terms, and weaves an invisible
  watermark into the pixels. The photo looks the same.
- **Finds your photo in any copy.** Drop in a download, a screenshot or a phone snap of a
  screen, and Rakkan tells you whose photo it is and on what terms, from the watermark or from the
  picture itself.
- **Survives deliberate removal.** A second, secret mark only your key can find, plus a
  fingerprint of the picture, still identify a copy when someone strips the watermark on
  purpose, or redraws the photo with AI.
- **Gives you evidence.** One click makes a PDF for a takedown request or a dispute: your photo
  beside the copy with the matching points drawn, your signed record, and how anyone can check it
  all.
- **Proves when.** Records can be logged in a public ledger stamped on Bitcoin, so nobody,
  including Rakkan, can backdate a claim.
- **Speaks the standards.** Your terms go into the industry's own formats (IPTC and Content
  Credentials), so tools and honest AI crawlers can read them.
- **Refuses AI images.** Only photos that show they came from a camera or a film scanner can be
  framed, so nobody can generate a picture and claim it.

## How well it holds up

- **Re-sharing:** social media sizes, screenshots, re-sharing twice, crops, rotation, blur and
  heavy compression: in tests on real photos, every altered copy was traced back by at least one
  layer.
- **No false alarms:** 0 wrong matches in 472,780 comparisons between unrelated photos.
- **AI redraws:** in tests, photos repainted by an AI upscaler and redrawn through Stable
  Diffusion's image encoder were all still found.
- **Invisible:** at 100 % zoom the watermark can't be seen, even in clean skies.

![Clean skies at 100 % zoom: the original, a stronger setting, and Rakkan's default](docs/images/visibility-skies.png)

*Clean skies at 100 % zoom: the original (left), a stronger setting showing faint grain (middle),
and Rakkan's default (right).*

The details, from the watermark's error-correcting code to the fingerprint matching, are in
[DESIGN.md](DESIGN.md).

## Status

Early: version 0.12, a working desktop app for macOS, Windows and Linux, and the `rakkan`
command-line tool. The public registry server works, but there isn't a public one online yet.

## Download

Get the latest version from the [Releases page](../../releases): one zip for each kind of
computer, each with a [Quick Start](dist/QUICKSTART.md) inside.

On a Mac, move **Rakkan.app** to Applications and run this once in Terminal (the app isn't signed
with an Apple developer certificate yet):

```sh
xattr -dr com.apple.quarantine /Applications/Rakkan.app
```

## Build it yourself

Requires [Rust](https://rustup.rs) (stable).

```sh
cd prototype
cargo build --release --features registry

./target/release/rakkan-app                                   # the desktop app
./target/release/rakkan keygen --name "Your Name" --contact "you@example.com"
./target/release/rakkan export photo.jpg framed.jpg --terms no
./target/release/rakkan verify some-copy.jpg
./target/release/rakkan evidence-pack some-copy.jpg --framed framed.jpg
```

`--terms` is `no`, `ask` or `yes`. Never commit your key file (`rakkan-key.json`) or your
registry (`rakkan-registry/`). Run `rakkan` on its own to list every command.

## Contributing

Help is welcome: see [CONTRIBUTING.md](CONTRIBUTING.md). Please report security problems
privately, through **Security → Report a vulnerability**.

## Licence

[MIT](LICENSE).
