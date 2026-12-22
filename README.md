<p align="center">
  <img src="assets/brand/banner.png" alt="OpenSkyDrive: a voice assistant that shares your Mac" width="100%">
</p>

<p align="center">
  <b>Talk to your Mac. It sees your screen, answers out loud, moves the pointer, types, and draws on the screen to show you things.</b>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-14%2B-0B0D12?logo=apple&logoColor=white" alt="macOS 14 or later">
  <img src="https://img.shields.io/badge/Rust-stable-3B82FF?logo=rust&logoColor=white" alt="Rust stable">
  <img src="https://img.shields.io/badge/licence-MIT%20or%20Apache--2.0-BFDBFF" alt="MIT or Apache-2.0">
  <img src="https://img.shields.io/badge/status-experimental-FF6A1A" alt="Experimental">
</p>

<p align="center">
  <a href="#demo">Demo</a> ·
  <a href="#install">Install</a> ·
  <a href="#things-to-say">Things to say</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#command-language">Command language</a> ·
  <a href="#safety">Safety</a> ·
  <a href="#roadmap">Roadmap</a>
</p>

---

OpenSkyDrive is an open-source voice assistant for macOS, written in Rust. There is no chat
window and no wake word: you start it, you talk, and it works on the screen in front of you.

> [!WARNING]
> It is early and experimental, and it controls your **real** mouse and keyboard. Read
> [SECURITY.md](SECURITY.md) before you run it.

## Demo

Real sessions, recorded on a Mac. The request is the line at the top or bottom of each clip.

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="assets/demo/search.gif" alt="The assistant finds the search field on YouTube, types a query and opens the results" width="100%">
      <p><b>Finds things by description.</b> It looks for "the search field", clicks it, types and submits, in one step.</p>
    </td>
    <td width="50%" valign="top">
      <img src="assets/demo/draw.gif" alt="The assistant circles the Filters button and frames the search field on the page" width="100%">
      <p><b>Points things out.</b> Ask where something is and it draws on the screen.</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="assets/demo/game.gif" alt="The assistant plays 2048 with the arrow keys until a 256 tile appears" width="100%">
      <p><b>Works fast with the keyboard.</b> 2048 to a 256 tile in 20 seconds, shown at real speed.</p>
    </td>
    <td width="50%" valign="top">
      <img src="assets/demo/write.gif" alt="The assistant writes a release checklist in a TextEdit document" width="100%">
      <p><b>Writes where you are.</b> A checklist typed straight into the open document.</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="assets/demo/chess.gif" alt="The assistant plays a chess move by dragging a piece and explains it" width="100%">
      <p><b>Drags and explains.</b> It plays a chess move and says why. Shown at 1.5× speed.</p>
    </td>
    <td width="50%" valign="top">
      <img src="assets/demo/explain.gif" alt="The assistant draws a blackboard over a paused video to explain it" width="100%">
      <p><b>Teaches with a blackboard.</b> It explains a paused video with its own drawing. Shown at 2× speed.</p>
    </td>
  </tr>
</table>

<p align="center">
  The last two clips are from the <a href="assets/demo/openskydrive-demo.mp4">full voice demo</a>
  (2 min 25 s, one real session with the waits shortened; download to play). It was recorded before
  the cursor became the wing mark.
</p>

## What it does

| | |
|---|---|
| 🎙️ **Listens and talks** | A live voice conversation, with echo cancellation so you can cut in while it is speaking. |
| 👀 **Sees your screen** | It gets a fresh picture after everything it does, when you start speaking, and when the screen changes by itself. |
| 🖱️ **Uses the mouse and keyboard** | Clicks, drags, scrolls, types and presses shortcuts as real macOS events, one line at a time as the model thinks. |
| ✏️ **Draws on the screen** | Circles, boxes, arrows and labels in a click-through overlay, to point at the thing instead of describing it. |
| 🔎 **Zooms in** | Asks for an enlarged picture of small text and small targets before it clicks. |
| ✋ **Stops when you say so** | Speak, press Escape twice, or just grab the mouse: it lets go of every key and button at once. |
| 🔇 **Ignores noise** | A cough or a keyboard only pauses it. It carries on unless you actually said something to it. |
| 🧾 **Keeps a log** | Every session is written to a local log, so you can see exactly what was said and done. |

