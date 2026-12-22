//! OpenSkyDrive: voice-first computer control for macOS.

#[cfg(target_os = "macos")]
mod audio_check;
#[cfg(target_os = "macos")]
mod batch;
#[cfg(target_os = "macos")]
mod config;
#[cfg(target_os = "macos")]
mod cursor_demo;
#[cfg(target_os = "macos")]
mod doctor;
#[cfg(target_os = "macos")]
mod gate;
#[cfg(target_os = "macos")]
mod key_store;
#[cfg(target_os = "macos")]
mod language_setting;
#[cfg(target_os = "macos")]
mod live;
#[cfg(target_os = "macos")]
mod reply_setting;
mod risk;
#[cfg(target_os = "macos")]
mod runner;
#[cfg(target_os = "macos")]
mod session_log;
#[cfg(target_os = "macos")]
mod settings;
#[cfg(target_os = "macos")]
mod setup;
#[cfg(target_os = "macos")]
mod status_item;
mod task_words;
mod toolbox;
#[cfg(target_os = "macos")]
mod tutor_setting;
mod waiting;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "openskydrive", version, about)]
struct Cli {
    /// With no subcommand the app sets up what is missing and starts a session, which is
    /// what happens when it is opened from Finder.
    #[command(subcommand)]
    command: Option<CliCommand>,
    /// Set by `scripts/osd`: the directory relative paths in the arguments are resolved
    /// against. An app started through Launch Services runs in `/`.
    #[arg(long, global = true, hide = true)]
    working_dir: Option<std::path::PathBuf>,
    /// Set by `scripts/osd`: a token that lets the script find this exact process again.
    #[arg(long, global = true, hide = true)]
    launch_id: Option<String>,
}

/// `path` as given when it is absolute, otherwise inside `base`.
fn resolve(base: Option<&std::path::Path>, path: &std::path::Path) -> std::path::PathBuf {
    match base {
        Some(base) if path.is_relative() => base.join(path),
        _ => path.to_path_buf(),
    }
}

/// Parses a model provider name (`openai` or `gemini`).
fn parse_provider(text: &str) -> Result<osd_engine::provider::Provider, String> {
    osd_engine::provider::Provider::from_word(text).ok_or_else(|| "expected `openai` or `gemini`".to_owned())
}

/// Parses a session language (`auto`, `en`, `fr`, `es`, `de`, `it`, `pt`, `nl`, `ja`, `ko`, `zh`, or name).
fn parse_language(text: &str) -> Result<osd_engine::language::Language, String> {
    osd_engine::language::Language::from_word(text).ok_or_else(|| {
        "expected `auto`, `en`, `fr`, `es`, `de`, `it`, `pt`, `nl`, `ja`, `ko`, or `zh`".to_owned()
    })
}

/// Validates a custom protected-app bundle-ID prefix.
#[cfg(target_os = "macos")]
fn parse_protected_app(text: &str) -> Result<String, String> {
    config::validate_protected_app(text)
}

#[cfg(not(target_os = "macos"))]
fn parse_protected_app(text: &str) -> Result<String, String> {
    Ok(text.trim().to_owned())
}

/// Parses a number of seconds: finite and not negative.
fn parse_seconds(text: &str) -> Result<f64, String> {
    match text.parse::<f64>() {
        Ok(seconds) if seconds.is_finite() && seconds >= 0.0 => Ok(seconds),
        _ => Err("expected a number of seconds, zero or more".to_owned()),
    }
}

#[derive(Debug, Subcommand)]
enum CliCommand {
    /// Report which macOS permissions are granted.
    Doctor {
        /// Ask macOS to show its permission prompts for anything missing.
        #[arg(long)]
        request: bool,
    },
    /// Print the frontmost app's interface as a text outline.
    Inspect,
    /// List connected displays with their indices, resolutions, and origins.
    Displays,
    /// View, create, or validate the persistent app configuration file (`config.json`).
    Config {
        #[command(subcommand)]
        action: Option<ConfigAction>,
    },
    /// Take one picture of the screen and write it as a JPEG.
    Capture {
        /// Where to write the picture.
        path: std::path::PathBuf,
        /// Largest picture width in pixels.
        #[arg(long, default_value_t = 1280)]
        max_width: u32,
        /// Display to capture (`main`, `1`, `2`, ..., or a macOS display ID).
        #[arg(long)]
        display: Option<String>,
    },
    /// Start a live voice session with the model.
    Start(Box<StartOptions>),
    /// Ask for the API key again and check the permissions, then start a session.
    Setup,
    /// Shows why a session opened from Finder ended; started by that session as it ends.
    #[command(hide = true)]
    FailureDialog {
        /// Why the session ended.
        reason: String,
    },
    /// What opening the app from Finder does, with the options of `start`.
    #[command(hide = true)]
    Open(Box<OpenOptions>),
    /// Play a short test sound and report how well echo cancellation works here.
    AudioCheck,
    /// Show the agent cursor in every mood. Nothing is clicked or typed.
    CursorDemo {
        /// Also write one PNG of the overlay per mood into this folder.
        #[arg(long)]
        snapshots: Option<std::path::PathBuf>,
        /// Play the longer tour of every motion and mood, each named on screen.
        #[arg(long, conflicts_with = "idle")]
        tour: bool,
        /// Record the tour as timed frames of the overlay alone (no screen content) in this
        /// folder, with a frame list for ffmpeg's concat demuxer.
        #[arg(long, requires = "tour", conflicts_with = "idle")]
        frames: Option<std::path::PathBuf>,
        /// Only hold the cursor at rest for this many seconds, for measuring its idle cost.
        #[arg(long, value_name = "SECONDS")]
        idle: Option<u64>,
    },
    /// Print the record of the latest live session.
    Logs {
        /// Print the file's path instead of its contents.
        #[arg(long)]
        path: bool,
        /// List every kept session file, newest first.
        #[arg(long)]
        list: bool,
    },
    /// Read commands from standard input, one per line, and carry them out.
    Run(RunOptions),
}

