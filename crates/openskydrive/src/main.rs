//! OpenSkyDrive: voice-first computer control for macOS.

#[cfg(target_os = "macos")]
mod audio_check;
#[cfg(target_os = "macos")]
mod batch;
#[cfg(target_os = "macos")]
mod cursor_demo;
#[cfg(target_os = "macos")]
mod doctor;
#[cfg(target_os = "macos")]
mod gate;
#[cfg(target_os = "macos")]
mod live;
#[cfg(target_os = "macos")]
mod runner;
#[cfg(target_os = "macos")]
mod session_log;
#[cfg(target_os = "macos")]
mod status_item;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "openskydrive", version, about)]
struct Cli {
    #[command(subcommand)]
    command: CliCommand,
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
    /// Take one picture of the screen and write it as a JPEG.
    Capture {
        /// Where to write the picture.
        path: std::path::PathBuf,
        /// Largest picture width in pixels.
        #[arg(long, default_value_t = 1280)]
        max_width: u32,
    },
    /// Start a live voice session with the model.
    Start(StartOptions),
    /// Play a short test sound and report how well echo cancellation works here.
    AudioCheck,
    /// Show the agent cursor in every mood. Nothing is clicked or typed.
    CursorDemo {
        /// Also write one PNG of the overlay per mood into this folder.
        #[arg(long)]
        snapshots: Option<std::path::PathBuf>,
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

/// Options for the `start` subcommand.
#[derive(Debug, clap::Args)]
struct StartOptions {
    /// The realtime model to talk to.
    #[arg(long, default_value = "gpt-realtime-2.1")]
    model: String,
    /// The voice the model speaks with.
    #[arg(long, default_value = "marin")]
    voice: String,
    /// Largest width in pixels of the pictures sent to the model.
    #[arg(long, default_value_t = 1280)]
    picture_width: u32,
    /// Keychain service that holds the OpenAI API key, used when OPENAI_API_KEY is not set.
    #[arg(long, default_value = "openskydrive.openai")]
    keychain_service: String,
    /// Keychain account that holds the OpenAI API key.
    #[arg(long, default_value = "default")]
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
    /// cannot aim at by itself. It must accept a reasoning effort. An empty name turns
    /// `find` off.
    #[arg(long, default_value = "gpt-6-luna")]
    locator_model: String,
    /// Do not show the assistant's cursor, the wing that moves where it acts and shows whether
    /// it is listening, thinking or speaking. It can be turned back on from the menu bar.
    #[arg(long)]
    no_cursor: bool,
    /// Do not ask GitHub at start whether a newer version exists.
    #[arg(long)]
    no_update_check: bool,
    /// Do not use echo cancellation. The microphone is then muted while the assistant speaks.
    #[arg(long)]
    no_echo_cancellation: bool,
    /// Exit once the model finishes a reply without asking to act.
    #[arg(long)]
    exit_when_idle: bool,
    /// Seconds to keep the overlay on screen before exiting with --exit-when-idle.
    #[arg(long, default_value_t = 2.0, value_parser = parse_seconds)]
    linger: f64,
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
    tracing_subscriber::fmt().with_writer(std::io::stderr).init();
    let cli = Cli::parse();
    // Paths are resolved by hand and the process stays in `/`. Moving the whole process into
    // the caller's folder would make every system library that asks for the current folder
    // wait on a privacy prompt when that folder is protected (Documents, Desktop, ...).
    let base = cli.working_dir.as_deref();
    match cli.command {
        CliCommand::Doctor { request } => doctor::report(request),
        CliCommand::Inspect => {
            print_stdout(&runner::inspect_text(runner::default_geometry(None))?);
            Ok(())
        }
        CliCommand::Capture { path, max_width } => capture_once(&resolve(base, &path), max_width),
        CliCommand::Start(options) => live::run(options),
        CliCommand::Logs { path, list } => show_logs(path, list),
        CliCommand::AudioCheck => audio_check::run(),
        CliCommand::CursorDemo { snapshots } => {
            cursor_demo::run(snapshots.map(|folder| resolve(base, &folder)))
        }
        CliCommand::Run(mut options) => {
            options.snapshot = options.snapshot.map(|path| resolve(base, &path));
            runner::run(options)
        }
    }
}

/// Writes `text` to standard output. A closed pipe is not an error worth reporting.
#[cfg(target_os = "macos")]
fn print_stdout(text: &str) {
    use std::io::Write;
    let _ = std::io::stdout().lock().write_all(text.as_bytes());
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
fn capture_once(path: &std::path::Path, max_width: u32) -> anyhow::Result<()> {
    use anyhow::Context;
    let frame =
        osd_capture::macos::ScreenCapturer::new(max_width, batch::is_hidden_from_pictures)?.capture()?;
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
        let Ok(Cli { command: CliCommand::Start(options), .. }) = parse_cli(&["start"]) else {
            panic!("start should parse");
        };
        assert!(!options.no_cursor);
        let Ok(Cli { command: CliCommand::Start(options), .. }) = parse_cli(&["start", "--no-cursor"]) else {
            panic!("start --no-cursor should parse");
        };
        assert!(options.no_cursor);
    }

    #[test]
    fn start_looks_for_a_newer_version_unless_told_not_to() {
        let Ok(Cli { command: CliCommand::Start(options), .. }) = parse_cli(&["start"]) else {
            panic!("start should parse");
        };
        assert!(!options.no_update_check);
        let Ok(Cli { command: CliCommand::Start(options), .. }) = parse_cli(&["start", "--no-update-check"])
        else {
            panic!("start --no-update-check should parse");
        };
        assert!(options.no_update_check);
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
            Ok(Cli { command: CliCommand::CursorDemo { snapshots: None }, .. })
        ));
        let parsed = parse_cli(&["cursor-demo", "--snapshots", "out/pngs"]);
        assert!(matches!(
            parsed,
            Ok(Cli { command: CliCommand::CursorDemo { snapshots: Some(ref folder) }, .. })
                if folder == std::path::Path::new("out/pngs")
        ));
    }

    #[test]
    fn cursor_demo_needs_a_folder_after_snapshots_and_rejects_unknown_flags() {
        assert!(parse_cli(&["cursor-demo", "--snapshots"]).is_err());
        assert!(parse_cli(&["cursor-demo", "--no-cursor"]).is_err());
    }
}
