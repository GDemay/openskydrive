//! OpenSkyDrive: voice-first computer control for macOS.

#[cfg(target_os = "macos")]
mod batch;
#[cfg(target_os = "macos")]
mod doctor;
#[cfg(target_os = "macos")]
mod live;
#[cfg(target_os = "macos")]
mod runner;
#[cfg(target_os = "macos")]
mod session_log;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "openskydrive", version, about)]
struct Cli {
    #[command(subcommand)]
    command: CliCommand,
    /// Set by `scripts/osd`: the directory relative paths are resolved against. An app started
    /// through Launch Services otherwise runs in `/`.
    #[arg(long, global = true, hide = true)]
    working_dir: Option<std::path::PathBuf>,
    /// Set by `scripts/osd`: a token that lets the script find this exact process again.
    #[arg(long, global = true, hide = true)]
    launch_id: Option<String>,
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
    if let Some(directory) = &cli.working_dir {
        use anyhow::Context;
        std::env::set_current_dir(directory)
            .with_context(|| format!("could not use {} as the working directory", directory.display()))?;
    }
    match cli.command {
        CliCommand::Doctor { request } => doctor::report(request),
        CliCommand::Inspect => {
            print_stdout(&runner::inspect_text(runner::default_geometry(None))?);
            Ok(())
        }
        CliCommand::Capture { path, max_width } => capture_once(&path, max_width),
        CliCommand::Start(options) => live::run(options),
        CliCommand::Logs { path, list } => show_logs(path, list),
        CliCommand::Run(options) => runner::run(options),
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
    let frame = osd_capture::macos::ScreenCapturer::new(max_width, batch::is_protected_bundle)?.capture()?;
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
    fn seconds_must_be_finite_and_not_negative() {
        assert_eq!(parse_seconds("2.5"), Ok(2.5));
        assert_eq!(parse_seconds("0"), Ok(0.0));
        for bad in ["nan", "inf", "-1", "soon", ""] {
            assert!(parse_seconds(bad).is_err(), "{bad}");
        }
    }
}
