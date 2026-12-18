# Changelog

All notable changes to OpenSkyDrive are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Each pull request adds its line under **Unreleased**. A release renames that section to
the version and date.

## [Unreleased]

Nothing has been released yet. This is what the first release, 0.1.0, will contain.

### Added
- **Live voice session** (`start`): talks with you, sees the screen, and works the
  mouse and keyboard to do what you ask. It draws on a see-through overlay, and you can
  interrupt it by speaking or by pressing Escape twice (#1).
- **Precise aiming:** `find` asks a vision model for exact positions (#2), and
  `click on`, `move on` and `drag on` aim at a description in the same call (#6).
- **Screen recordings that show the drawings:** `--record` (#2).
- **The agent cursor:** the wing mark flies to where it acts, with a mood for listening,
  thinking, looking and speaking. Turn it off with `--no-cursor` or from the menu
  (#7).
- **Rows of keys in one line:** `press down left x10`, for games and repeated keys
  (#8).
- **First-run setup:** dialogs ask for the API key and permissions; one-line installer;
  release download (#10).
- **`window`:** maximise, minimise, close, or move the front window to the left or right
  half (#12).
- **Click-miss note:** the model is told when a click left the screen unchanged (#13).
- **Update notice:** the menu shows when a newer version exists. Turn it off with
  `--no-update-check` (#15).
- **Wake word:** `--wake-word` keeps the assistant asleep until it hears "hey sky" (or
  `--wake-phrase`). Speech is recognised on this Mac, nothing is sent while it sleeps,
  and the words said just before the name go with the request. It goes back to sleep
  after 20 quiet seconds or "go to sleep" (#23, built on #17, #18, #20, #21).
- **Push-to-talk:** with `--wake-word --talk-key`, holding the right Option key wakes the
  assistant without saying its name (#24).

### Changed
- **The result picture waits for a still screen** instead of a fixed delay (#11).
- **Aiming rules** tell the model not to guess positions (#3).

### Fixed
- **Protected windows:** pointer input that would land on a protected app's window is
  refused (#14).
- **Audio device changes:** audio restarts when the microphone or speaker changes, for
  example when AirPods connect (#16).
- **Stuck inputs:** keys, modifiers and mouse buttons whose release failed are retried
  instead of left down (#25, thanks @GDemay).
- **Stalled connections:** a connection that stops sending or closing now times out
  instead of freezing the session (#26, thanks @GDemay).
- **Lookup answers:** only the model's answer text is read, and stray braces no longer
  break it (#27, thanks @GDemay).
- **"Go to sleep" across a pause:** the phrase is now heard after a key wake even when
  said in two parts (#28, thanks @GDemay).
- **Install and release scripts:** the installer no longer skips the permission reset after an
  update, release signatures carry the secure timestamp notarisation needs, and the release
  workflow's checkout is pinned to a commit (#30).
- **Commands that meant something else:** `press down 3` is refused instead of pressing
  down and then the 3 key (the count needs its x: `press down x3`), and `click on 640,400`
  is refused instead of sending the picture away to look for the text "640,400" (#33).

### Security
- **No typed text in `run` failure logs:** the text of a failed command is no longer
  logged (#29, thanks @GDemay).

### Internal
- **Groundwork for the wake word, not switched on yet:** a sound-alike phrase matcher
  (#17), a cache of the words heard around the phrase (#18), on-device speech
  recognition (#20), and the asleep and awake states (#21).
- **Readme demo:** GIFs and a demo video (#5, #9).
- **Automatic labels:** pull requests are labelled by area and branch (#22).