## Things to say

- "Open Safari and find the Rust book."
- "Where do I change the wallpaper?" (it circles the place and tells you)
- "Zoom in on the top right corner and read me the time."
- "Type a reply saying I'll be ten minutes late."
- "What does this error mean?"
- "Stop." (or just start talking over it)

## Install

You need a Mac on macOS 14 or later (Apple silicon or Intel) and an OpenAI or Google Gemini API key with access to its realtime API. Sessions are billed to that key.

```bash
curl -fsSL https://raw.githubusercontent.com/OpenSkyDrive/openskydrive/main/scripts/install.sh | bash
```

This downloads the latest release, checks it against its checksum, puts OpenSkyDrive in
Applications and opens it. The app then asks for two things, once:

1. **Your API key.** Paste it; it is kept in your Mac's keychain and sent only to OpenAI.
2. **Three permissions**: Accessibility, Screen Recording and Microphone. The app opens the
   right page of System Settings for each.

After that it is listening. Open OpenSkyDrive from Applications or Spotlight whenever you want
it; `◉ OSD` in the menu bar pauses or quits it and shows an estimate of what the API use has
cost since it started, and pressing Escape twice stops what it is doing and pauses listening
until pressed again.

> Releases are not yet notarised by Apple. The command above works as it is; an app
> downloaded in a browser is blocked by macOS until you allow it under System Settings >
> Privacy & Security. macOS also asks for the permissions again after each update.

## Build from source