/// Actions for `openskydrive config`.
#[derive(Debug, Subcommand)]
enum ConfigAction {
    /// Print the active configuration file contents (default).
    Show,
    /// Print the path to `config.json`.
    Path,
    /// Write a starter `config.json` file.
    Init {
        /// Overwrite an existing `config.json`.
        #[arg(long)]
        force: bool,
    },
    /// Check `config.json` for syntax or schema errors.
    Validate,
}

/// The account of the default keychain item.
const DEFAULT_KEYCHAIN_ACCOUNT: &str = "default";

/// Options for opening the app the way a person does: set up what is missing, then start.
#[derive(Debug, clap::Args)]
struct OpenOptions {
    #[command(flatten)]
    start: StartOptions,
    /// Ask for the API key even when one is stored.
    #[arg(long, hide = true)]
    ask_for_key: bool,
    /// Set when the app reopens itself during setup: the closing dialog is still owed.
    #[arg(long, hide = true)]
    after_setup: bool,
}

/// Options for the `start` subcommand.
#[derive(Debug, clap::Args)]
struct StartOptions {
    /// Model provider: `openai` (default) or `gemini` (Gemini Live).
    #[arg(long, default_value = "openai", value_parser = parse_provider)]
    provider: osd_engine::provider::Provider,
    /// The realtime model to talk to. Defaults to `gpt-realtime-2.1` for OpenAI and
    /// `gemini-4-live` for Gemini.
    #[arg(long)]
    model: Option<String>,
    /// The voice the model speaks with. Defaults to `marin` for OpenAI and `Puck` for Gemini.
    #[arg(long)]
    voice: Option<String>,
    /// Spoken and transcribed language (`auto`, `en`, `fr`, `es`, `de`, `it`, `pt`, `nl`, `ja`,
    /// `ko`, `zh`). Defaults to the saved language preference (English initially).
    #[arg(long, value_parser = parse_language)]
    language: Option<osd_engine::language::Language>,
    /// Largest width in pixels of the pictures sent to the model.
    #[arg(long, default_value_t = 1280)]
    picture_width: u32,
    /// Initial display to watch and control (`main`, `1`, `2`, ..., or a macOS display ID).
    #[arg(long)]
    display: Option<String>,
    /// Keychain service that holds the provider's API key, used when its environment variable is
    /// not set. Defaults to `openskydrive.openai` or `openskydrive.gemini`.
    #[arg(long)]
    keychain_service: Option<String>,
    /// Keychain account that holds the API key.
    #[arg(long, default_value = DEFAULT_KEYCHAIN_ACCOUNT)]
    keychain_account: String,
    /// Send this text as the first request instead of waiting for speech.
    #[arg(long)]
    say: Option<String>,
    /// Do not open the microphone or the speaker.
    #[arg(long)]
    no_audio: bool,
    /// Seconds between checks for a changed screen while nothing is running. When the screen
    /// has changed, the model gets a new picture. 0 turns this off.
    #[arg(long, default_value_t = 3.0, value_parser = parse_seconds)]
    watch_seconds: f64,
    /// Minutes after which the session is renewed. The service ends sessions at 60 minutes;
    /// renewing earlier keeps the conversation going, with the recent exchange carried over.
    #[arg(long, default_value_t = 55.0, value_parser = parse_seconds)]
    session_minutes: f64,
    /// Do not write a log of this session.
    #[arg(long)]
    no_log: bool,
    /// Let screen recordings and screen sharing see the drawings, for making a video. The
    /// assistant's own pictures still leave them out. Use the packaged app (`scripts/osd`).
    #[arg(long)]
    record: bool,
    /// The vision model that `find` asks for exact positions of things the voice model
    /// cannot aim at by itself. Defaults to `gpt-6-luna` for OpenAI and `gemini-3-flash-preview`
    /// for Gemini. An empty name turns `find` off.
    #[arg(long)]
    locator_model: Option<String>,
    /// The text model `explain` asks to plan a lesson. Defaults to `gpt-6-luna` for OpenAI and
    /// `gemini-3-flash-preview` for Gemini. An empty name turns `explain` off.
    #[arg(long)]
    lesson_model: Option<String>,
    /// The reasoning effort asked of the lesson model; `default` sends none and leaves it to
    /// the model.
    #[arg(long, default_value = osd_board::lesson::DEFAULT_PLANNER_EFFORT,
          value_parser = ["default", "none", "low", "medium", "high", "xhigh"])]
    lesson_effort: String,
    /// Do not show the assistant's cursor, the wing that moves where it acts and shows whether
    /// it is listening, thinking or speaking. It can be turned back on from the menu bar.
    #[arg(long)]
    no_cursor: bool,
    /// Do not ask GitHub at start whether a newer version exists.
    #[arg(long)]
    no_update_check: bool,
    /// Sleep until the wake phrase is heard. While asleep the microphone is heard only on
    /// this Mac and nothing is sent; it sleeps again after a quiet spell or "go to sleep".
    /// Needs the Speech Recognition permission and Dictation turned on (System Settings >
    /// Keyboard).
    #[arg(long)]
    wake_word: bool,
    /// The phrase that wakes it with --wake-word: two to four words.
    #[arg(long, default_value = "hey sky", requires = "wake_word")]
    wake_phrase: String,
    /// With --wake-word, holding the right Option key on its own also wakes it. Off by
    /// default: right Option is AltGr on many keyboards.
    #[arg(long, requires = "wake_word")]
    talk_key: bool,
    /// Do not use echo cancellation. The microphone is then muted while the assistant speaks.
    #[arg(long)]
    no_echo_cancellation: bool,
    /// A JSON file naming MCP servers to start, such as a Playwright browser, and which of
    /// their tools the model may use (its full path). Off unless given; see
    /// `examples/mcp-playwright.json` in the repository.
    #[arg(long)]
    mcp_config: Option<std::path::PathBuf>,
    /// Do not offer the chess tool, which asks a local Stockfish for moves when one is
    /// installed (`brew install stockfish`); the model then chooses chess moves itself.
    #[arg(long)]
    no_chess_engine: bool,
    /// Also let the chess tool help, for this session, in games against a person who knows
    /// and agreed, such as a friend on a stream; never rated, arena or tournament games, or
    /// strangers. Lichess and chess.com forbid engine help against people in any game,
    /// casual ones included, so an account can still be closed for it.
    #[arg(long, conflicts_with = "no_chess_engine")]
    chess_engine_everywhere: bool,
    /// Start in observe-only (hands-off) mode: OpenSkyDrive sees, speaks, draws, reads, and
    /// teaches on the board, but refuses all mouse, keyboard, window, and app-launching input
    /// until you re-enable control from the menu bar.
    #[arg(long)]
    observe_only: bool,
    /// Additional macOS app bundle-ID prefix to protect (hidden from pictures and refused for
    /// input). May be passed multiple times and merges with `protected_apps` in `config.json`.
    #[arg(long, value_name = "BUNDLE_ID", value_parser = parse_protected_app)]
    protect_app: Vec<String>,
    /// Exit once the model finishes a reply without asking to act.
    #[arg(long)]
    exit_when_idle: bool,
    /// Seconds to keep the overlay on screen before exiting with --exit-when-idle.
    #[arg(long, default_value_t = 2.0, value_parser = parse_seconds)]
    linger: f64,
}

