<p align="center">
  <img src="assets/brand/banner.png" alt="OpenSkyDrive: a voice assistant that shares your Mac" width="100%">
</p>

# OpenSkyDrive

A voice assistant that shares your Mac. You talk to it; it sees your screen, talks back, uses
the mouse and keyboard for you, and draws on the screen to point things out.

Written in Rust, for macOS 14 or later. It is early and experimental, and it controls your
real mouse and keyboard: read [SECURITY.md](SECURITY.md) before you run it.

## What you need

- A Mac running macOS 14 or later, with the Xcode command line tools (`xcode-select --install`).
- Rust, stable toolchain: <https://rustup.rs>.
- An OpenAI API key with access to the Realtime API. Sessions are billed to that key.

## Install

```bash
git clone <this repository> openskydrive
cd openskydrive

# 1. Build the app. macOS gives permissions to the app, not to your terminal.
scripts/bundle.sh release

# 2. Grant the permissions. This opens the system prompts; then switch OpenSkyDrive on under
#    System Settings > Privacy & Security > Accessibility and > Screen & System Audio Recording.
scripts/osd doctor --request
scripts/osd doctor              # should say "granted" (the microphone is asked on first use)

# 3. Store your OpenAI API key in the keychain. You are asked to type it; it is not shown.
security add-generic-password -s openskydrive.openai -a default -w

# 4. Talk to it.
scripts/osd start
```

`scripts/bundle.sh` signs the app with the first code-signing identity in your keychain.
Without one it uses an ad hoc signature, which works, but macOS then asks for the permissions
again after every rebuild. Set `OSD_SIGN_IDENTITY` to choose an identity.

## Use

```bash
scripts/osd start                               # talk to it
scripts/osd start --say "Open Safari"           # type the first request instead of saying it
scripts/osd start --no-audio --say "Circle the Apple menu" --exit-when-idle

scripts/osd logs                                # what was said and done in the last session
scripts/osd audio-check                         # how well echo cancellation works on this Mac
scripts/osd doctor                              # permission status
```

While a session runs:

- **Just talk.** Start speaking at any time to interrupt: the assistant stops talking and
  acting, and every held key and button is released.
- **Press Escape twice** to stop it without speaking.
- **Use the mouse or keyboard yourself** and the running batch of actions is abandoned.
- **The menu-bar item** (`◉ OSD`) has Stop and Quit. Ctrl-C in the terminal also quits.

Useful `start` options: `--voice NAME`, `--model NAME`, `--picture-width PIXELS`,
`--watch-seconds N` (how often to check for a changed screen; 0 turns it off),
`--no-echo-cancellation`, `--keychain-service NAME`. `scripts/osd start --help` lists them all.

`scripts/osd` starts the app the way Finder would, so it does not pass your shell's
environment on. To use `OPENAI_API_KEY` instead of the keychain, run the binary directly:
`target/OpenSkyDrive.app/Contents/MacOS/openskydrive start`. Permissions then belong to
your terminal.

### Without a model

The command language can be run by hand, which is how the input and drawing code is tested:

```bash
printf 'move 400,300\nrect 380,280,420,320 green\n' | scripts/osd run
scripts/osd run --no-input < drawing.txt        # draw only, never touch input
scripts/osd inspect                             # frontmost app's interface as text
scripts/osd capture /tmp/screen.jpg             # one picture, as the model sees it
```

## How it works

1. The app streams your microphone to a realtime voice model (OpenAI Realtime today; the
   model sits behind one small interface) and sends it pictures of your main display: after
   every batch of actions, when you start speaking, and when the screen changes by itself.
2. The model replies with speech and with lines of a small command language, such as
   `click 640,400`, `text hello`, `open Safari` or `rect 100,100,300,200 orange`.
3. Each line is carried out the moment it arrives. Input commands become real mouse and
   keyboard events; drawing commands appear in a transparent, click-through overlay that is
   left out of the pictures.
4. After each batch the model gets a report (what ran, what failed, which app is frontmost)
   and a fresh picture, and continues.

Sessions are renewed automatically before the service's 60-minute limit, with the recent
conversation carried over.

## Command language

Coordinates are pixels in the picture the model sees, origin at the top left.

| Command | Meaning |
|---|---|
| `move X,Y [SPEED]`, `move +DX,-DY` | Move the pointer; SPEED in screen points per second |
| `click [right\|middle] [double\|triple] [X,Y]` | Click |
| `drag X1,Y1 X2,Y2 ...` | Press, move through the points, release |
| `scroll DY[,DX]` | Scroll at the pointer; positive DY scrolls down |
| `text TEXT` | Type the rest of the line exactly |
| `press KEY` | Press a key or shortcut, e.g. `press cmd+shift+z` |
| `hold KEY\|BUTTON`, `release` | Hold a key or button; release everything |
| `hotkey NAME` | A system shortcut, e.g. `spotlight`, `mission_control` |
| `open APP NAME` | Bring an app to the front, starting it if needed |
| `sleep [MS]` | Wait |
| `zoom X,Y` | Get an enlarged picture of the area around a point |
| `inspect` | Get the frontmost app's interface as text |
| `rect`, `circle`, `line`, `polyline`, `arc`, `label` | Draw; options `[COLOR] [fill C] [width N] [id NAME]` |
| `clear [ID]` | Remove drawings |
| `stop` | Stop the batch |

## Safety, in short

- Commands are refused while a password manager, Keychain Access or a system password prompt
  is frontmost, and those apps' windows are left out of every picture.
- Speaking, Escape twice, moving the mouse or pressing a key stops the running batch.
- A failed command skips the rest of its batch and releases all held keys and buttons.
- Text the assistant types is recorded in logs only as a length. What you say is recorded as
  transcribed; `--no-log` turns the session log off.
- Your screen and microphone audio go to the model provider while a session runs.

This is not a sandbox: the model can click and type anywhere else on your Mac, and text on
your screen can influence it. [SECURITY.md](SECURITY.md) has the details and the known limits.

## Troubleshooting

| Symptom | Try |
|---|---|
| `doctor` says a permission is missing after you granted it | Quit and reopen the terminal; if you rebuilt with an ad hoc signature, grant it again |
| The assistant interrupts itself | `scripts/osd audio-check`; lower the volume, use headphones, or pass `--no-echo-cancellation` |
| "no OpenAI API key" | Repeat install step 3, or pass `--keychain-service` with the name you used |
| It clicks slightly off target | Ask it to zoom first, or try `--picture-width 1600` |
| Something went wrong and you want to see why | `scripts/osd logs` |

## Project layout

| Path | Purpose |
|---|---|
| `crates/osd-command` | The command language: types and parser |
| `crates/osd-input` | Carries out input commands as macOS events; watches for your own key presses |
| `crates/osd-overlay` | The drawing overlay |
| `crates/osd-capture` | Screen pictures through ScreenCaptureKit |
| `crates/osd-inspect` | The frontmost app's accessibility tree as text |
| `crates/osd-audio` | Microphone and speaker, with echo cancellation |
| `crates/osd-engine` | The realtime model session |
| `crates/openskydrive` | The app: `start`, `run`, `doctor`, `logs` and the rest |
| `packaging/`, `scripts/` | App bundle metadata, build and launch scripts |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). In short:

```bash
cargo test --workspace
cargo clippy --workspace --all-targets
cargo fmt --all --check
```

## Licence

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your
option. OpenSkyDrive is an independent project and is not affiliated with OpenAI.