You also need the Xcode command line tools (`xcode-select --install`) and
[Rust](https://rustup.rs). The full Xcode is not needed.

```bash
git clone https://github.com/OpenSkyDrive/openskydrive.git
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

Steps 2 and 3 can also be done in the app's own dialogs: `open target/OpenSkyDrive.app`.

`scripts/bundle.sh` signs the app with the first code-signing identity in your keychain.
Without one it uses an ad hoc signature, which works, but macOS then asks for the permissions
again after every rebuild. Set `OSD_SIGN_IDENTITY` to choose an identity.

## Using it

```bash
scripts/osd start                               # talk to it (OpenAI Realtime)
scripts/osd start --provider gemini             # use Google Gemini Live (gemini-4-live)
scripts/osd start --language fr                 # speak French (or `auto`, `es`, `de`, `ja`, ...)
scripts/osd start --observe-only                # hands-off mode: see, speak, and draw only
scripts/osd start --display 2                   # start on display 2
scripts/osd start --say "Open Safari"           # type the first request instead of saying it
scripts/osd start --no-audio --say "Circle the Apple menu" --exit-when-idle

scripts/osd displays                            # list connected displays and coordinates
scripts/osd config init                         # write starter config.json for CLI and Finder
scripts/osd config validate                     # validate config.json
scripts/osd logs                                # what was said and done in the last session
scripts/osd audio-check                         # how well echo cancellation works on this Mac
scripts/osd doctor                              # permission status
scripts/osd cursor-demo                         # the assistant's cursor in every state; nothing is clicked
```

While a session runs:

- **Just talk.** A real request stops the assistant and gets an answer. Noise, a hum or a
  "wow" only pauses it for a moment, and it carries on where it was.
- **Press Escape twice** to stop it without speaking; it stops listening until you press
  Escape twice again.
- **Use the mouse or keyboard yourself** and the running batch of actions is abandoned.
- **Watch the wing.** The assistant has its own cursor, shaped like the logo, with the tip
  where it clicks. It flies to where it acts and leaves a short trail, and a ring spreads
  out when it clicks. Around it you can see what the assistant is doing: a ring closing in
  while it listens to you, a circling dot while it thinks, a sweeping arc while it looks
  for something on the screen, and waves leaving its tail while it speaks. The moment you
  speak it stops and listens.
- **The menu-bar item** has Stop, Quit and Show Cursor. Ctrl-C in the terminal also quits.

Useful `start` options: `--provider openai|gemini`, `--language auto|en|fr|es|de|it|pt|nl|ja|ko|zh`,
`--display main|1|2|...`, `--observe-only` (hands-off mode: viewing, drawing, reading, watching, and
teaching stay on while mouse and keyboard control stay off until you enable it from the menu bar),
`--protect-app BUNDLE_ID` (repeatable), `--voice NAME`, `--model NAME`, `--picture-width PIXELS`,
`--watch-seconds N` (how often to check for a changed screen; 0 turns it off),
`--no-echo-cancellation`, `--no-log`, `--no-cursor` (start without the assistant's cursor), `--no-update-check` (do not ask GitHub at start whether a newer version exists), `--keychain-service NAME`, `--locator-model NAME` (the vision model that finds what `click on`, `move on`, `drag on` and `find` describe, from one more picture of the screen each time; empty turns it off), and `--record` (lets screen
recordings see the drawings, which are hidden from them by default). Persistent defaults live in
`~/Library/Application Support/OpenSkyDrive/config.json` (managed with `openskydrive config`, and
honoured when opening the app from Finder). `scripts/osd start --help` lists them all.

<details>
<summary><b>Using an environment variable instead of the keychain</b></summary>

`scripts/osd` starts the app the way Finder would, so it does not pass your shell's
environment on. To use `OPENAI_API_KEY`, run the binary directly:
`target/OpenSkyDrive.app/Contents/MacOS/openskydrive start`. Permissions then belong to your
terminal.
</details>

<details>
<summary><b>Driving it by hand, without a model</b></summary>

The command language can be run directly, which is how the input and drawing code is tested:

```bash
printf 'move 400,300\nrect 380,280,420,320 green\n' | scripts/osd run
scripts/osd run --no-input < drawing.txt        # draw only, never touch input
scripts/osd inspect                             # frontmost app's interface as text
scripts/osd capture /tmp/screen.jpg             # one picture, as the model sees it
```
</details>

## How it works

```mermaid
flowchart LR
    You(("You")) -- "voice" --> App
    Screen["Your screen"] -- "pictures" --> App
    App["OpenSkyDrive<br/>(local, Rust)"] <-- "audio, pictures,<br/>command lines" --> Model["Realtime<br/>voice model"]
    App -- "speech" --> You
    App -- "mouse and keyboard events" --> Mac["macOS apps"]
    App -- "shapes and labels" --> Overlay["Click-through overlay"]
```

1. The app streams your microphone to a realtime voice model (OpenAI Realtime or Google Gemini
   Live, behind a unified engine interface) and sends it pictures of your active display.
2. The model replies with speech and with lines of a small command language, such as
   `click 640,400`, `text hello`, `open Safari` or `rect 100,100,300,200 orange`.
3. Each line is carried out **the moment it arrives**, while the model is still writing the
   next one. Input lines become real mouse and keyboard events; drawing lines appear in a
   transparent overlay that is left out of the pictures.
4. After each batch the model gets a report (what ran, what failed, which app is in front)
   and a fresh picture, and continues.

Sessions renew themselves before the service's 60-minute limit, at a quiet moment, with the
recent conversation carried over.

## Command language

Coordinates are pixels in the picture the model sees, origin at the top left.

| Command | Meaning |
|---|---|
| `move X,Y [SPEED]`, `move +DX,-DY` | Move the pointer; SPEED in screen points per second |
| `click [right\|middle] [double\|triple] [X,Y]` | Click |
| `drag X1,Y1 X2,Y2 ...` | Press, move through the points, release |
| `scroll DY[,DX]` | Scroll at the pointer; positive DY scrolls down |
| `text TEXT` | Type the rest of the line exactly |
| `press KEY [KEY ...] [xN]` | Press a key or shortcut, e.g. `press cmd+shift+z`; several keys are pressed in order and `xN` repeats them, e.g. `press down left x10` |
| `hold KEY\|BUTTON`, `release` | Hold a key or button; release everything |
| `hotkey NAME` | A system shortcut, e.g. `spotlight`, `mission_control` |
| `open APP NAME` | Bring an app to the front, starting it if needed |
| `window left\|right\|top\|bottom\|top-left\|top-right\|bottom-left\|bottom-right\|center\|left-third\|center-third\|right-third\|next-display\|maximize\|minimize\|close` | Arrange the frontmost window or move it to the next display |
| `display list\|main\|next\|front\|N` | List connected displays or switch which display is watched and controlled |
| `watch SECONDS` | Observe the screen over 1 to 10 seconds (up to 4 deduplicated frames) |
| `sleep [MS]` | Wait |
| `zoom X,Y` | Get an enlarged picture of the area around a point |
| `click [right\|middle] [double\|triple] on DESCRIPTION`, `move on DESCRIPTION`, `drag on FIRST; SECOND` | Aim at something described in words; a vision model finds it and the command runs there, in the same call |
| `find DESCRIPTION` | Ask a vision model for the position of something, as numbers |
| `inspect` | Get the frontmost app's interface as text |
| `rect`, `circle`, `line`, `polyline`, `arc`, `label` | Draw; options `[COLOR] [fill C] [width N] [id NAME]` |
| `clear [ID]` | Remove drawings |
| `stop` | Stop the batch |

## Safety

- Commands are refused while a password manager, Keychain Access, a system password prompt, or
  any custom bundle ID listed in `protected_apps` (`config.json` / `--protect-app`) is in front,
  and those apps' windows are left out of every picture.
- Observe-only mode (`--observe-only`, the menu bar's "Allow Mouse & Keyboard" toggle, or the
  one-way `pause_input` tool) blocks all mouse, keyboard, app-launching, window, and MCP actions
  while keeping viewing, drawing, reading, watching, and the teaching board active. Only you can
  re-enable input from the menu bar.
- Speaking, Escape twice, moving the mouse or pressing a key stops the running batch.
- A failed command skips the rest of its batch and releases all held keys and buttons.
- `open` only starts apps from the Applications folders, and checks the right app is in front
  before anything is typed.
- Text the assistant types is recorded in logs only as a length. What you say is recorded as
  transcribed; `--no-log` turns the session log off.
- Your screen and microphone audio go to the model provider while a session runs.

This is **not a sandbox**: the model can click and type anywhere else on your Mac, and text on
your screen can influence it. [SECURITY.md](SECURITY.md) has the details and the known limits.

## Roadmap

- [x] Voice in and out, with echo cancellation and noise handling
- [x] Mouse, keyboard, app switching, zoom
- [x] On-screen drawing overlay
- [x] Session log, menu-bar item, automatic session renewal
- [x] A second model provider (Gemini Live)
- [x] Window commands (halves, quarters, thirds, center, next-display, maximize, minimize, close)
- [ ] Signed and notarized downloads, so nobody has to build from source
- [x] More languages than English

## Troubleshooting

| Symptom | Try |
|---|---|
| `doctor` says a permission is missing after you granted it | Quit and reopen the terminal; if you rebuilt with an ad hoc signature, grant it again |
| The assistant interrupts itself | `scripts/osd audio-check`; lower the volume, use headphones, or pass `--no-echo-cancellation` |
| "no OpenAI API key" | Open the app and paste your key (or `scripts/osd setup`), or pass `--keychain-service` with the name you used |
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

Issues and pull requests are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md). In short:

```bash
cargo test --workspace
cargo clippy --workspace --all-targets
cargo fmt --all --check
```

## Licence

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your
option. OpenSkyDrive is an independent project and is not affiliated with OpenAI.
