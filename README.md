# OpenSkyDrive

A voice assistant that shares your Mac. You talk to it; it sees your screen, talks back, uses
the mouse and keyboard for you, and draws on the screen to point things out.

Written in Rust. macOS 14 or later. Early and experimental: it controls your real mouse and
keyboard, so try it on work you can afford to have clicked on.

## How it works

1. The app takes pictures of your main display and streams your microphone to a realtime
   voice model (OpenAI Realtime today; the model sits behind one small interface).
2. The model replies with speech and with lines of a small command language, such as
   `click 640,400`, `text hello`, `hotkey spotlight` or `rect 100,100,300,200 orange`.
3. Each line is executed the moment it arrives. Input commands become real mouse and
   keyboard events; drawing commands appear in a transparent, click-through overlay.
4. After each batch the model gets a report and a fresh picture, and continues.

Start speaking at any time to interrupt: speech stops, running commands stop, and every held
key and button is released.

## Setup

```bash
# Build and sign the app. Permissions belong to the app, not to your terminal.
scripts/bundle.sh

# Ask macOS for Accessibility and Screen Recording, then switch OpenSkyDrive on in
# System Settings > Privacy & Security for both.
scripts/osd doctor --request
scripts/osd doctor            # should print "granted" three times

# Store an OpenAI API key in the keychain. (OPENAI_API_KEY also works, but only when you run
# the binary directly: scripts/osd starts the app with a clean environment.)
security add-generic-password -s openskydrive.openai -a default -w
```

`scripts/bundle.sh` signs with the first code-signing identity in your keychain. Without one
it falls back to an ad hoc signature, and macOS then forgets the permissions on every rebuild.

## Use

```bash
scripts/osd start                               # talk to it
scripts/osd start --say "Open Safari"           # type the first request instead
scripts/osd start --no-audio --say "Circle the Apple menu" --exit-when-idle

# Without a model: run command-language lines from standard input.
printf 'move 400,300\nrect 380,280,420,320 green\n' | scripts/osd run
scripts/osd run --no-input < drawing.txt        # draw only, never touch input
scripts/osd inspect                             # frontmost app's interface as text
scripts/osd capture /tmp/screen.jpg             # one picture, as the model sees it
```

Use headphones if you can. Without them the microphone is muted while the assistant speaks,
so you cannot interrupt it by voice until it pauses.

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
| `sleep [MS]` | Wait |
| `inspect` | Return the frontmost app's interface as text |
| `rect`, `circle`, `line`, `polyline`, `arc`, `label` | Draw; options `[COLOR] [fill C] [width N] [id NAME]` |
| `clear [ID]` | Remove drawings |
| `stop` | Stop the batch |

## Safety

- Commands are refused while a password manager, Keychain Access or a system password prompt
  is frontmost.
- Windows of those apps are left out of the pictures sent to the model.
- Typed text is never written to the log, only its length.
- If you move the mouse while a batch is running, the rest of the batch is skipped.
- A failed command skips the rest of its batch and releases all held keys and buttons.
- Ctrl-C releases everything before exiting.
- The overlay is excluded from screen capture, so the model always sees your real screen.
- Pictures of your screen and your microphone audio are sent to the model provider while a
  session runs. Nothing is stored by the app.

This is not a sandbox. The model can click and type anywhere else on your Mac.

## Layout

| Crate | Purpose |
|---|---|
| `osd-command` | The command language: types and parser |
| `osd-input` | Executes input commands as macOS events |
| `osd-overlay` | The drawing overlay |
| `osd-capture` | Screen pictures through ScreenCaptureKit |
| `osd-inspect` | The frontmost app's accessibility tree as text |
| `osd-audio` | Microphone and speaker |
| `osd-engine` | The realtime model session |
| `openskydrive` | The command-line app |

## Development

```bash
cargo test --workspace
cargo clippy --workspace --all-targets
cargo fmt --all --check
```

## License

MIT or Apache-2.0, at your option.
