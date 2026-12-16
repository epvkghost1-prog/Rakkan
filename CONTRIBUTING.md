# Contributing to Rakkan

Thanks for helping. Rakkan gives photographers a way to keep their authorship and AI-training
terms attached to their photos, and to prove a copy is theirs. Every contribution that makes
that more reliable, easier to use or available to more people is welcome.

## Getting started

- Read [README.md](README.md) for what Rakkan does and how to build it, and
  [DESIGN.md](DESIGN.md) for how it works and why.
- The code is in `prototype/`: a Rust workspace with the library, the desktop app
  (`rakkan-app`, egui), the command-line tool (`rakkan`) and the registry server
  (`rakkan-registry`).
- Build and test:

  ```sh
  cd prototype
  cargo test --release --features registry
  cargo clippy --release --all-targets --all-features -- -D warnings
  cargo fmt --check
  ```

- Good places to start are issues labelled `good first issue` or `help wanted`.

## How we work

- **One change per pull request**, with a test that would fail without it. Say what you ran.
- **Never crash on a photo.** Files from the internet are hostile: a malformed image or
  metadata must give an error the user can act on, not a panic.
- **Plain words for photographers.** Messages in the app say what happened and what to do, without
  jargon.
- **Pure Rust**, and only dependencies under permissive licences (MIT, Apache-2.0, BSD, ISC,
  Zlib). No GPL code, and don't copy code from other products.

## Photos and privacy

- **Never commit photos you don't own outright**, and never commit anyone's originals. Tests
  use generated pictures; anything else lives outside the repository.
- **Never commit keys, registries or personal details** (the `.gitignore` covers the usual
  file names). Test data uses example names such as `jo@example.com`.
- Report a security problem privately through the repository's **Security → Report a
  vulnerability**, not in a public issue.

## Licence

By contributing, you agree that your contribution is released under the project's licence
([LICENSE](LICENSE)).
