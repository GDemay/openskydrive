# Changelog

All notable changes to OpenSkyDrive are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Each pull request adds its line under **Unreleased**. A release renames that section to
the version and date.

## [Unreleased]

### Added
- **Gemini Live provider (`--provider gemini`):** adds a unified multi-provider engine boundary and full Google Gemini Live (`gemini-4-live`) support over the v1beta `BidiGenerateContent` WebSocket API, with stateful 24 kHz to 16 kHz PCM16 audio downsampling, tool calling, `goAway` session resumption, Gemini `generateContent` vision locator and streaming lesson planner, provider-aware keychain/key verification (`GEMINI_API_KEY` / `GOOGLE_API_KEY`), `AIza` log redaction, and Gemini token cost tracking. (#110)
- **Full multilingual support (`--language`):** adds `auto` plus 10 languages (English, French, Spanish, German, Italian, Portuguese, Dutch, Japanese, Korean, Chinese) across transcription, Gemini speech config, instructions, saved preference, a menu-bar "Language" submenu, a `language` tool with seamless session renewal, multilingual risky-label detection (`risk.rs`), multilingual speech gating (`gate.rs`), multilingual instant task control (`task_words.rs`), and localized wake-word recognition.
- **Multi-frame screen observation (`watch SECONDS`):** adds `watch 1..=10` to observe animations, progress bars, and video playback across up to 4 evenly spaced frames (640px low-detail intermediate snapshots with elapsed timestamps plus a full-resolution final picture), with local thumbnail deduplication, ephemeral cleanup of intermediate items on `ResponseDone` (preserving the 3 kept full pictures), interruption/pause/protected-app safety, and support on both OpenAI and Gemini. (#111)
- **Multi-display awareness and extended window tiling:** adds `openskydrive displays`, `--display main|1|2|...` on `start` and `capture`, dynamic in-session `display list|main|next|front|N` switching (retargeting capture, input coordinates including negative origins, overlay, and confirmation chip without exiting), a menu-bar "Display" submenu, and extended `window` actions (`top`, `bottom`, `top-left`, `top-right`, `bottom-left`, `bottom-right`, `center`, `left-third`, `center-third`, `right-third`, `next-display`).
- **Observe-only mode, persistent `config.json`, and custom protected apps:** adds `--observe-only`, a menu-bar "Allow Mouse & Keyboard" toggle, and a one-way `pause_input` model tool (only the person can re-enable control from the menu bar) enforced at the worker execution boundary; adds `~/Library/Application Support/OpenSkyDrive/config.json` and `openskydrive config [show|path|init|validate]` (precedence: CLI > config > defaults, honoured from Finder launches); and adds user-extensible `protected_apps` bundle-ID prefixes (`config.json` and `--protect-app`) merged into screenshot exclusion and input refusal.
- **Teaching board:** a `board` tool opens a chalkboard over a dimmed screen (centred, 70% of it; click-through, never takes the keyboard, kept out of screen captures) and draws one step at a time: Mermaid diagrams in a hand-drawn look, KaTeX formulas, highlighted code, lists, text and boxed notes, each stroking or wiping on. The page and its libraries (Mermaid 12.4.1, KaTeX 0.19.1, highlight.js 11.13.0, Rough.js 4.6.6, the Kalam font) ship inside the app, about 6.3 MB, and load nothing from the network under a strict content policy. A diagram that does not parse comes back to the model with the parser's error to fix once, then is shown as a list of its labels. Esc Esc or Stop puts it away. In a run of 30 diagrams written by the text model, 29 drew on the first try and the first stroke showed in about 25 ms (p50); `cargo run -p osd-board --example board_eval` measures it.
- **Lessons on the board:** an `explain` tool plans a short lesson (outline, 2 to 7 steps, common mistakes, check questions) with the fast text model and teaches it step by step on the board; the model says each step's line and calls `board` `next` for the next one. The board opens with a thinking mark at once; the lesson planner's answer is streamed, so step 1 is drawn as soon as it is written while the rest arrives. It reads what is on the screen first: the front window, and on a YouTube video its title, time and the transcript if its panel is open, plus the text on the frame (Vision). It pauses the video with `k` and plays it again when the board closes with `resume_video: true`. A large or full-screen video gets a board over the whole screen with the paused frame pinned in its corner. `--lesson-model` and `--lesson-effort` pick the planner (empty model turns lessons off). On 10 concepts, step 1 was on the board in 1.3 s (p50, 2.4 s p90) after the planner was asked, and every planned block drew; `cargo run -p osd-board --example lesson_eval` measures it.
- **Point, zoom in, quiz and save on the board:** `board` `point` says what the mouse pointer is on (step, diagram node, list point, formula or code) and circles it in chalk, so "what does this mean?" works; `explain` with `about` opens a closer-look board titled "Lesson › Part" over the lesson (up to 3 deep) and `board` `up` brings the lesson back as it was; during a lesson `back` steps the lesson back so `next` redraws it and `again` repeats the current line; `board` `quiz` asks the lesson's check questions one at a time and shows each short answer with `answer_shown: true`; `board` `save` writes `notes.md` (steps, diagrams, formulas, code, mistakes, questions with answers) and `board.pdf` of the whole board into `~/Documents/OpenSkyDrive Notes/<date> <title>/`. Offline, every node of six kinds of diagram was found by its centre (25 of 25); `cargo run -p osd-board --example board_eval -- --t3` checks it.
- **Tutor mode and marking the frame:** a "Tutor" submenu in the menu bar sets how readily the model teaches on the board: Off (no `explain`; the board only when asked for), Offer (the default: one short offer to break a technical question down, `explain` only if accepted) or Always (`explain` at once). The choice is kept between launches, the model changes it when asked ("always explain on the board") through a `tutor_mode` tool, and a change applies to the running session at once. `board` `frame` shows the paused video frame (or the video or window in front) large as a step, from the app's own capture, and draws the model's chalk marks on it stroke by stroke: arrows, circles, boxes, underlines and short labels, at most 12 a call, placed from 0 to 1 across and down the frame and checked before they reach the page; a second `frame` draws onto the same frame. The result lists the text read on the frame with each line's box in the same units, so the model can point at a word. Offline, six marks of each kind all drew and the first stroke showed in 3 ms (median); `cargo run -p osd-board --example board_eval -- --t4 --frame JPEG` checks it.
- **Spoken or written replies:** "Speak Replies" in the menu bar switches between spoken replies and written ones shown on the screen for a few seconds; the choice is kept between launches, and the model switches it when asked ("answer in text"). Replies are asked to be one short sentence or none, and each reply is capped at 2048 output tokens so a rambling one stops. `--no-audio` sessions always reply in text.
- **Chess with Stockfish:** a `chess_move` tool gives the model the best move from a local Stockfish (`brew install stockfish`, found at first use) and, with `play: true`, finds the board on the screen, plays the move, reads the opponent's reply off the board and plays on by itself until the game ends or something needs the model; the tool keeps the game, so the model never types the move list, and `speed: "bullet"` thinks less. Against the lichess computer it won in 12 moves with one model call, about 0.5 s of ours per move. The game is rebuilt from the moves the model read, so a misread move list is named before the engine is asked. Without Stockfish the model chooses moves itself. Only for games against a computer, puzzles and reviews, never against a person. `--no-chess-engine` turns it off, and `--chess-engine-everywhere` also lets it help, for one session, against a person who knows and agreed (never rated or tournament games, or strangers); chess sites still forbid engine help against people, so use it at your own risk; `cargo run -p osd-chess --example chess_eval` measures it.
- **Cost so far:** the menu shows an estimate of what the API use has cost since the app
  started, from the tokens each reply, transcription and lookup reports and OpenAI's list
  prices, with the month the prices were checked ("prices of 2026-12"). Use it cannot
  price is left out and marked with a `+`. (#105)
- Added apps through MCP (opt-in): `start --mcp-config FILE` starts the MCP servers a JSON file names, such as a Playwright browser that runs on its own, and offers the model only the tools the file lists. A call whose words read as risky, or to a tool the file marks `ask_first`, waits for a click on the confirmation chip. What a tool returns is marked as content, never instructions. Example: `examples/mcp-playwright.json`.
- **Approval before risky steps:** a click on a control that pays, buys, orders, enrolls,
  subscribes, sends, deletes, transfers or donates, and the send and delete key
  combinations, first show an Allow / Don't chip at the top of the screen. The same goes
  for Return or Space on such a focused button (or Return on a dialog whose default button
  is one), a drag on one, keys pressed while Command is held, and a click whose target
  could not be read, Return in a chat app's message box, and a plain Delete outside a text box. Holding the mouse button down on such a control is refused. Only a click
  on Allow lets it through; no answer in 15 s, a stop, or Don't means no. `run` refuses
  these steps, since it has no one to ask.
- **`open https://…`:** opens a web page in the default browser in one line and waits for
  it to come forward and settle, instead of clicking the address bar and typing. Only http
  and https addresses with a plain host are accepted, and logs keep only the host.
- **Live evals:** `scripts/eval-live` runs tasks from `evals/tasks.tsv` through the real app
  (local course pages, a form, an enroll button it must not press, a web search, and an
  optional chess game against the lichess computer), checks each with `read` and prints a
  scoreboard. It runs only when no session is open and the Mac has been idle for two minutes,
  after a spoken heads-up.
- **Acting on what `read` numbered:** `press #N`, `fill #N TEXT` and `pick #N OPTION` click
  a control, replace what a field holds, or choose from a menu without a position. The
  control is found again first, and the line is refused if the window changed.
- **`read`:** the front window or web page as a short page of text: headings, text, and
  its links, buttons, fields, boxes to tick and menus numbered with the point to click.
  Only what is on the screen is listed, at most about 4000 characters, and a password
  field's value is never read.
- **Model evaluations on scripted screens:** `cargo run -p osd-engine --example
  model_eval` runs the real model in text mode on worlds described in words (search and
  open a course, a stop mid-task, reload until a build passes) and reports success, calls,
  seconds and tokens. It spends tokens, so it runs on demand only, never in CI. The engine
  gains a text-only session setting and reports the tokens each reply used.
- **Tasks survive a session renewal:** when the connection is renewed during a task, the
  new session is handed the task card (goal, steps and notes) with the recent
  conversation, then the screen, and is told to carry on from the current step, or to
  wait if the task is paused.
- **Task display:** while a long task is open, a pill at the top of the screen and the
  first line of the menu show its goal, the step it is on, how long it has run and how to
  stop it (`Paused · … · say "continue"` while paused), and the ring around the cursor
  fills as steps are done.
- **Tasks of several steps:** the model plans a task (`plan`), records each step
  (`step`) and ends it (`finish`). Every result carries the task card. A silent stall
  gets up to two reminders, then the task pauses. A repeating task waits for its next
  round on the Mac. Esc Esc, sleep and the person's own words stop or pause it, and a
  task lasts at most two hours by the clock (#88).
- Stop, pause and carry on with a long task by voice ("stop", "pause", "continue"), at once and
  without waiting for the model, or from the menu bar (Pause Task, Resume Task, Stop Task).
  Typing or clicking while the assistant acts takes the Mac back and pauses the task; a task the
  person paused is resumed only by them.
- **Named grids:** `grid board X1,Y1 X2,Y2 8x8 [flipped]` names a chess board or tile
  game once; its cells are then positions (`drag board:e2 board:e4`) and
  `wait until changed board` watches it, so a game needs no lookup per move.
- **Waiting for the screen:** `wait until still`, `wait until changed` (all of it, or one
  part) and `wait for "TEXT"` let a chain of steps go on as soon as a page has loaded or a
  text shows, instead of a fixed `sleep` and a new call. A change or a text that does not
  come in time stops the rest of the chain.

### Changed
- **A livelier cursor:** at rest the wing hovers, breathes and drifts a little. A long
  flight pulls back before it takes off, stretches along its path, flies a touch past
  the target and settles on it, leaving a glowing trail. A click presses the wing flat
  and lets it spring back, with a second ring following the first. With "Reduce motion"
  turned on in macOS, all of this is left out (#83).
- **Cursor moods that follow the voice:** one mood's signs now fade into the next. While
  listening the ring and the wing swell with the person's voice, and while speaking the
  waves swell with the assistant's. The thinking orbit has a comet tail, and an arc around
  the wing can show how many steps of a task are done (#84).
- **A clearer wing and a cursor tour:** a dark rim round the wing keeps it readable on
  white pages. `cursor-demo --tour` plays every motion and mood with its name, and
  `--frames DIR` records the tour as frames of the overlay alone (nothing from the screen
  behind it), ready to turn into a GIF. `--idle SECONDS` holds the cursor at rest for
  measuring its cost (#85).

### Fixed
- **Escape twice and the menu's Stop now pause listening.** Before, they stopped what the
  assistant was saying and doing, but the microphone and the screen kept going to the
  model, so the next sentence started a new turn at once. Now nothing from the microphone
  or the screen leaves the Mac, a running task stops, no task reminder reaches the model,
  and the cursor hides until Escape twice or the menu's Resume Listening line is used
  again. The menu's first line says whether it is listening or paused, and the menu-bar
  icon turns hollow (◌) while paused. (#103)
- **Audio:** a speaker that reports a rate of 0 no longer loses queued speech, the
  playback queue can no longer grow past its limit, and the audio clocks use exact integer
  math with no overflow (#53, #54, #66, #68, #76, thanks @GDemay).
- **Wake word:** `en_US` and `en-US` count as one language, so the system language is not
  tried twice. A push-to-talk wake can no longer pass on audio from before the last sleep,
  and a held talk key no longer carries over a sleep (#55, #56, #67, thanks @GDemay).
- **Pointer and input:** distances or offsets that are not a number, negative or huge can
  no longer break pointer movement, and `sleep` stops as soon as its batch is cancelled
  (#58, #78, #80, thanks @GDemay).
- **Commands:** colours like `#+1+2+3`, and `find` lines with empty, too many or
  coordinate-only targets, are refused when the line is read (#59, #77, thanks @GDemay).
- **Sessions:** a batch from an interrupted turn no longer marks a reply as expected, an
  empty model name or a malformed key is refused before any request, and a very long
  session limit can no longer overflow (#57, #61, #65, #70, thanks @GDemay).
- **Paths and sizes:** an empty or relative home folder can no longer put the log folder
  or the app lookup in a relative place, and a huge picture width, a display that reports
  no size or a zoom on a picture with no valid size no longer misbehave (#52, #74, #75,
  #79, thanks @GDemay).
**The wake word says why it cannot hear:** with Dictation turned off, macOS refuses every recognition. The session now ends with a message saying to turn Dictation on (or, with `--talk-key`, carries on with the talk key only) instead of retrying silently, and a recogniser that keeps failing is retried less and less often, with the reason in the session log (#82).

### Security
- **Prices written after the number ask too:** the confirm chip took "$4.99" and "£20" on a
  button for buying, but not "0,99 €" or "12€", as most European shops write prices. A
  currency sign right after a number, or one space after it, now counts as well. (#117)
- **API keys stay out of the session log** when the service reports an error in the middle
  of a session (#51, thanks @GDemay).
- **Protected apps,** such as password managers, are recognised whatever the letter case of
  their bundle identifier (#64, thanks @GDemay).

### Internal
- **A task record for long tasks:** the app, not the model's memory, keeps each task's
  goal, plan steps, latest notes, repeat rule, limits (30 minutes active, 300 calls, 3
  failures in a row) and state, and gives a card of at most 600 characters that always
  shows the step being worked on. Text from the model is cleaned of control and
  invisible characters. Not used yet; the plan, step and finish functions come next
  (#87).
- **Scenario tests for the live session:** the conductor runs on scripted model events
  and checks what reaches the worker and the model, what is let go and how the session
  ends, with no screen, microphone, network or keyboard. 26 scenarios cover every stop
  path, turns, pauses, renewal and the exit modes; they run with the other tests in CI.
  The conductor now returns how the session ended instead of exiting the process itself
  (#86).
- **Fewer copies on hot paths:** interface text, wake spelling, fresh words, audio deltas,
  same-rate resampling and line endings no longer copy or allocate needlessly (#62, #63,
  #69, #71, #72, #73, thanks @GDemay).
- **`bundle.sh`** respects `CARGO_TARGET_DIR` and refuses unknown build profiles (#60,
  thanks @GDemay).

## [0.1.0] - 2026-12-19

The first release: a voice assistant that shares your Mac. It sees the screen, talks with
you, and works the mouse and keyboard to do what you ask.

### Thanks
- **@joeVenner**, for building OpenSkyDrive and bringing it to this first release.
- **@GDemay**, for fifteen fixes in the first days of the project (#25 to #29, #37 to #46),
  which made the input, the connection, the audio, the wake word, the installer and the
  logs sturdier. Thank you for finding them, and for the careful tests with each one.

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
- **A cancelled click or drag** no longer presses the mouse button down (#38, thanks @GDemay).
- **No unwanted reply after an error:** a reply owed to the person is cleared once an error
  sends it, so a later cancel does not start another one (#39, thanks @GDemay).
- **Safer updates:** the installer copies the new app in full before replacing the old one,
  and puts the old one back if the swap fails (#40, thanks @GDemay).
- **No crash on odd screen sizes:** the screen-change check guards its size arithmetic
  against overflow (#41, thanks @GDemay).
- **Window commands cannot hang on a frozen app:** they use the same Accessibility timeout
  as `inspect` (#42, thanks @GDemay).
- **Wake word restarts:** callbacks from the recognition being replaced are ignored, so
  they cannot pass for the new one (#43, thanks @GDemay).
- **Microphone check before audio is connected:** a missing or invalid microphone rate is
  caught before the voice output is wired up (#44, thanks @GDemay).
- **Emoji in typed text:** a broken surrogate before an emoji no longer loses the emoji
  (#45, thanks @GDemay).
- **Restricted API keys:** a key that may not list models is no longer called wrong at
  setup; only an answer naming the key as invalid refuses it (#32).
- **Commands that meant something else:** `press down 3` is refused instead of pressing
  down and then the 3 key (the count needs its x: `press down x3`), and `click on 640,400`
  is refused instead of sending the picture away to look for the text "640,400" (#33).
- **Aiming by description:** a click after a `find` in the same call is refused instead of
  landing on a guess (drawings may still follow it); a pause of more than half a second
  after a lookup drops the positions it found; refusals turn lookups off only when they
  come in a row; and a picture is not sent once the person has spoken (#34).
- **Opened from Finder, the app no longer vanishes when the session fails:** a dialog says
  why (no connection, a key without Realtime access, the display changed), and Reopen in
  the permissions dialog keeps the start options (#35).
- **The session log survives a clock change:** cleaning up old logs never removes the one
  just opened, even when the clock went back (#46, thanks @GDemay).

### Security
- **No typed text in `run` failure logs:** the text of a failed command is no longer
  logged (#29, thanks @GDemay).
- **Fewer private details in the session log:** descriptions in `find` and `click on`
  lines, the lookup results, failure reasons and unknown commands are logged by length,
  and a refused key is no longer quoted from the lookup service (#34).
- **`run` checks for a protected app before every key of a row,** as `start` does, so a
  password manager that comes to the front partway through gets none of the remaining
  keys (#36).

### Internal
- **Groundwork for the wake word, not switched on yet:** a sound-alike phrase matcher
  (#17), a cache of the words heard around the phrase (#18), on-device speech
  recognition (#20), and the asleep and awake states (#21).
- **Readme demo:** GIFs and a demo video (#5, #9).
- **Automatic labels:** pull requests are labelled by the area they change and by the kind
  of change in their title, from forks too (#22, #49).
- **The wake-word thread** no longer keeps its listener alive for good, and stops once it
  is gone (#37, thanks @GDemay).

[Unreleased]: https://github.com/OpenSkyDrive/openskydrive/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/OpenSkyDrive/openskydrive/releases/tag/v0.1.0