impl StartOptions {
    /// Selected model provider.
    fn provider(&self) -> osd_engine::provider::Provider {
        self.provider
    }

    /// Resolved realtime model name for the selected provider.
    fn resolved_model(&self) -> String {
        self.model.clone().unwrap_or_else(|| self.provider.default_realtime_model().to_owned())
    }

    /// Resolved voice name for the selected provider.
    fn resolved_voice(&self) -> String {
        self.voice.clone().unwrap_or_else(|| self.provider.default_voice().to_owned())
    }

    /// Resolved keychain service for the selected provider.
    fn resolved_keychain_service(&self) -> String {
        self.keychain_service.clone().unwrap_or_else(|| self.provider.default_keychain_service().to_owned())
    }

    /// Resolved vision locator model name for the selected provider.
    fn resolved_locator_model(&self) -> String {
        self.locator_model.clone().unwrap_or_else(|| self.provider.default_locator_model().to_owned())
    }

    /// Resolved lesson planner model name for the selected provider.
    fn resolved_lesson_model(&self) -> String {
        self.lesson_model.clone().unwrap_or_else(|| self.provider.default_lesson_model().to_owned())
    }

    /// Merges `config` into `self` with strict precedence: explicit CLI flags > `config.json` > defaults.
    #[cfg(target_os = "macos")]
    fn apply_config(&mut self, cfg: &config::AppConfig, is_explicit: impl Fn(&str) -> bool) {
        if let Some(provider) = cfg.provider
            && !is_explicit("provider")
        {
            self.provider = provider;
        }
        if let Some(model) = &cfg.model
            && !is_explicit("model")
        {
            self.model = Some(model.clone());
        }
        if let Some(voice) = &cfg.voice
            && !is_explicit("voice")
        {
            self.voice = Some(voice.clone());
        }
        if let Some(language) = cfg.language
            && !is_explicit("language")
        {
            self.language = Some(language);
        }
        if let Some(width) = cfg.picture_width
            && !is_explicit("picture_width")
        {
            self.picture_width = width;
        }
        if let Some(seconds) = cfg.watch_seconds
            && !is_explicit("watch_seconds")
        {
            self.watch_seconds = seconds;
        }
        if let Some(display) = &cfg.display
            && !is_explicit("display")
        {
            self.display = Some(display.clone());
        }
        if let Some(locator) = &cfg.locator_model
            && !is_explicit("locator_model")
        {
            self.locator_model = Some(locator.clone());
        }
        if let Some(lesson) = &cfg.lesson_model
            && !is_explicit("lesson_model")
        {
            self.lesson_model = Some(lesson.clone());
        }
        if let Some(effort) = &cfg.lesson_effort
            && !is_explicit("lesson_effort")
        {
            self.lesson_effort = effort.clone();
        }
        if let Some(wake) = cfg.wake_word
            && !is_explicit("wake_word")
        {
            self.wake_word = wake;
        }
        if let Some(phrase) = &cfg.wake_phrase
            && !is_explicit("wake_phrase")
        {
            self.wake_phrase = phrase.clone();
        }
        if let Some(talk) = cfg.talk_key
            && !is_explicit("talk_key")
        {
            self.talk_key = talk;
        }
        if let Some(no_cursor) = cfg.no_cursor
            && !is_explicit("no_cursor")
        {
            self.no_cursor = no_cursor;
        }
        if let Some(no_echo) = cfg.no_echo_cancellation
            && !is_explicit("no_echo_cancellation")
        {
            self.no_echo_cancellation = no_echo;
        }
        if let Some(no_log) = cfg.no_log
            && !is_explicit("no_log")
        {
            self.no_log = no_log;
        }
        if let Some(no_update) = cfg.no_update_check
            && !is_explicit("no_update_check")
        {
            self.no_update_check = no_update;
        }
        if let Some(mcp) = &cfg.mcp_config
            && !is_explicit("mcp_config")
        {
            self.mcp_config = Some(mcp.clone());
        }
        if let Some(observe) = cfg.observe_only
            && !is_explicit("observe_only")
        {
            self.observe_only = observe;
        }
        // Custom protected apps merge (config + CLI) so CLI additions never weaken config protection.
        for app in &cfg.protected_apps {
            if !self.protect_app.iter().any(|existing| existing.eq_ignore_ascii_case(app)) {
                self.protect_app.push(app.clone());
            }
        }
    }
}

