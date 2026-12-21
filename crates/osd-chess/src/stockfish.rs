//! A local Stockfish, started once and asked for moves over its standard input and output.
//!
//! Stockfish is a separate program the person installs (`brew install stockfish`); it is
//! never shipped with the app. It ends by itself when its input closes, so it does not
//! outlive the app even when the app exits without dropping it.

use crate::uci::{self, Analysis, Score};
use crate::{ChessError, Engine, Position};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Where Homebrew and other installers put the program, looked at before `PATH`, which is
/// short for an app started from Finder.
const KNOWN_PLACES: [&str; 3] =
    ["/opt/homebrew/bin/stockfish", "/usr/local/bin/stockfish", "/usr/bin/stockfish"];
/// Longest wait for the engine to answer `uci` or `isready`.
const HANDSHAKE_TIME: Duration = Duration::from_secs(10);
/// Time allowed past the search time for the engine to give its move.
const ANSWER_GRACE: Duration = Duration::from_secs(5);
/// How often a running search checks whether it should stop.
const STOP_POLL: Duration = Duration::from_millis(50);
/// After `quit`, how long the engine has to end before it is killed.
const QUIT_GRACE: Duration = Duration::from_millis(300);
/// The longest line kept from the engine; its lines are short.
const MAX_LINE: u64 = 64 * 1024;
/// Memory for the engine's table of positions, in MiB.
const HASH_MIB: u32 = 64;
/// The most threads it searches with.
const MAX_THREADS: usize = 4;

/// The Stockfish program on this Mac, if there is one.
pub fn find() -> Option<PathBuf> {
    let on_path = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).map(|folder| folder.join("stockfish")).collect::<Vec<_>>())
        .unwrap_or_default();
    KNOWN_PLACES.iter().map(PathBuf::from).chain(on_path).find(|place| place.is_absolute() && place.is_file())
}

/// A running Stockfish.
pub struct Stockfish {
    child: Child,
    input: ChildStdin,
    lines: Receiver<String>,
}

impl Stockfish {
    /// Starts the program at `path` and waits until it is ready, or until `should_stop`
    /// turns true.
    ///
    /// # Errors
    /// Returns an error when it cannot be started, does not answer as a chess engine, or
    /// was stopped before it was ready.
    pub fn start(path: &Path, should_stop: &dyn Fn() -> bool) -> Result<Self, ChessError> {
        let mut child = Command::new(path)
            // It needs nothing from the app's environment.
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| ChessError::Start(error.to_string()))?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ChessError::Start("its input and output could not be opened".to_owned()));
        };
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(output);
            loop {
                let mut line = String::new();
                match reader.by_ref().take(MAX_LINE).read_line(&mut line) {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {
                        if sender.send(line.trim_end().to_owned()).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        let mut engine = Self { child, input, lines };
        engine.handshake(should_stop)?;
        Ok(engine)
    }

    /// Sets one of the engine's options, such as `Skill Level`, and waits until it is ready.
    /// Only for values the app chooses itself: the text goes to the engine as it is.
    ///
    /// # Errors
    /// Returns an error when the engine does not answer.
    pub fn set_option(&mut self, name: &str, value: &str) -> Result<(), ChessError> {
        self.send(&format!("setoption name {name} value {value}"))?;
        self.send("isready")?;
        self.wait_for("readyok", &|| false)
    }

    fn handshake(&mut self, should_stop: &dyn Fn() -> bool) -> Result<(), ChessError> {
        self.send("uci")?;
        self.wait_for("uciok", should_stop)?;
        let threads =
            std::thread::available_parallelism().map_or(1, |count| (count.get() / 2).clamp(1, MAX_THREADS));
        self.send(&format!("setoption name Threads value {threads}"))?;
        self.send(&format!("setoption name Hash value {HASH_MIB}"))?;
        self.send("isready")?;
        self.wait_for("readyok", should_stop)
    }

    fn send(&mut self, command: &str) -> Result<(), ChessError> {
        writeln!(self.input, "{command}")
            .and_then(|()| self.input.flush())
            .map_err(|error| ChessError::Broken(error.to_string()))
    }

    /// Waits for the line `word`, checking `should_stop` as a search does.
    fn wait_for(&self, word: &str, should_stop: &dyn Fn() -> bool) -> Result<(), ChessError> {
        let deadline = Instant::now() + HANDSHAKE_TIME;
        loop {
            match self.lines.recv_timeout(STOP_POLL) {
                Ok(line) if line == word => return Ok(()),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(ChessError::Start("it ended before it was ready".to_owned()));
                }
            }
            // Checked after every line too: a program that keeps printing must not hold the
            // worker forever.
            if should_stop() {
                return Err(ChessError::Stopped);
            }
            if Instant::now() >= deadline {
                return Err(ChessError::Start(format!("it did not answer `{word}` in time")));
            }
        }
    }
}

impl Engine for Stockfish {
    fn analyse(
        &mut self,
        position: &Position,
        think: Duration,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<Analysis, ChessError> {
        // Lines left from an earlier, cut-off search are not about this position.
        while self.lines.try_recv().is_ok() {}
        let board = &position.board;
        self.send(&uci::position_command(position))?;
        self.send(&uci::go_command(think))?;
        let deadline = Instant::now() + think + ANSWER_GRACE;
        let (mut depth, mut score, mut line): (u32, Option<Score>, Vec<String>) = (0, None, Vec::new());
        let mut is_stop_sent = false;
        loop {
            match self.lines.recv_timeout(STOP_POLL) {
                Ok(text) => {
                    if let Some(info) = uci::parse_info(&text) {
                        depth = info.depth.unwrap_or(depth);
                        if info.score.is_some() {
                            score = info.score;
                        }
                        if !info.line.is_empty() {
                            line = info.line;
                        }
                    } else if let Some(best) = uci::parse_bestmove(&text) {
                        if is_stop_sent {
                            return Err(ChessError::Stopped);
                        }
                        let best = best.ok_or_else(|| ChessError::Broken("it found no move".to_owned()))?;
                        let best = crate::notation::parse_move(board, &best).map_err(|_| {
                            ChessError::Broken(format!("it answered a move that is not legal: {best}"))
                        })?;
                        // The line must start with the move given, or it is about another one.
                        if line.first().is_none_or(|first| *first != best.to_string()) {
                            line = vec![best.to_string()];
                        }
                        return Ok(Analysis { best, score, depth, line });
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return Err(ChessError::Broken("it ended".to_owned())),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if !is_stop_sent && should_stop() {
                self.send("stop")?;
                is_stop_sent = true;
            }
            if Instant::now() >= deadline {
                return Err(ChessError::Timeout);
            }
        }
    }
}

impl Drop for Stockfish {
    fn drop(&mut self) {
        let _ = self.send("quit");
        let deadline = Instant::now() + QUIT_GRACE;
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
