# Contributing to OpenSkyDrive

Thanks for helping. This project controls a real mouse and keyboard, so correctness and
safety come before features.

## Getting set up

You need macOS 14 or later, the Xcode command line tools and a stable Rust toolchain
(`rustup toolchain install stable`).

```bash
cargo test --workspace                      # hermetic: no network, no input, no permissions
cargo clippy --workspace --all-targets
cargo fmt --all
scripts/bundle.sh                           # builds target/OpenSkyDrive.app
scripts/osd doctor --request                # grant the permissions to the app
```

Always try input, capture and audio changes through `scripts/osd`, not the bare binary:
macOS grants permissions to the signed app, and the bare binary inherits whatever your
terminal happens to have.

## Rules the code follows

- **Pure logic stays pure.** Parsing, timing, session state and report wording live in
  modules with no I/O and are covered by unit tests. macOS calls live only in files named
  `macos.rs`, `device.rs`, `voice_processing.rs`, `window.rs`, `doctor.rs` and
  `status_item.rs`.
- **Every `unsafe` block has a `// SAFETY:` comment** saying why it is sound.
- **No `unwrap` outside tests.** Return an error with context instead.
- **A failed command stops its batch and releases every held key and button.** Never add a
  path that can leave input held.
- **Nothing private in logs.** Typed text, API keys and picture contents are never logged.
- **Tests are hermetic.** They must not need the network, a permission or a live service.

## Pull requests

- One logical change per pull request, with tests.
- Titles follow [Conventional Commits](https://www.conventionalcommits.org/), for example
  `fix(input): release modifiers when a drag is cancelled`.
- Describe the problem, the approach and how you tested it. For anything touching input,
  capture or the model's instructions, say what you tried in a live session.
- Add a line under **Unreleased** in [`CHANGELOG.md`](CHANGELOG.md) for anything a user
  would notice, with the pull request number.
- **No AI co-authors.** You answer for what you submit, so commits must not name Claude or
  another AI tool as author or co-author (for example a `Co-authored-by: Claude …` line).
  A check rejects pull requests whose commits do; remove the lines with `git rebase -i`
  and push again.

## Provenance

OpenSkyDrive is an independent implementation. Do not contribute code, prompts or other
material copied from proprietary products, and do not add code that connects to another
product's private endpoints or uses its credentials.

## Licence

By contributing you agree that your work is licensed under both the MIT and the Apache-2.0
licences, as the rest of the project is.