/// Options for the `run` subcommand.
#[derive(Debug, clap::Args)]
struct RunOptions {
    /// Draw annotations and the agent cursor, but post no mouse or keyboard input.
    #[arg(long)]
    no_input: bool,
    /// Width in pixels of the picture the coordinates refer to. Defaults to the display width
    /// in points, so one unit is one point.
    #[arg(long)]
    picture_width: Option<f64>,
    /// Seconds to keep the overlay on screen after the last command.
    #[arg(long, default_value_t = 2.0, value_parser = parse_seconds)]
    linger: f64,
    /// Write a PNG of the overlay to this path after the last command.
    #[arg(long)]
    snapshot: Option<std::path::PathBuf>,
}

#[cfg(target_os = "macos")]
fn main() -> anyhow::Result<()> {
    use clap::CommandFactory;
    use clap::FromArgMatches;
    use clap::parser::ValueSource;

    tracing_subscriber::fmt().with_writer(std::io::stderr).init();
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches)?;
    // Paths are resolved by hand and the process stays in `/`. Moving the whole process into
    // the caller's folder would make every system library that asks for the current folder
    // wait on a privacy prompt when that folder is protected (Documents, Desktop, ...).
    let base = cli.working_dir.as_deref();
    let apply_saved_config =
        |options: &mut StartOptions, sub_matches: Option<&clap::ArgMatches>| -> anyhow::Result<()> {
            if let Some(cfg) = config::load().map_err(anyhow::Error::msg)? {
                options.apply_config(&cfg, |id| {
                    sub_matches.and_then(|m| m.value_source(id)) == Some(ValueSource::CommandLine)
                });
            }
            Ok(())
        };
    let Some(command) = cli.command else {
        let mut open = default_open_options(false);
        apply_saved_config(&mut open.start, None)?;
        return setup::launch(open);
    };
    match command {
        CliCommand::Setup => {
            let mut open = default_open_options(true);
            apply_saved_config(&mut open.start, None)?;
            setup::launch(open)
        }
        CliCommand::Open(mut options) => {
            apply_saved_config(&mut options.start, matches.subcommand_matches("open"))?;
            setup::launch(*options)
        }
        CliCommand::FailureDialog { reason } => setup::show_failure_dialog(&reason),
        CliCommand::Doctor { request } => doctor::report(request),
        CliCommand::Inspect => {
            print_stdout(&runner::inspect_text(runner::default_geometry(None))?);
            Ok(())
        }
        CliCommand::Displays => {
            let displays = osd_capture::macos::list_displays();
            let text = osd_capture::display::format_display_list(&displays, None);
            print_stdout(&format!("{text}\n"));
            Ok(())
        }
        CliCommand::Config { action } => run_config_command(action.unwrap_or(ConfigAction::Show)),
        CliCommand::Capture { path, max_width, display } => {
            capture_once(&resolve(base, &path), max_width, display.as_deref())
        }
        CliCommand::Start(mut options) => {
            apply_saved_config(&mut options, matches.subcommand_matches("start"))?;
            live::run(*options)
        }
        CliCommand::Logs { path, list } => show_logs(path, list),
        CliCommand::AudioCheck => audio_check::run(),
        CliCommand::CursorDemo { snapshots, tour, frames, idle } => {
            cursor_demo::run(cursor_demo::DemoOptions {
                snapshots: snapshots.map(|folder| resolve(base, &folder)),
                is_tour: tour,
                frames: frames.map(|folder| resolve(base, &folder)),
                idle_seconds: idle,
            })
        }
        CliCommand::Run(mut options) => {
            options.snapshot = options.snapshot.map(|path| resolve(base, &path));
            runner::run(options)
        }
    }
}

/// The options of opening the app with nothing said.
#[cfg(target_os = "macos")]
fn default_open_options(should_ask_for_key: bool) -> OpenOptions {
    #[derive(Parser)]
    struct Defaults {
        #[command(flatten)]
        options: OpenOptions,
    }
    let mut options = Defaults::parse_from(["openskydrive"]).options;
    options.ask_for_key = should_ask_for_key;
    options
}

/// Writes `text` to standard output. A closed pipe is not an error worth reporting.
#[cfg(target_os = "macos")]
fn print_stdout(text: &str) {
    use std::io::Write;
    let _ = std::io::stdout().lock().write_all(text.as_bytes());
}

/// Runs `openskydrive config [show|path|init|validate]`.
#[cfg(target_os = "macos")]
fn run_config_command(action: ConfigAction) -> anyhow::Result<()> {
    use anyhow::Context;
    let path = config::default_path().context("the home folder is unknown")?;
    match action {
        ConfigAction::Path => {
            print_stdout(&format!("{}\n", path.display()));
            Ok(())
        }
        ConfigAction::Init { force } => {
            config::init_at(&path, force).map_err(anyhow::Error::msg)?;
            print_stdout(&format!("Wrote starter config to {}\n", path.display()));
            Ok(())
        }
        ConfigAction::Validate => match config::load_from(&path).map_err(anyhow::Error::msg)? {
            Some(cfg) => {
                print_stdout(&format!(
                    "Valid config at {} ({} custom protected app(s)).\n",
                    path.display(),
                    cfg.protected_apps.len()
                ));
                Ok(())
            }
            None => {
                print_stdout(&format!(
                    "No config file at {} (run `openskydrive config init` to create one).\n",
                    path.display()
                ));
                Ok(())
            }
        },
        ConfigAction::Show => match config::load_from(&path).map_err(anyhow::Error::msg)? {
            Some(cfg) => {
                print_stdout(&cfg.to_pretty_json());
                Ok(())
            }
            None => {
                print_stdout(&format!("No config file at {} (using built-in defaults).\n", path.display()));
                Ok(())
            }
        },
    }
}

/// Prints the latest session's record, its path, or the list of kept records.
#[cfg(target_os = "macos")]
fn show_logs(path_only: bool, list: bool) -> anyhow::Result<()> {
    use anyhow::Context;
    let directory = session_log::directory().context("the home folder is unknown")?;
    let names = session_log::session_files(&directory);
    if list {
        let paths: Vec<String> =
            names.iter().map(|name| directory.join(name).display().to_string()).collect();
        print_stdout(&(paths.join("\n") + "\n"));
        return Ok(());
    }
    let latest = directory.join(names.first().context("no session has been recorded yet")?);
    if path_only {
        print_stdout(&format!("{}\n", latest.display()));
        return Ok(());
    }
    let text =
        std::fs::read_to_string(&latest).with_context(|| format!("could not read {}", latest.display()))?;
    print_stdout(&text);
    Ok(())
}

/// Takes one picture of the screen and writes it to `path`.
#[cfg(target_os = "macos")]
fn capture_once(path: &std::path::Path, max_width: u32, display: Option<&str>) -> anyhow::Result<()> {
    use anyhow::Context;
    let display_id = match display {
        Some(selector) => {
            let displays = osd_capture::macos::list_displays();
            let found = osd_capture::display::resolve_display(&displays, selector)
                .with_context(|| format!("unknown display `{selector}`; run `openskydrive displays`"))?;
            Some(found.id)
        }
        None => None,
    };
    let frame = osd_capture::macos::ScreenCapturer::for_display(
        display_id,
        max_width,
        batch::is_hidden_from_pictures,
    )?
    .capture()?;
    std::fs::write(path, &frame.jpeg).with_context(|| format!("could not write {}", path.display()))?;
    tracing::info!(width = frame.width, height = frame.height, bytes = frame.jpeg.len(), "picture written");
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() -> anyhow::Result<()> {
    let _ = Cli::parse();
    anyhow::bail!("OpenSkyDrive only runs on macOS")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_are_resolved_against_the_callers_folder() {
        use std::path::{Path, PathBuf};
        let base = Path::new("/work");
        assert_eq!(resolve(Some(base), Path::new("a/b.jpg")), PathBuf::from("/work/a/b.jpg"));
        assert_eq!(resolve(Some(base), Path::new("/tmp/b.jpg")), PathBuf::from("/tmp/b.jpg"));
        assert_eq!(resolve(None, Path::new("b.jpg")), PathBuf::from("b.jpg"));
    }

    #[test]
    fn seconds_must_be_finite_and_not_negative() {
        assert_eq!(parse_seconds("2.5"), Ok(2.5));
        assert_eq!(parse_seconds("0"), Ok(0.0));
        for bad in ["nan", "inf", "-1", "soon", ""] {
            assert!(parse_seconds(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_relative_path_with_parent_steps_is_joined_unchanged() {
        use std::path::{Path, PathBuf};
        assert_eq!(resolve(Some(Path::new("/work")), Path::new("../x.jpg")), PathBuf::from("/work/../x.jpg"));
    }

    #[test]
    fn an_empty_relative_path_resolves_to_the_base_folder() {
        use std::path::{Path, PathBuf};
        assert_eq!(resolve(Some(Path::new("/work")), Path::new("")), PathBuf::from("/work/"));
        assert_eq!(resolve(None, Path::new("")), PathBuf::from(""));
    }

    #[test]
    fn an_absolute_path_ignores_an_empty_or_relative_base() {
        use std::path::{Path, PathBuf};
        assert_eq!(resolve(Some(Path::new("")), Path::new("/tmp/a")), PathBuf::from("/tmp/a"));
        assert_eq!(resolve(Some(Path::new("rel")), Path::new("a")), PathBuf::from("rel/a"));
    }

    #[test]
    fn seconds_accept_signs_exponents_and_negative_zero() {
        assert_eq!(parse_seconds("+3"), Ok(3.0));
        assert_eq!(parse_seconds("1e2"), Ok(100.0));
        assert_eq!(parse_seconds(".5"), Ok(0.5));
        assert_eq!(parse_seconds("-0"), Ok(-0.0));
    }

    #[test]
    fn seconds_reject_whitespace_infinity_and_overflowing_numbers() {
        for bad in [" 3", "3 ", "Infinity", "-inf", "NaN", "1e999", "-1e-9", "1,5", "0x10", "3s"] {
            assert!(parse_seconds(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn seconds_accept_the_largest_finite_number() {
        assert_eq!(parse_seconds("1.7976931348623157e308"), Ok(f64::MAX));
    }

    #[test]
    fn the_seconds_error_message_says_what_is_expected() {
        assert_eq!(parse_seconds("x"), Err("expected a number of seconds, zero or more".to_owned()));
    }

    fn parse_cli(arguments: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("openskydrive").chain(arguments.iter().copied()))
    }

    #[test]
    fn start_shows_the_cursor_unless_told_not_to() {
        let Ok(Cli { command: Some(CliCommand::Start(options)), .. }) = parse_cli(&["start"]) else {
            panic!("start should parse");
        };
        assert!(!options.no_cursor);
        let Ok(Cli { command: Some(CliCommand::Start(options)), .. }) = parse_cli(&["start", "--no-cursor"])
        else {
            panic!("start --no-cursor should parse");
        };
        assert!(options.no_cursor);
    }

    #[test]
    fn no_subcommand_is_allowed_and_means_open_like_an_app() {
        assert!(matches!(parse_cli(&[]), Ok(Cli { command: None, .. })));
        assert!(matches!(parse_cli(&["setup"]), Ok(Cli { command: Some(CliCommand::Setup), .. })));
    }

    #[test]
    fn global_flags_work_with_no_subcommand() {
        let parsed = parse_cli(&["--working-dir", "/work", "--launch-id", "abc"]);
        let Ok(Cli { command: None, working_dir, launch_id, .. }) = parsed else {
            panic!("global flags alone should parse");
        };
        assert_eq!(working_dir.as_deref(), Some(std::path::Path::new("/work")));
        assert_eq!(launch_id.as_deref(), Some("abc"));
    }

    #[test]
    fn an_unknown_subcommand_is_still_an_error() {
        assert!(parse_cli(&["bogus"]).is_err());
        assert!(parse_cli(&["setup", "extra"]).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_default_start_options_match_a_bare_start() {
        let Ok(Cli { command: Some(CliCommand::Start(start)), .. }) = parse_cli(&["start"]) else {
            panic!("start should parse");
        };
        assert_eq!(format!("{:?}", default_open_options(false).start), format!("{start:?}"));
        assert!(default_open_options(true).ask_for_key);
        assert!(!default_open_options(false).after_setup);
    }

    #[test]
    fn start_looks_for_a_newer_version_unless_told_not_to() {
        let Ok(Cli { command: Some(CliCommand::Start(options)), .. }) = parse_cli(&["start"]) else {
            panic!("start should parse");
        };
        assert!(!options.no_update_check);
        let Ok(Cli { command: Some(CliCommand::Start(options)), .. }) =
            parse_cli(&["start", "--no-update-check"])
        else {
            panic!("start --no-update-check should parse");
        };
        assert!(options.no_update_check);
    }

    #[test]
    fn the_wake_word_is_off_unless_asked_for() {
        let Ok(Cli { command: Some(CliCommand::Start(options)), .. }) = parse_cli(&["start"]) else {
            panic!("start should parse");
        };
        assert!(!options.wake_word);
        assert_eq!(options.wake_phrase, "hey sky");
        let parsed = parse_cli(&["start", "--wake-word", "--wake-phrase", "hello computer"]);
        let Ok(Cli { command: Some(CliCommand::Start(options)), .. }) = parsed else {
            panic!("--wake-word with a phrase should parse");
        };
        assert!(options.wake_word);
        assert_eq!(options.wake_phrase, "hello computer");
    }

    #[test]
    fn the_talk_key_is_off_unless_asked_for_and_needs_the_wake_word() {
        let Ok(Cli { command: Some(CliCommand::Start(options)), .. }) = parse_cli(&["start", "--wake-word"])
        else {
            panic!("--wake-word should parse");
        };
        assert!(!options.talk_key);
        let Ok(Cli { command: Some(CliCommand::Start(options)), .. }) =
            parse_cli(&["start", "--wake-word", "--talk-key"])
        else {
            panic!("--talk-key with --wake-word should parse");
        };
        assert!(options.talk_key);
        assert!(parse_cli(&["start", "--talk-key"]).is_err());
    }

    #[test]
    fn the_failure_dialog_takes_its_reason_as_one_argument() {
        let Ok(Cli { command: Some(CliCommand::FailureDialog { reason }), .. }) =
            parse_cli(&["failure-dialog", "the service closed the connection"])
        else {
            panic!("failure-dialog should parse");
        };
        assert_eq!(reason, "the service closed the connection");
        assert!(parse_cli(&["failure-dialog"]).is_err());
        // Passed after `--`, a reason that looks like an option is still the reason.
        let Ok(Cli { command: Some(CliCommand::FailureDialog { reason }), .. }) =
            parse_cli(&["failure-dialog", "--", "--odd reason"])
        else {
            panic!("a reason after -- should parse");
        };
        assert_eq!(reason, "--odd reason");
    }

    #[test]
    fn a_wake_phrase_without_the_wake_word_is_an_error() {
        assert!(parse_cli(&["start", "--wake-phrase", "hello computer"]).is_err());
    }

    #[test]
    fn an_empty_wake_phrase_parses_and_is_left_for_the_run_to_refuse() {
        let parsed = parse_cli(&["start", "--wake-word", "--wake-phrase", ""]);
        let Ok(Cli { command: Some(CliCommand::Start(options)), .. }) = parsed else {
            panic!("an empty phrase should parse");
        };
        assert_eq!(options.wake_phrase, "");
    }

    #[test]
    fn a_very_long_wake_phrase_parses_unchanged() {
        let phrase = "word ".repeat(10_000);
        let parsed = parse_cli(&["start", "--wake-word", "--wake-phrase", &phrase]);
        let Ok(Cli { command: Some(CliCommand::Start(options)), .. }) = parsed else {
            panic!("a long phrase should parse");
        };
        assert_eq!(options.wake_phrase, phrase);
    }

    #[test]
    fn the_wake_word_with_no_audio_parses_and_is_left_for_the_run_to_refuse() {
        let parsed = parse_cli(&["start", "--wake-word", "--no-audio"]);
        let Ok(Cli { command: Some(CliCommand::Start(options)), .. }) = parsed else {
            panic!("the flags should parse");
        };
        assert!(options.wake_word && options.no_audio);
    }

    #[test]
    fn the_wake_phrase_may_come_before_the_wake_word_and_use_an_equals_sign() {
        let parsed = parse_cli(&["start", "--wake-phrase=hello computer", "--wake-word"]);
        let Ok(Cli { command: Some(CliCommand::Start(options)), .. }) = parsed else {
            panic!("order should not matter");
        };
        assert_eq!(options.wake_phrase, "hello computer");
    }

    #[test]
    fn the_wake_word_flag_takes_no_value_and_the_phrase_needs_one() {
        assert!(parse_cli(&["start", "--wake-word=yes"]).is_err());
        assert!(parse_cli(&["start", "--wake-word", "--wake-phrase"]).is_err());
    }

    #[test]
    fn the_update_check_flag_takes_no_value() {
        assert!(parse_cli(&["start", "--no-update-check=yes"]).is_err());
        assert!(parse_cli(&["start", "--no-update-check", "yes"]).is_err());
    }

    #[test]
    fn the_cursor_flag_takes_no_value() {
        assert!(parse_cli(&["start", "--no-cursor=yes"]).is_err());
    }

    #[test]
    fn cursor_demo_parses_with_and_without_a_snapshot_folder() {
        assert!(matches!(
            parse_cli(&["cursor-demo"]),
            Ok(Cli { command: Some(CliCommand::CursorDemo { snapshots: None, tour: false, .. }), .. })
        ));
        let parsed = parse_cli(&["cursor-demo", "--snapshots", "out/pngs"]);
        assert!(matches!(
            parsed,
            Ok(Cli { command: Some(CliCommand::CursorDemo { snapshots: Some(ref folder), .. }), .. })
                if folder == std::path::Path::new("out/pngs")
        ));
    }

    #[test]
    fn cursor_demo_needs_a_folder_after_snapshots_and_rejects_unknown_flags() {
        assert!(parse_cli(&["cursor-demo", "--snapshots"]).is_err());
        assert!(parse_cli(&["cursor-demo", "--no-cursor"]).is_err());
    }

    #[test]
    fn cursor_demo_takes_a_tour_with_frames_or_an_idle_time() {
        assert!(matches!(
            parse_cli(&["cursor-demo", "--tour", "--frames", "out/frames"]),
            Ok(Cli {
                command: Some(CliCommand::CursorDemo { tour: true, frames: Some(_), idle: None, .. }),
                ..
            })
        ));
        assert!(matches!(
            parse_cli(&["cursor-demo", "--idle", "30"]),
            Ok(Cli { command: Some(CliCommand::CursorDemo { tour: false, idle: Some(30), .. }), .. })
        ));
        // Frames are only recorded on the tour, and a tour is not an idle wait.
        assert!(parse_cli(&["cursor-demo", "--frames", "out"]).is_err());
        assert!(parse_cli(&["cursor-demo", "--tour", "--idle", "5"]).is_err());
        assert!(parse_cli(&["cursor-demo", "--idle", "soon"]).is_err());
    }

    #[test]
    fn cursor_demo_idle_accepts_zero_and_rejects_negative_or_missing_values() {
        assert!(matches!(
            parse_cli(&["cursor-demo", "--idle", "0"]),
            Ok(Cli { command: Some(CliCommand::CursorDemo { idle: Some(0), tour: false, .. }), .. })
        ));
        assert!(parse_cli(&["cursor-demo", "--idle", "-5"]).is_err());
        assert!(parse_cli(&["cursor-demo", "--idle"]).is_err());
        assert!(parse_cli(&["cursor-demo", "--idle", "1.5"]).is_err());
    }

    #[test]
    fn cursor_demo_snapshots_and_tour_can_be_combined() {
        assert!(matches!(
            parse_cli(&["cursor-demo", "--snapshots", "out/pngs", "--tour"]),
            Ok(Cli {
                command: Some(CliCommand::CursorDemo {
                    snapshots: Some(_),
                    tour: true,
                    frames: None,
                    idle: None
                }),
                ..
            })
        ));
    }

    #[test]
    fn cursor_demo_frames_needs_a_value_and_a_tour() {
        assert!(parse_cli(&["cursor-demo", "--tour", "--frames"]).is_err());
        assert!(parse_cli(&["cursor-demo", "--frames"]).is_err());
        assert!(parse_cli(&["cursor-demo", "--frames", "out", "--idle", "3"]).is_err());
    }

    #[test]
    fn provider_flag_resolves_gemini_and_openai_defaults() {
        let Ok(Cli { command: Some(CliCommand::Start(openai)), .. }) = parse_cli(&["start"]) else {
            panic!("default start should parse");
        };
        assert_eq!(openai.provider(), osd_engine::provider::Provider::OpenAi);
        assert_eq!(openai.resolved_model(), "gpt-realtime-2.1");
        assert_eq!(openai.resolved_voice(), "marin");
        assert_eq!(openai.resolved_locator_model(), "gpt-6-luna");
        assert_eq!(openai.resolved_keychain_service(), "openskydrive.openai");

        let Ok(Cli { command: Some(CliCommand::Start(gemini)), .. }) =
            parse_cli(&["start", "--provider", "gemini"])
        else {
            panic!("gemini start should parse");
        };
        assert_eq!(gemini.provider(), osd_engine::provider::Provider::Gemini);
        assert_eq!(gemini.resolved_model(), "gemini-4-live");
        assert_eq!(gemini.resolved_voice(), "Puck");
        assert_eq!(gemini.resolved_locator_model(), "gemini-3-flash-preview");
        assert_eq!(gemini.resolved_lesson_model(), "gemini-3-flash-preview");
        assert_eq!(gemini.resolved_keychain_service(), "openskydrive.gemini");
        assert!(parse_cli(&["start", "--provider", "unknown"]).is_err());
    }

    #[test]
    fn language_flag_accepts_codes_names_and_auto() {
        let Ok(Cli { command: Some(CliCommand::Start(opts)), .. }) =
            parse_cli(&["start", "--language", "fr"])
        else {
            panic!("language flag should parse");
        };
        assert_eq!(opts.language, Some(osd_engine::language::Language::French));
        let Ok(Cli { command: Some(CliCommand::Start(auto_opts)), .. }) =
            parse_cli(&["start", "--language", "auto"])
        else {
            panic!("auto language should parse");
        };
        assert_eq!(auto_opts.language, Some(osd_engine::language::Language::Auto));
        assert!(parse_cli(&["start", "--language", "klingon"]).is_err());
    }

    #[test]
    fn displays_subcommand_and_display_flags_parse() {
        assert!(matches!(parse_cli(&["displays"]), Ok(Cli { command: Some(CliCommand::Displays), .. })));
        let Ok(Cli { command: Some(CliCommand::Start(opts)), .. }) = parse_cli(&["start", "--display", "2"])
        else {
            panic!("start --display should parse");
        };
        assert_eq!(opts.display.as_deref(), Some("2"));
        let Ok(Cli { command: Some(CliCommand::Capture { display, .. }), .. }) =
            parse_cli(&["capture", "out.jpg", "--display", "main"])
        else {
            panic!("capture --display should parse");
        };
        assert_eq!(display.as_deref(), Some("main"));
    }

    #[test]
    fn config_subcommand_observe_only_and_protect_app_parse_and_merge() {
        assert!(matches!(
            parse_cli(&["config"]),
            Ok(Cli { command: Some(CliCommand::Config { action: None }), .. })
        ));
        assert!(matches!(
            parse_cli(&["config", "path"]),
            Ok(Cli { command: Some(CliCommand::Config { action: Some(ConfigAction::Path) }), .. })
        ));
        assert!(matches!(
            parse_cli(&["config", "init", "--force"]),
            Ok(Cli {
                command: Some(CliCommand::Config { action: Some(ConfigAction::Init { force: true }) }),
                ..
            })
        ));
        assert!(matches!(
            parse_cli(&["config", "validate"]),
            Ok(Cli { command: Some(CliCommand::Config { action: Some(ConfigAction::Validate) }), .. })
        ));

        let Ok(Cli { command: Some(CliCommand::Start(mut opts)), .. }) = parse_cli(&[
            "start",
            "--provider",
            "openai",
            "--observe-only",
            "--protect-app",
            "com.mybank.mac",
        ]) else {
            panic!("start flags should parse");
        };
        assert!(opts.observe_only);
        assert_eq!(opts.protect_app, vec!["com.mybank.mac"]);
        assert!(parse_cli(&["start", "--protect-app", "com."]).is_err());

        // Explicit CLI `--provider openai` wins over config `gemini`, while unspecified config
        // fields (`language`, `display`, `protected_apps`) are inherited.
        let cfg = config::parse(
            r#"{"provider":"gemini","language":"fr","display":"2","protected_apps":["org.acme.hr"]}"#,
        )
        .expect("valid config");
        opts.apply_config(&cfg, |id| matches!(id, "provider" | "observe_only"));
        assert_eq!(opts.provider(), osd_engine::provider::Provider::OpenAi);
        assert_eq!(opts.language, Some(osd_engine::language::Language::French));
        assert_eq!(opts.display.as_deref(), Some("2"));
        assert_eq!(opts.protect_app, vec!["com.mybank.mac", "org.acme.hr"]);
    }
}
