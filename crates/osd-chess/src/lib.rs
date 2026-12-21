//! A chess tool for OpenSkyDrive: given the moves of a game, a local Stockfish says the best
//! move and how to play it on a named board.
//!
//! The tool is always offered. Stockfish is looked for at its first use, and when it is not
//! installed the tool says so and the model chooses moves itself. The position is rebuilt
//! here from the moves the model read, so a misread move list is caught and named before
//! any engine sees it.

/// The piece kinds, as a promotion names them.
pub use cozy_chess::{Move, Piece, Square};
pub mod board_finder;
pub mod board_watch;
pub mod notation;
pub mod stockfish;
pub mod uci;

use cozy_chess::{Board, Color, GameStatus};
use notation::MoveError;
use serde_json::{Value, json};
use std::fmt;
use std::time::{Duration, Instant};
use uci::{Analysis, Score};

/// The name the model calls the tool by.
pub const TOOL_NAME: &str = "chess_move";
/// Search time when the model gives none.
/// Half a second searches about 18 moves deep: far stronger than the computers and bots
/// the assistant plays, and quick enough not to slow the game.
const DEFAULT_THINK: Duration = Duration::from_millis(500);
/// How long Stockfish thinks in a fast game, where the clock matters more than depth.
const BULLET_THINK: Duration = Duration::from_millis(200);
/// The board name when the model gives none.
const DEFAULT_BOARD: &str = "board";
/// Longest grid name, as `grid` allows.
const MAX_BOARD_CHARS: usize = 16;
/// Shortest and longest search the model may ask for, in seconds.
const THINK_RANGE: (f64, f64) = (0.2, 5.0);
/// Longest move list read, in characters: a long game is about 2,000.
const MAX_MOVES_TEXT: usize = 10_000;
/// The most moves read: a game this long is not real.
const MAX_MOVES: usize = 1_000;
/// Longest FEN read.
const MAX_FEN_CHARS: usize = 120;
/// The most legal moves listed when a move cannot be played.
const MAX_LISTED_MOVES: usize = 40;
/// Moves of the expected line shown after the best one.
const SHOWN_LINE: usize = 4;
/// Below this many hundredths of a pawn either way, the position is called about equal.
const EQUAL_CENTIPAWNS: u32 = 30;
/// After Stockfish failed to start, how long calls answer at once instead of trying again.
const START_RETRY_WAIT: Duration = Duration::from_secs(30);

/// Who the engine may be used against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Opponents {
    /// Computers and bots, puzzles and reviews, never a person: the default, since engine
    /// help against a person is cheating unless they know.
    #[default]
    ComputersOnly,
    /// Also a person who knows and agreed (a friend, on a stream), for one session the
    /// person turned it on for; never rated, arena or tournament games, or strangers. The
    /// model says aloud that Stockfish helps and offers to write it in the game chat.
    Anyone,
}

/// Where the engine may be used, for each choice of opponents.
const COMPUTERS_ONLY_RULE: &str = "Use it only in a game against a computer or a bot, in a puzzle, or to review a finished game, never in a game against a person: that is cheating. When a game is against a person, say so and play without it.";
const ANYONE_RULE: &str = "The person has also allowed it in games against a person who knows and agreed, such as a friend they challenged, for this session only. Use it there only when the person has said the opponent knows; if they have not, ask first. Never use it in a rated, arena or tournament game, or against a stranger.";

/// How to play with the tool, whoever the opponent is.
const HOW_TO_PLAY: &str = "To play a game, call `chess_move` with the side you play, `play: true` and `moves`: \"\" for a new game, else the moves so far. It finds the board on the screen, plays the best move, and keeps playing: after each reply it sees on the board it plays the next move by itself, until the game ends or something needs you, and then its result says what. To carry on after that, call it again without `moves`: it remembers the game. Pass `moves` only for a new game or when it asks you to (it could not read a reply). For a bullet or other fast game add `speed: \"bullet\"`. Do not speak between calls in a game, and never stop to wait for the opponent: call again. Do not measure the board or set a grid yourself; only if it says no board was found, set one with `grid board ...` (`flipped` when you play black) and call again. If it says a move is not legal, read the move list again and pass it. If it says Stockfish is not installed, choose your moves yourself, carefully: before each move, check what every piece attacks and what your move leaves undefended.";

/// Told to the model once, with the other instructions.
pub fn instructions_note(opponents: Opponents) -> String {
    let rule = match opponents {
        Opponents::ComputersOnly => COMPUTERS_ONLY_RULE,
        Opponents::Anyone => ANYONE_RULE,
    };
    format!(
        "\n\n# Chess\nWhen you play chess, use `chess_move` for every move of yours. {rule} {HOW_TO_PLAY}"
    )
}

/// Added to a move when the position has come up three times: a draw can be claimed.
const REPEATED_NOTE: &str = " This position has now come up three times: the game is drawn by repetition if the site ends it, or if you claim the draw.";

/// Told to the model when Stockfish is not on this Mac.
pub const NOT_INSTALLED: &str = "Stockfish is not installed on this Mac (it installs with `brew install stockfish`), so this tool cannot help now. Choose your moves yourself, carefully: before each move, check what every piece attacks and what your move leaves undefended.";

/// Why the engine could not answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChessError {
    /// Stockfish is not installed.
    NotInstalled,
    /// It could not be started, or did not answer as a chess engine.
    Start(String),
    /// It stopped answering properly; it is started again next time.
    Broken(String),
    /// It took too long; it is started again next time.
    Timeout,
    /// The search was stopped because the person spoke or stopped the assistant.
    Stopped,
}

impl fmt::Display for ChessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled => formatter.write_str("Stockfish is not installed"),
            Self::Start(reason) => write!(formatter, "Stockfish could not be started: {reason}"),
            Self::Broken(reason) => write!(formatter, "Stockfish failed: {reason}"),
            Self::Timeout => formatter.write_str("Stockfish took too long to answer"),
            Self::Stopped => formatter.write_str("the search was stopped"),
        }
    }
}

impl std::error::Error for ChessError {}

/// Something that finds the best move in a position: Stockfish, or a stand-in in tests.
pub trait Engine {
    /// Searches `position` for about `think`, ending early when `should_stop` turns true.
    ///
    /// # Errors
    /// Returns why no move was found.
    fn analyse(
        &mut self,
        position: &Position,
        think: Duration,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<Analysis, ChessError>;
}

/// A game: where it started, the moves since, and the position they lead to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    /// The position the game started from.
    pub start: Board,
    /// Every move since, in the usual form.
    pub moves: Vec<Move>,
    /// The position now.
    pub board: Board,
}

impl Position {
    /// The game from `start` after `moves`.
    ///
    /// # Errors
    /// Returns the index of the first move that cannot be played, and why.
    pub fn new(start: Board, moves: Vec<Move>) -> Result<Self, (usize, MoveError)> {
        let mut board = start.clone();
        for (index, mv) in moves.iter().enumerate() {
            notation::play(&mut board, *mv).map_err(|error| (index, error))?;
        }
        Ok(Self { start, moves, board })
    }

    /// How many times the position now has come up in the game, this time included.
    fn repetitions(&self) -> usize {
        let mut board = self.start.clone();
        let mut count = usize::from(board.same_position(&self.board));
        for mv in &self.moves {
            if notation::play(&mut board, *mv).is_err() {
                break;
            }
            count += usize::from(board.same_position(&self.board));
        }
        count
    }
}

/// Starts an engine when the tool is first used; the start ends early when the function
/// it is given turns true.
pub type Starter = Box<dyn FnMut(&dyn Fn() -> bool) -> Result<Box<dyn Engine + Send>, ChessError> + Send>;

/// The tool: answers calls, starting the engine at the first one and again after a failure.
pub struct ChessTool {
    engine: Option<Box<dyn Engine + Send>>,
    starter: Starter,
    /// When the engine last failed to start, and why: calls answer at once for a while
    /// instead of making the person wait for every move.
    failed_start: Option<(Instant, String)>,
    retry_wait: Duration,
    /// The game being played with `play`, as far as the tool has seen it: a call without
    /// `moves` carries on from here.
    game: Option<Game>,
}

/// The game a tool is playing: where it stands, and how it was asked to play.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Game {
    position: Position,
    playing_as: Color,
    board: String,
    think: Duration,
}

impl ChessTool {
    /// A tool that uses the Stockfish installed on this Mac, if any.
    pub fn with_stockfish() -> Self {
        Self::new(Box::new(|should_stop: &dyn Fn() -> bool| {
            let path = stockfish::find().ok_or(ChessError::NotInstalled)?;
            Ok(Box::new(stockfish::Stockfish::start(&path, should_stop)?) as Box<dyn Engine + Send>)
        }))
    }

    /// A tool that starts its engine with `starter`.
    pub fn new(starter: Starter) -> Self {
        Self { engine: None, starter, failed_start: None, retry_wait: START_RETRY_WAIT, game: None }
    }

    /// Answers one call, whose `arguments` are the model's JSON text, with the report only.
    pub fn answer(&mut self, arguments: &str, should_stop: &dyn Fn() -> bool) -> String {
        self.respond(arguments, should_stop).report
    }

    /// Answers one call: the report, and the move for the app to play when the model asked
    /// for that with `play`.
    pub fn respond(&mut self, arguments: &str, should_stop: &dyn Fn() -> bool) -> Answer {
        match Request::parse(arguments) {
            Ok(request) => self.respond_to(&request, should_stop),
            Err(report) => Answer::report(report),
        }
    }

    /// The next move of the game the tool is playing, to play it on without the model: after
    /// a reply was recorded with [`Self::record`]. None when no game is being played.
    pub fn next_move(&mut self, should_stop: &dyn Fn() -> bool) -> Option<Answer> {
        let game = self.game.as_ref()?;
        let request = Request {
            moves: None,
            fen: None,
            playing_as: game.playing_as,
            think: game.think,
            play: true,
            board: game.board.clone(),
        };
        Some(self.respond_to(&request, should_stop))
    }

    /// Records what happened on the board after `play`: the move itself, once it was made,
    /// and the reply, when one was seen; a reply seen later is recorded with the same
    /// `play`, and the move is then not added again. A game that is over is forgotten.
    pub fn record(&mut self, play: &Play, reply: Option<Move>) {
        let Some(game) = self.game.as_mut() else { return };
        let mut moves = game.position.moves.clone();
        if game.position.board.side_to_move() == game.playing_as {
            moves.push(play.own);
        }
        moves.extend(reply);
        match Position::new(game.position.start.clone(), moves) {
            Ok(position)
                if position.board.status() == GameStatus::Ongoing
                    && !is_insufficient_material(&position.board)
                    && position.repetitions() < 3 =>
            {
                game.position = position;
            }
            _ => self.game = None,
        }
    }

    /// True while the tool is playing a game that is not over.
    pub fn is_playing(&self) -> bool {
        self.game.is_some()
    }

    /// True while the game being played waits for the opponent's reply: a call then first
    /// looks for it on the board.
    pub fn is_awaiting_reply(&self) -> bool {
        self.game.as_ref().is_some_and(|game| game.position.board.side_to_move() != game.playing_as)
    }

    /// True while the game being played as `playing_as` (`white` or `black`) waits for the
    /// opponent's reply.
    pub fn is_awaiting_reply_for(&self, playing_as: &str) -> bool {
        let side = match playing_as.to_ascii_lowercase().as_str() {
            "white" => Color::White,
            "black" => Color::Black,
            _ => return false,
        };
        self.is_awaiting_reply() && self.game.as_ref().is_some_and(|game| game.playing_as == side)
    }

    /// Forgets the game being played, as when the person stops.
    pub fn forget_game(&mut self) {
        self.game = None;
    }

    /// The game's moves so far in standard notation, the last `count` of them.
    pub fn recent_moves(&self, count: usize) -> String {
        let Some(game) = &self.game else { return String::new() };
        let written = written_moves(&game.position.start, &game.position.moves);
        written[written.len().saturating_sub(count)..].join(" ")
    }

    fn respond_to(&mut self, request: &Request, should_stop: &dyn Fn() -> bool) -> Answer {
        // Without `moves` or `fen`, the game the tool is playing carries on, when it is the
        // same side's; with no such game there is nothing to carry on.
        let is_carrying_on = request.moves.is_none() && request.fen.is_none();
        // Moves or a position given start over: an older game is not carried on after it,
        // even when this call fails.
        if !is_carrying_on {
            self.game = None;
        }
        let recorded = match &self.game {
            Some(game) if is_carrying_on && game.playing_as == request.playing_as => {
                Some(game.position.clone())
            }
            _ if is_carrying_on => {
                return Answer::report(
                    "No game of yours is being played by this tool now: pass `moves`, \"\" for a new game."
                        .to_owned(),
                );
            }
            _ => None,
        };
        let position = match recorded {
            Some(position) => position,
            None => match request.position() {
                Ok(position) => position,
                Err(report) => return Answer::report(report),
            },
        };
        let report = self.report_for(request, position, should_stop);
        let Some((position, best)) = report.1 else { return Answer::report(report.0) };
        if !request.play {
            return Answer::report(report.0);
        }
        // A move that ends the game (mate, stalemate, too few pieces left) gets no reply.
        let mut moves = position.moves.clone();
        moves.push(best);
        let is_last_move = Position::new(position.start.clone(), moves.clone()).map_or(true, |after| {
            after.board.status() != GameStatus::Ongoing || is_insufficient_material(&after.board)
        });
        let marked = marked_now(&position);
        let before = position.board.clone();
        self.game = Some(Game {
            position,
            playing_as: request.playing_as,
            board: request.board.clone(),
            think: request.think,
        });
        Answer {
            report: report.0,
            play: Some(Play {
                board: request.board.clone(),
                from: best.from.to_string(),
                to: best.to.to_string(),
                is_reply_expected: !is_last_move,
                is_flipped: request.playing_as == Color::Black,
                before,
                own: best,
                marked,
            }),
        }
    }

    /// The report for a checked request, and the position with the move found, if any.
    fn report_for(
        &mut self,
        request: &Request,
        position: Position,
        should_stop: &dyn Fn() -> bool,
    ) -> (String, Option<(Position, Move)>) {
        if let Some(report) = finished_report(&position) {
            return (report, None);
        }
        let board = &position.board;
        let to_move = board.side_to_move();
        if request.playing_as != to_move {
            let report = format!(
                "It is {}'s turn, not yours ({}): run `wait until changed up to 30000` for the opponent's move, then call again with `moves` including it. If the opponent has moved, the move list you gave is missing it.",
                notation::side_name(to_move),
                notation::side_name(request.playing_as)
            );
            return (report, None);
        }
        if self.engine.is_none() {
            if let Some((at, reason)) = &self.failed_start
                && at.elapsed() < self.retry_wait
            {
                return (format!("{reason}. Choose your move yourself this time."), None);
            }
            match (self.starter)(should_stop) {
                Ok(engine) => {
                    self.engine = Some(engine);
                    self.failed_start = None;
                }
                Err(ChessError::NotInstalled) => return (NOT_INSTALLED.to_owned(), None),
                Err(ChessError::Stopped) => return ("Stopped before Stockfish was ready.".to_owned(), None),
                Err(error) => {
                    self.failed_start = Some((Instant::now(), error.to_string()));
                    return (format!("{error}. Choose your move yourself this time."), None);
                }
            }
        }
        let Some(engine) = self.engine.as_mut() else {
            return (NOT_INSTALLED.to_owned(), None);
        };
        match engine.analyse(&position, request.think, should_stop) {
            Ok(analysis) => {
                let mut report = move_report(board, &analysis, &request.board, request.play);
                if position.repetitions() >= 3 {
                    report.push_str(REPEATED_NOTE);
                }
                let best = analysis.best;
                (report, Some((position, best)))
            }
            Err(error) => {
                // A stopped search leaves the engine ready; anything else starts a new one.
                if error != ChessError::Stopped {
                    self.engine = None;
                }
                (format!("{error}. No move was found; call again, or choose the move yourself."), None)
            }
        }
    }
}

/// What a call gives back: the report for the model and, when it asked for that, the move
/// for the app to play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// What the model is told.
    pub report: String,
    /// The move to play on the board, when the model asked with `play`.
    pub play: Option<Play>,
}

impl Answer {
    fn report(report: String) -> Self {
        Self { report, play: None }
    }
}

/// A move for the app to play on a board named with `grid`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Play {
    /// The grid's name.
    pub board: String,
    /// The square the piece leaves, such as `g1`.
    pub from: String,
    /// The square it goes to, such as `f3`.
    pub to: String,
    /// False when the move ends the game, so no reply will come.
    pub is_reply_expected: bool,
    /// The board is seen from black's side, as when playing black.
    pub is_flipped: bool,
    /// The position the move is played in.
    pub before: Board,
    /// The move.
    pub own: Move,
    /// Squares a site marks before the move (the last move's, a king in check), whose marks
    /// the move clears: not a sign of a reply.
    pub marked: Vec<cozy_chess::Square>,
}

impl Play {
    /// True when `reply`, after the move, ends the game: nothing is left to wait for.
    pub fn is_ended_by(&self, reply: Move) -> bool {
        let mut after = self.before.clone();
        if notation::play(&mut after, self.own).is_err() || notation::play(&mut after, reply).is_err() {
            return false;
        }
        after.status() != GameStatus::Ongoing
    }

    /// The move in standard notation, such as `Nf3`.
    pub fn written(&self) -> String {
        notation::san(&self.before, self.own)
    }

    /// `reply`, the opponent's answer to the move, in standard notation.
    pub fn written_reply(&self, reply: Move) -> String {
        let mut after = self.before.clone();
        match notation::play(&mut after, self.own) {
            Ok(()) => notation::san(&after, reply),
            Err(_) => reply.to_string(),
        }
    }
}

/// The squares a site marks in `position`: the last move's, and a king in check.
fn marked_now(position: &Position) -> Vec<cozy_chess::Square> {
    let Some((last, earlier)) = position.moves.split_last() else {
        let board = &position.board;
        return if board.checkers().is_empty() { Vec::new() } else { vec![board.king(board.side_to_move())] };
    };
    let mut before_last = position.start.clone();
    for mv in earlier {
        if notation::play(&mut before_last, *mv).is_err() {
            return Vec::new();
        }
    }
    board_watch::marked_squares(&before_last, *last, &position.board)
}

/// `moves` from `start` in standard notation; a move that cannot be played ends the list.
fn written_moves(start: &Board, moves: &[Move]) -> Vec<String> {
    let mut board = start.clone();
    let mut written = Vec::with_capacity(moves.len());
    for mv in moves {
        written.push(notation::san(&board, *mv));
        if notation::play(&mut board, *mv).is_err() {
            break;
        }
    }
    written
}

/// The tool's description and arguments, as offered to the model.
pub fn spec(opponents: Opponents) -> (String, Value) {
    let when = match opponents {
        Opponents::ComputersOnly => {
            "Only for games against a computer or a bot, puzzles, and reviewing finished games; never in a game against a person."
        }
        Opponents::Anyone => {
            "For games against a computer or a bot, puzzles and reviews, and, in this session, games against a person who knows and agreed; never in a rated, arena or tournament game, or against a stranger."
        }
    };
    let description = format!(
        "The best chess move from Stockfish, the chess engine on this Mac, and how to play it on the board. {when}"
    );
    let parameters = json!({
        "type": "object",
        "properties": {
            "moves": {
                "type": "string",
                "description": "Every move of the game so far, in order, as the move list shows them (`e4 e5 Nf3 Nc6`, move numbers allowed) or as squares (`e2e4 e7e5`). \"\" for a new game. Leave it out to carry on the game this tool is playing. With `fen`, the moves after that position."
            },
            "speed": {
                "type": "string",
                "enum": ["normal", "bullet"],
                "description": "Optional: `bullet` for a fast game, where Stockfish thinks less so the clock lasts."
            },
            "fen": {
                "type": "string",
                "description": "Optional: the starting position in FEN, for a puzzle or a game that did not start from the usual position."
            },
            "playing_as": { "type": "string", "enum": ["white", "black"], "description": "The side you play." },
            "seconds": {
                "type": "number",
                "minimum": THINK_RANGE.0,
                "maximum": THINK_RANGE.1,
                "description": "Optional: how long Stockfish thinks, half a second by default."
            },
            "play": {
                "type": "boolean",
                "description": "Also play the move on the board named with `grid`, and keep playing after each reply seen on the board until the game ends or something needs you."
            },
            "board": { "type": "string", "description": "Optional: the name given with `grid`, `board` by default." }
        },
        "required": ["playing_as"],
        "additionalProperties": false
    });
    (description, parameters)
}

/// One call's arguments, checked.
#[derive(Debug, Clone, PartialEq)]
struct Request {
    /// None when the call leaves `moves` out, to carry on the recorded game.
    moves: Option<Vec<String>>,
    fen: Option<String>,
    playing_as: Color,
    think: Duration,
    /// Play the move on the board, and wait for the reply, in the same call.
    play: bool,
    /// The grid the board was named with.
    board: String,
}

impl Request {
    fn parse(arguments: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(arguments)
            .map_err(|_| "The arguments are not JSON; give `moves` and `playing_as`.".to_owned())?;
        let moves_text = match value.get("moves") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.as_str()),
            Some(_) => return Err("`moves` must be text, such as \"e4 e5 Nf3\".".to_owned()),
        };
        if moves_text.is_some_and(|text| text.chars().count() > MAX_MOVES_TEXT) {
            return Err("`moves` is too long to be one game.".to_owned());
        }
        let moves = moves_text.map(move_words);
        if moves.as_ref().is_some_and(|moves| moves.len() > MAX_MOVES) {
            return Err("`moves` has too many moves to be one game.".to_owned());
        }
        let fen = match value.get("fen") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if text.trim().is_empty() => None,
            Some(Value::String(text)) if text.chars().count() <= MAX_FEN_CHARS => {
                Some(text.trim().to_owned())
            }
            Some(_) => return Err("`fen` must be one FEN position.".to_owned()),
        };
        let playing_as =
            match value.get("playing_as").and_then(Value::as_str).map(str::to_ascii_lowercase).as_deref() {
                Some("white") => Color::White,
                Some("black") => Color::Black,
                _ => return Err("`playing_as` must be \"white\" or \"black\": the side you play.".to_owned()),
            };
        let default_think = match value.get("speed").and_then(Value::as_str) {
            Some("bullet") => BULLET_THINK,
            _ => DEFAULT_THINK,
        };
        let think = match value.get("seconds") {
            None | Some(Value::Null) => default_think,
            Some(seconds) => {
                let seconds = seconds.as_f64().filter(|seconds| seconds.is_finite()).ok_or_else(|| {
                    format!("`seconds` must be a number from {} to {}.", THINK_RANGE.0, THINK_RANGE.1)
                })?;
                Duration::from_secs_f64(seconds.clamp(THINK_RANGE.0, THINK_RANGE.1))
            }
        };
        let play = match value.get("play") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(play)) => *play,
            Some(_) => return Err("`play` must be true or false.".to_owned()),
        };
        let board = match value.get("board") {
            None | Some(Value::Null) => DEFAULT_BOARD.to_owned(),
            Some(Value::String(name)) if is_board_name(name) => name.clone(),
            Some(_) => {
                return Err("`board` must be the name given with `grid`, such as \"board\".".to_owned());
            }
        };
        Ok(Self { moves, fen, playing_as, think, play, board })
    }

    /// The game after the moves, or a report naming the first one that cannot be played.
    fn position(&self) -> Result<Position, String> {
        let start = match &self.fen {
            None => Board::default(),
            Some(fen) => Board::from_fen(&full_fen(fen), false).map_err(|_| {
                "`fen` is not a valid chess position; check it, or give the moves from the start instead."
                    .to_owned()
            })?,
        };
        let words = self.moves.as_deref().unwrap_or_default();
        let mut board = start.clone();
        let mut moves = Vec::with_capacity(words.len());
        for (index, word) in words.iter().enumerate() {
            let side = board.side_to_move();
            let number = board.fullmove_number();
            let mv = notation::parse_move(&board, word)
                .map_err(|error| move_error_report(&board, index, word, side, number, &error))?;
            notation::play(&mut board, mv)
                .map_err(|error| move_error_report(&board, index, word, side, number, &error))?;
            moves.push(mv);
        }
        Ok(Position { start, moves, board })
    }
}

/// True for a name `grid` accepts: a letter, then letters, digits or `_`.
fn is_board_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters.next().is_some_and(|first| first.is_ascii_alphabetic())
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
        && name.chars().count() <= MAX_BOARD_CHARS
}

/// The moves in a move list, without move numbers or a result: `1. e4 e5 2.Nf3` gives
/// `e4`, `e5`, `Nf3`.
fn move_words(text: &str) -> Vec<String> {
    text.split(|character: char| character.is_whitespace() || character == ',')
        .filter(|word| !matches!(*word, "1-0" | "0-1" | "1/2-1/2" | "½-½" | "*" | "..." | "…"))
        .map(without_move_number)
        // A move number without its dot, as some sites show them (`1 e4 e5 2 Nf3`).
        .filter(|word| !word.is_empty() && !word.bytes().all(|byte| byte.is_ascii_digit()))
        .map(str::to_owned)
        .collect()
}

/// `word` without a leading move number: `12.Nf3` and `12...Nc6` give the move, while
/// `0-0` (castling) stays as it is.
fn without_move_number(word: &str) -> &str {
    let after_digits = word.trim_start_matches(|character: char| character.is_ascii_digit());
    if after_digits.len() == word.len() || !after_digits.starts_with(['.', '…']) {
        return word;
    }
    after_digits.trim_start_matches(['.', '…'])
}

/// Why move `index` (from 0) of the list, `word`, cannot be played in `board`.
fn move_error_report(
    board: &Board,
    index: usize,
    word: &str,
    side: Color,
    number: u16,
    error: &MoveError,
) -> String {
    let why = match error {
        MoveError::Unreadable => "it is not a move".to_owned(),
        MoveError::Illegal => format!("no {} piece can make it there", notation::side_name(side)),
        MoveError::Ambiguous => "two pieces can make it; say which, like `Nbd2`".to_owned(),
        MoveError::MissingPromotion => "say what the pawn becomes, like `e8=Q`".to_owned(),
    };
    let legal: Vec<String> =
        notation::legal_moves(board).into_iter().map(|mv| notation::san(board, mv)).collect();
    let listed: Vec<&str> = legal.iter().take(MAX_LISTED_MOVES).map(String::as_str).collect();
    let more = if legal.len() > listed.len() { " …" } else { "" };
    format!(
        "Move {} in the list (`{word}`, {}'s move {number}) cannot be played: {why}. {}'s legal moves there: {}{more}. You may have misread the move list or the board: read it again.",
        index + 1,
        notation::side_name(side),
        notation::side_name(side),
        listed.join(" ")
    )
}

/// What to say when the game is already over.
fn finished_report(position: &Position) -> Option<String> {
    let board = &position.board;
    match board.status() {
        GameStatus::Won => {
            let winner = notation::side_name(!board.side_to_move());
            return Some(format!("The game is over: checkmate, {winner} won. There is no move to play."));
        }
        GameStatus::Drawn => {
            return Some(
                "The game is over: it is a draw (stalemate or the fifty-move rule). There is no move to play."
                    .to_owned(),
            );
        }
        GameStatus::Ongoing => {}
    }
    if is_insufficient_material(board) {
        return Some(
            "The game is over: it is a draw, since neither side has enough pieces left to mate. There is no move to play."
                .to_owned(),
        );
    }
    None
}

/// True when no mate is possible: kings alone, or with a single knight or bishop.
fn is_insufficient_material(board: &Board) -> bool {
    let heavy = board.pieces(Piece::Pawn) | board.pieces(Piece::Rook) | board.pieces(Piece::Queen);
    let minors = board.pieces(Piece::Knight) | board.pieces(Piece::Bishop);
    heavy.is_empty() && minors.len() <= 1
}

/// `fen` with single spaces and its last two fields, which puzzle pages often leave out
/// (`… w KQkq -`): a halfmove clock of 0 and move 1.
fn full_fen(fen: &str) -> String {
    let mut fields: Vec<&str> = fen.split_whitespace().collect();
    if fields.len() == 4 {
        fields.push("0");
    }
    if fields.len() == 5 {
        fields.push("1");
    }
    fields.join(" ")
}

/// The answer: the move, how to play it, the score and the expected line.
/// The answer: the move, how to play it (or that it is being played on `playing_on`), the
/// score and the expected line.
fn move_report(board: &Board, analysis: &Analysis, board_name: &str, is_played: bool) -> String {
    let best = analysis.best;
    let written = notation::san(board, best);
    let side = board.side_to_move();
    let how = how_to_play(board, best);
    // When the app plays the move, it says so itself once the move is made. The promotion
    // choice comes after the drag, since it is made once the pawn is dropped.
    // The app chooses a queen in the picker itself; any other piece is left to the model.
    let action = if is_played {
        if best.promotion == Some(Piece::Queen) { String::new() } else { promotion_note(best) }
    } else {
        format!(
            ". Play it with `drag {board_name}:{} {board_name}:{}`{}",
            best.from,
            best.to,
            promotion_note(best)
        )
    };
    let mut text = format!(
        "{} to move (move {}). Best move: {written}: {how}{action}.",
        notation::side_name(side),
        board.fullmove_number(),
    );
    if let Some(score) = analysis.score {
        text.push_str(&format!(" Score: {}.", score_words(score, side)));
    }
    let line = expected_line(board, &analysis.line);
    if !line.is_empty() {
        text.push_str(&format!(" Expected line: {}.", line.join(" ")));
    }
    text.push_str(&format!(" (searched {} moves deep)", analysis.depth));
    text
}

/// The move in words: which piece goes from where to where.
fn how_to_play(board: &Board, mv: Move) -> String {
    let piece = board.piece_on(mv.from).map_or("piece", piece_name);
    if piece == "king"
        && u32::from(char::from(mv.from.file())).abs_diff(u32::from(char::from(mv.to.file()))) == 2
    {
        return format!("castle, moving the king from {} to {} (the rook follows)", mv.from, mv.to);
    }
    let takes =
        board.piece_on(mv.to).map(|taken| format!(", taking the {}", piece_name(taken))).unwrap_or_default();
    format!("the {piece} from {} to {}{takes}", mv.from, mv.to)
}

fn promotion_note(mv: Move) -> String {
    mv.promotion.map(|piece| format!(", then choose a {}", piece_name(piece))).unwrap_or_default()
}

fn piece_name(piece: Piece) -> &'static str {
    match piece {
        Piece::Pawn => "pawn",
        Piece::Knight => "knight",
        Piece::Bishop => "bishop",
        Piece::Rook => "rook",
        Piece::Queen => "queen",
        Piece::King => "king",
    }
}

/// The score in words, from the engine's view of the side to move.
fn score_words(score: Score, side: Color) -> String {
    let (us, them) = (notation::side_name(side), notation::side_name(!side));
    match score {
        Score::Mate(moves) if moves > 0 => format!("{us} mates in {moves}"),
        Score::Mate(moves) => format!("{them} mates in {}", moves.unsigned_abs().max(1)),
        Score::Centipawns(value) if value.unsigned_abs() < EQUAL_CENTIPAWNS => "about equal".to_owned(),
        Score::Centipawns(value) => {
            let leader = if value > 0 { us } else { them };
            format!("{leader} is better by about {:.1} pawns", f64::from(value.unsigned_abs()) / 100.0)
        }
    }
}

/// The first moves of the engine's line in standard notation, as far as they are legal.
fn expected_line(board: &Board, line: &[String]) -> Vec<String> {
    let mut position = board.clone();
    let mut written = Vec::new();
    for word in line.iter().take(SHOWN_LINE) {
        let Ok(mv) = notation::parse_move(&position, word) else { break };
        written.push(notation::san(&position, mv));
        if notation::play(&mut position, mv).is_err() {
            break;
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// An engine that plays the first legal move, or fails as told.
    struct Scripted {
        failure: Option<ChessError>,
        seen: Arc<AtomicUsize>,
    }

    impl Engine for Scripted {
        fn analyse(
            &mut self,
            position: &Position,
            _think: Duration,
            _should_stop: &dyn Fn() -> bool,
        ) -> Result<Analysis, ChessError> {
            let board = &position.board;
            self.seen.fetch_add(1, Ordering::SeqCst);
            if let Some(failure) = self.failure.clone() {
                return Err(failure);
            }
            let best = notation::parse_move(board, "Nf3")
                .or_else(|_| notation::legal_moves(board).first().copied().ok_or(MoveError::Illegal));
            let best = best.map_err(|_| ChessError::Broken("no move".to_owned()))?;
            Ok(Analysis {
                best,
                score: Some(Score::Centipawns(42)),
                depth: 12,
                line: vec![best.to_string(), "d7d5".to_owned()],
            })
        }
    }

    fn tool(failure: Option<ChessError>) -> (ChessTool, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let (starts, seen) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (counted, shared) = (Arc::clone(&starts), Arc::clone(&seen));
        let starter: Starter = Box::new(move |_: &dyn Fn() -> bool| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Scripted { failure: failure.clone(), seen: Arc::clone(&shared) })
                as Box<dyn Engine + Send>)
        });
        (ChessTool::new(starter), starts, seen)
    }

    fn never() -> bool {
        false
    }

    #[test]
    fn the_best_move_comes_with_how_to_play_it_and_the_score() {
        let (mut tool, _, _) = tool(None);
        let report = tool.answer(r#"{"moves": "", "playing_as": "white"}"#, &never);
        assert!(
            report.starts_with("White to move (move 1). Best move: Nf3: the knight from g1 to f3."),
            "{report}"
        );
        assert!(report.contains("`drag board:g1 board:f3`"), "{report}");
        assert!(report.contains("Score: White is better by about 0.4 pawns."), "{report}");
        assert!(report.contains("Expected line: Nf3 d5."), "{report}");
    }

    #[test]
    fn a_move_list_with_numbers_is_replayed() {
        let (mut tool, _, _) = tool(None);
        let report =
            tool.answer(r#"{"moves": "1. e4 e5 2. Nf3 Nc6 3.Bb5 a6", "playing_as": "white"}"#, &never);
        assert!(report.starts_with("White to move (move 4)."), "{report}");
        let black = tool.answer(r#"{"moves": "e2e4", "playing_as": "black"}"#, &never);
        assert!(black.starts_with("Black to move (move 1)."), "{black}");
    }

    #[test]
    fn a_misread_move_is_named_with_the_legal_moves_and_no_engine_starts() {
        let (mut tool, starts, _) = tool(None);
        let report = tool.answer(r#"{"moves": "e4 e5 Nf3 Nc6 Bc4 Nf6 Qxf7", "playing_as": "black"}"#, &never);
        assert!(report.starts_with("Move 7 in the list (`Qxf7`, White's move 4) cannot be played: no White piece can make it there."), "{report}");
        assert!(report.contains("White's legal moves there:"), "{report}");
        assert!(report.contains("Ng5"), "{report}");
        assert_eq!(starts.load(Ordering::SeqCst), 0, "nothing was asked of the engine");
    }

    #[test]
    fn playing_out_of_turn_is_refused() {
        let (mut tool, starts, _) = tool(None);
        let report = tool.answer(r#"{"moves": "e4", "playing_as": "white"}"#, &never);
        assert!(report.starts_with("It is Black's turn, not yours (White)"), "{report}");
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_finished_game_has_no_move() {
        let (mut tool, starts, _) = tool(None);
        let mate = tool.answer(r#"{"moves": "f3 e5 g4 Qh4#", "playing_as": "white"}"#, &never);
        assert_eq!(mate, "The game is over: checkmate, Black won. There is no move to play.");
        let stalemate = tool.answer(
            r#"{"moves": "", "fen": "7k/5Q2/6K1/8/8/8/8/8 b - - 0 1", "playing_as": "black"}"#,
            &never,
        );
        assert!(stalemate.starts_with("The game is over: it is a draw"), "{stalemate}");
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_puzzle_starts_from_its_fen() {
        let (mut tool, _, _) = tool(None);
        let report = tool.answer(
            r#"{"moves": "", "fen": "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4", "playing_as": "white"}"#,
            &never,
        );
        assert!(report.starts_with("White to move (move 4)."), "{report}");
        let bad = tool.answer(r#"{"moves": "", "fen": "not a fen", "playing_as": "white"}"#, &never);
        assert!(bad.starts_with("`fen` is not a valid chess position"), "{bad}");
    }

    #[test]
    fn without_stockfish_the_model_is_told_to_choose_itself() {
        let mut tool = ChessTool::new(Box::new(|_: &dyn Fn() -> bool| Err(ChessError::NotInstalled)));
        assert_eq!(tool.answer(r#"{"moves": "", "playing_as": "white"}"#, &never), NOT_INSTALLED);
    }

    #[test]
    fn a_failed_engine_is_started_again_but_a_stopped_one_is_kept() {
        let (mut timing_out, starts, seen) = tool(Some(ChessError::Timeout));
        let report = timing_out.answer(r#"{"moves": "", "playing_as": "white"}"#, &never);
        assert!(report.starts_with("Stockfish took too long to answer."), "{report}");
        timing_out.answer(r#"{"moves": "", "playing_as": "white"}"#, &never);
        assert_eq!((starts.load(Ordering::SeqCst), seen.load(Ordering::SeqCst)), (2, 2));
        let (mut stopped, starts, _) = tool(Some(ChessError::Stopped));
        stopped.answer(r#"{"moves": "", "playing_as": "white"}"#, &never);
        stopped.answer(r#"{"moves": "", "playing_as": "white"}"#, &never);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn bad_arguments_are_explained() {
        let (mut tool, _, _) = tool(None);
        for (arguments, start) in [
            ("not json", "The arguments are not JSON"),
            (r#"{"moves": "e4"}"#, "`playing_as` must be"),
            (r#"{"moves": 5, "playing_as": "white"}"#, "`moves` must be text"),
            (r#"{"moves": "", "playing_as": "white", "seconds": "x"}"#, "`seconds` must be a number"),
        ] {
            let report = tool.answer(arguments, &never);
            assert!(report.starts_with(start), "{arguments}: {report}");
        }
        let long = format!(r#"{{"moves": "{}", "playing_as": "white"}}"#, "e4 ".repeat(MAX_MOVES_TEXT));
        assert!(tool.answer(&long, &never).starts_with("`moves` is too long"));
    }

    #[test]
    fn move_numbers_and_results_are_not_moves() {
        assert_eq!(move_words("1. e4 e5 2.Nf3 2... Nc6, 3. Bb5 1-0"), ["e4", "e5", "Nf3", "Nc6", "Bb5"]);
        assert_eq!(move_words("12…Kg8 ½-½ *"), ["Kg8"]);
        assert!(move_words("   ").is_empty());
        assert_eq!(move_words("10. 0-0 0-0-0 11.O-O"), ["0-0", "0-0-0", "O-O"]);
    }

    #[test]
    fn seconds_are_kept_in_range() {
        let request =
            Request::parse(r#"{"moves": "", "playing_as": "white", "seconds": 60}"#).expect("valid");
        assert_eq!(request.think, Duration::from_secs(5));
        let request = Request::parse(r#"{"moves": "", "playing_as": "Black", "seconds": 0}"#).expect("valid");
        assert_eq!(request.think, Duration::from_millis(200));
        assert_eq!(request.playing_as, Color::Black);
    }

    #[test]
    fn scores_read_from_the_side_to_move() {
        assert_eq!(score_words(Score::Centipawns(10), Color::White), "about equal");
        assert_eq!(score_words(Score::Centipawns(-250), Color::White), "Black is better by about 2.5 pawns");
        assert_eq!(score_words(Score::Mate(3), Color::Black), "Black mates in 3");
        assert_eq!(score_words(Score::Mate(-2), Color::Black), "White mates in 2");
    }

    #[test]
    fn castling_and_promotion_are_explained() {
        let castle = Board::from_fen("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1", false).expect("valid");
        let mv = notation::parse_move(&castle, "O-O").expect("legal");
        assert_eq!(how_to_play(&castle, mv), "castle, moving the king from e1 to g1 (the rook follows)");
        let promote = Board::from_fen("3r4/4P3/8/8/8/8/k7/4K3 w - - 0 1", false).expect("valid");
        let mv = notation::parse_move(&promote, "exd8=N").expect("legal");
        assert_eq!(how_to_play(&promote, mv), "the pawn from e7 to d8, taking the rook");
        assert_eq!(promotion_note(mv), ", then choose a knight");
    }

    /// An engine that gives a fixed answer and records what it was asked.
    struct Fixed {
        analysis: Analysis,
        thinks: Arc<std::sync::Mutex<Vec<Duration>>>,
    }

    impl Engine for Fixed {
        fn analyse(
            &mut self,
            _position: &Position,
            think: Duration,
            should_stop: &dyn Fn() -> bool,
        ) -> Result<Analysis, ChessError> {
            self.thinks.lock().expect("lock").push(think);
            if should_stop() {
                return Err(ChessError::Stopped);
            }
            Ok(self.analysis.clone())
        }
    }

    fn fixed_tool(analysis: Analysis) -> (ChessTool, Arc<std::sync::Mutex<Vec<Duration>>>) {
        let thinks = Arc::new(std::sync::Mutex::new(Vec::new()));
        let shared = Arc::clone(&thinks);
        let starter: Starter = Box::new(move |_: &dyn Fn() -> bool| {
            Ok(Box::new(Fixed { analysis: analysis.clone(), thinks: Arc::clone(&shared) })
                as Box<dyn Engine + Send>)
        });
        (ChessTool::new(starter), thinks)
    }

    fn analysis(best: &str, score: Option<Score>, line: &[&str]) -> Analysis {
        Analysis {
            best: best.parse().expect("a move"),
            score,
            depth: 20,
            line: line.iter().map(|word| (*word).to_owned()).collect(),
        }
    }

    const WHITE: &str = r#"{"moves": "", "playing_as": "white"}"#;

    #[test]
    fn a_result_token_and_ellipses_in_the_move_list_are_ignored() {
        let (mut tool, _, _) = tool(None);
        let report = tool.answer(r#"{"moves": "1. e4 e5 2. Nf3 *", "playing_as": "black"}"#, &never);
        assert!(report.starts_with("Black to move (move 2)."), "{report}");
        let ellipsis = tool.answer(
            r#"{"moves": "1... e5", "fen": "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1", "playing_as": "white"}"#,
            &never,
        );
        assert!(ellipsis.starts_with("White to move (move 2)."), "{ellipsis}");
        let unicode = tool.answer(
            r#"{"moves": "1…e5", "fen": "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1", "playing_as": "white"}"#,
            &never,
        );
        assert!(unicode.starts_with("White to move (move 2)."), "{unicode}");
        let result_only = tool.answer(r#"{"moves": "1-0", "playing_as": "white"}"#, &never);
        assert!(result_only.starts_with("White to move (move 1)."), "{result_only}");
    }

    #[test]
    fn a_finished_game_with_its_result_written_is_over() {
        let (mut tool, starts, _) = tool(None);
        let report = tool.answer(r#"{"moves": "1. f3 e5 2. g4 Qh4# 0-1", "playing_as": "black"}"#, &never);
        assert_eq!(report, "The game is over: checkmate, Black won. There is no move to play.");
        let mated_side = tool.answer(r#"{"moves": "f3 e5 g4 Qh4#", "playing_as": "black"}"#, &never);
        assert!(mated_side.starts_with("The game is over: checkmate"), "the game over comes before the turn");
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn moves_separated_by_commas_or_lines_are_read() {
        let (mut tool, _, _) = tool(None);
        let report = tool.answer(r#"{"moves": "e4,e5,\nNf3\r\nNc6", "playing_as": "white"}"#, &never);
        assert!(report.starts_with("White to move (move 3)."), "{report}");
    }

    #[test]
    fn a_fen_with_moves_after_it_is_replayed_from_the_fen() {
        let (mut tool, _, _) = tool(None);
        let report = tool.answer(
            r#"{"moves": "e5 Nf3", "fen": "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq e3 0 1", "playing_as": "black"}"#,
            &never,
        );
        assert!(report.starts_with("Black to move (move 2)."), "{report}");
        let wrong_turn = tool.answer(
            r#"{"moves": "e5", "fen": "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq e3 0 1", "playing_as": "black"}"#,
            &never,
        );
        assert!(wrong_turn.starts_with("It is White's turn"), "{wrong_turn}");
        let illegal_from_fen = tool.answer(
            r#"{"moves": "e4", "fen": "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq e3 0 1", "playing_as": "black"}"#,
            &never,
        );
        assert!(
            illegal_from_fen.starts_with("Move 1 in the list (`e4`, Black's move 1) cannot be played"),
            "{illegal_from_fen}"
        );
    }

    #[test]
    fn a_blank_or_null_fen_means_the_usual_start() {
        let (mut tool, _, _) = tool(None);
        for fen in ["null", r#""""#, r#""   ""#] {
            let arguments = format!(r#"{{"moves": "", "fen": {fen}, "playing_as": "white"}}"#);
            let report = tool.answer(&arguments, &never);
            assert!(report.starts_with("White to move (move 1)."), "{fen}: {report}");
        }
    }

    #[test]
    fn a_fen_that_is_too_long_or_not_text_is_refused() {
        let (mut tool, starts, _) = tool(None);
        let long = "a".repeat(MAX_FEN_CHARS + 1);
        let too_long =
            tool.answer(&format!(r#"{{"moves": "", "fen": "{long}", "playing_as": "white"}}"#), &never);
        assert_eq!(too_long, "`fen` must be one FEN position.");
        let number = tool.answer(r#"{"moves": "", "fen": 5, "playing_as": "white"}"#, &never);
        assert_eq!(number, "`fen` must be one FEN position.");
        let object = tool.answer(r#"{"moves": "", "fen": {"a": 1}, "playing_as": "white"}"#, &never);
        assert_eq!(object, "`fen` must be one FEN position.");
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_puzzle_fen_without_its_clocks_or_with_extra_spaces_is_accepted() {
        let (mut tool, _, _) = tool(None);
        for fen in [
            "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq -",
            "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR  w  KQkq - 4",
        ] {
            let report =
                tool.answer(&format!(r#"{{"moves": "", "fen": "{fen}", "playing_as": "white"}}"#), &never);
            assert!(report.starts_with("White to move"), "{fen}: {report}");
        }
    }

    #[test]
    fn positions_that_are_not_standard_chess_are_refused() {
        let (mut tool, starts, _) = tool(None);
        for fen in [
            "nrbbqkrn/pppppppp/8/8/8/8/PPPPPPPP/NRBBQKRN w GBgb - 0 1",
            "8/8/8/8/8/8/8/8 w - - 0 1",
            "4k3/8/8/8/8/8/8/4K3 w - - 0 1 extra",
            "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR x KQkq - 0 1",
        ] {
            let report =
                tool.answer(&format!(r#"{{"moves": "", "fen": "{fen}", "playing_as": "white"}}"#), &never);
            assert!(report.starts_with("`fen` is not a valid chess position"), "{fen}: {report}");
        }
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_side_is_read_in_any_case_and_nothing_else() {
        let (mut tool, _, _) = tool(None);
        for side in ["white", "WHITE", "White", "wHiTe"] {
            let report = tool.answer(&format!(r#"{{"moves": "", "playing_as": "{side}"}}"#), &never);
            assert!(report.starts_with("White to move"), "{side}: {report}");
        }
        for side in ["black", "BLACK", "Black"] {
            let report = tool.answer(&format!(r#"{{"moves": "e4", "playing_as": "{side}"}}"#), &never);
            assert!(report.starts_with("Black to move"), "{side}: {report}");
        }
        for side in [r#""w""#, r#""""#, r#"" white""#, "1", "null", "true", r#"["white"]"#] {
            let report = tool.answer(&format!(r#"{{"moves": "", "playing_as": {side}}}"#), &never);
            assert!(report.starts_with("`playing_as` must be"), "{side}: {report}");
        }
    }

    #[test]
    fn the_arguments_must_be_a_json_value_with_fields() {
        let (mut tool, _, _) = tool(None);
        for arguments in ["", "{", "[]", "null", "5", "\"white\"", "{\"moves\": }"] {
            let report = tool.answer(arguments, &never);
            let expected = if matches!(arguments, "[]" | "null" | "5" | "\"white\"") {
                "`playing_as` must be"
            } else {
                "The arguments are not JSON"
            };
            assert!(report.starts_with(expected), "{arguments:?}: {report}");
        }
    }

    #[test]
    fn seconds_that_are_odd_numbers_are_kept_in_range() {
        let parse = |seconds: &str| {
            Request::parse(&format!(r#"{{"moves": "", "playing_as": "white", "seconds": {seconds}}}"#))
        };
        for (seconds, expected) in [
            ("-3", Duration::from_millis(200)),
            ("-0.0", Duration::from_millis(200)),
            ("0.2", Duration::from_millis(200)),
            ("0.05", Duration::from_millis(200)),
            ("1", Duration::from_secs(1)),
            ("2.5", Duration::from_millis(2500)),
            ("5", Duration::from_secs(5)),
            ("5.0001", Duration::from_secs(5)),
            ("1e308", Duration::from_secs(5)),
            ("-1e308", Duration::from_millis(200)),
            ("9007199254740993", Duration::from_secs(5)),
            ("null", DEFAULT_THINK),
        ] {
            assert_eq!(parse(seconds).expect(seconds).think, expected, "seconds = {seconds}");
        }
    }

    #[test]
    fn seconds_that_are_not_numbers_are_refused() {
        let (mut tool, starts, _) = tool(None);
        for seconds in [r#""2""#, r#""""#, "true", "[1]", "{}", r#""NaN""#] {
            let report = tool
                .answer(&format!(r#"{{"moves": "", "playing_as": "white", "seconds": {seconds}}}"#), &never);
            assert!(report.starts_with("`seconds` must be a number from 0.2 to 5."), "{seconds}: {report}");
        }
        // JSON has no NaN or infinity, so the whole call is not JSON.
        for seconds in ["NaN", "Infinity", "-Infinity"] {
            let report = tool
                .answer(&format!(r#"{{"moves": "", "playing_as": "white", "seconds": {seconds}}}"#), &never);
            assert!(report.starts_with("The arguments are not JSON"), "{seconds}: {report}");
        }
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_number_too_large_for_a_float_is_never_a_panic() {
        let (mut tool, _, _) = tool(None);
        let report = tool.answer(r#"{"moves": "", "playing_as": "white", "seconds": 1e999}"#, &never);
        assert!(
            report.starts_with("The arguments are not JSON") || report.starts_with("`seconds` must be"),
            "{report}"
        );
        let report = tool.answer(
            &format!(r#"{{"moves": "", "playing_as": "white", "seconds": {}}}"#, "9".repeat(400)),
            &never,
        );
        assert!(!report.is_empty());
    }

    #[test]
    fn with_play_the_move_comes_back_for_the_app_to_play() {
        let (mut tool, _, _) = tool(None);
        let answer = tool.respond(r#"{"moves": "e4 e5", "playing_as": "white", "play": true}"#, &never);
        assert_eq!(
            answer.play,
            Some(Play {
                board: "board".to_owned(),
                from: "g1".to_owned(),
                to: "f3".to_owned(),
                is_reply_expected: true,
                is_flipped: false,
                before: answer.play.as_ref().map(|play| play.before.clone()).expect("a move"),
                own: answer.play.as_ref().map(|play| play.own).expect("a move"),
                marked: vec![cozy_chess::Square::E7, cozy_chess::Square::E5],
            })
        );
        assert!(!answer.report.contains("drag"), "the app says how it played the move: {}", answer.report);
        assert!(
            answer.report.contains("Best move: Nf3: the knight from g1 to f3. Score"),
            "{}",
            answer.report
        );
        let named =
            tool.respond(r#"{"moves": "", "playing_as": "white", "play": true, "board": "chess"}"#, &never);
        assert_eq!(named.play.map(|play| play.board), Some("chess".to_owned()));
        let asked = tool.respond(WHITE, &never);
        assert_eq!(asked.play, None, "without `play` the model plays the move itself");
        assert!(asked.report.contains("Play it with `drag board:g1 board:f3`."), "{}", asked.report);
        let other = tool.respond(r#"{"moves": "", "playing_as": "white", "board": "chess"}"#, &never);
        assert!(other.report.contains("Play it with `drag chess:g1 chess:f3`."), "{}", other.report);
    }

    #[test]
    fn move_numbers_without_a_dot_are_skipped() {
        let (mut tool, _, _) = tool(None);
        let report = tool.answer(r#"{"moves": "1 e4 e5 2 Nf3 Nc6 3", "playing_as": "white"}"#, &never);
        assert!(report.starts_with("White to move (move 3)."), "{report}");
    }

    #[test]
    fn a_move_that_leaves_too_few_pieces_to_mate_expects_no_reply() {
        let (mut tool, _) = fixed_tool(analysis("e1e2", None, &[]));
        let answer = tool.respond(
            r#"{"moves": "", "fen": "4k3/8/8/8/8/8/4n3/B3K3 w - - 0 1", "playing_as": "white", "play": true}"#,
            &never,
        );
        assert_eq!(answer.play.map(|play| play.is_reply_expected), Some(false), "{}", answer.report);
    }

    /// The move `word` in the position the tool's game has reached after `play`.
    fn reply_to(play: &Play, word: &str) -> Move {
        let mut after = play.before.clone();
        notation::play(&mut after, play.own).expect("legal");
        notation::parse_move(&after, word).expect("legal")
    }

    #[test]
    fn a_reply_seen_on_the_board_is_written_as_the_move_list_shows_it() {
        let (mut tool, _, _) = tool(None);
        let answer = tool.respond(r#"{"moves": "1. e4 e5", "playing_as": "white", "play": true}"#, &never);
        let play = answer.play.expect("a move to play");
        assert_eq!(play.written(), "Nf3");
        assert_eq!(play.written_reply(reply_to(&play, "Nc6")), "Nc6");
    }

    #[test]
    fn the_game_carries_on_from_what_the_tool_recorded() {
        let (mut tool, _, _) = tool(None);
        let play = tool
            .respond(r#"{"moves": "", "playing_as": "white", "play": true}"#, &never)
            .play
            .expect("a move");
        assert!(!tool.is_awaiting_reply(), "nothing is recorded before the move is made");
        tool.record(&play, None);
        assert!(tool.is_awaiting_reply());
        assert!(tool.is_awaiting_reply_for("white"));
        assert!(!tool.is_awaiting_reply_for("black"));
        let reply = reply_to(&play, "e5");
        tool.record(&play, Some(reply));
        assert!(!tool.is_awaiting_reply());
        assert_eq!(tool.recent_moves(10), "Nf3 e5");
        // The model leaves `moves` out to carry on, and the next move needs no model at all.
        let answer = tool.respond(r#"{"playing_as": "white", "play": true}"#, &never);
        assert!(answer.report.starts_with("White to move (move 2)."), "{}", answer.report);
        let next = tool.next_move(&never).expect("a game is going on");
        assert!(next.report.starts_with("White to move (move 2)."), "{}", next.report);
    }

    #[test]
    fn moves_given_start_the_game_over_and_a_new_game_starts_empty() {
        let (mut tool, _, _) = tool(None);
        let play = tool
            .respond(r#"{"moves": "e4 e5", "playing_as": "white", "play": true}"#, &never)
            .play
            .expect("a move");
        tool.record(&play, Some(reply_to(&play, "Nc6")));
        let answer = tool.respond(r#"{"moves": "", "playing_as": "white", "play": true}"#, &never);
        assert!(answer.report.starts_with("White to move (move 1)."), "{}", answer.report);
        // The other side's game is not this one, and there is no game of black's to carry on.
        let answer = tool.respond(r#"{"playing_as": "black", "play": true}"#, &never);
        assert!(answer.report.starts_with("No game of yours"), "{}", answer.report);
    }

    #[test]
    fn a_game_that_ends_is_forgotten() {
        let (mut tool, _) = fixed_tool(analysis("g2g4", Some(Score::Centipawns(-900)), &["g2g4"]));
        let play = tool
            .respond(r#"{"moves": "f3 e5", "playing_as": "white", "play": true}"#, &never)
            .play
            .expect("a move");
        tool.record(&play, Some(reply_to(&play, "Qh4#")));
        assert!(tool.next_move(&never).is_none());
        assert_eq!(tool.recent_moves(4), "");
    }

    #[test]
    fn carrying_on_needs_a_game_and_a_puzzle_is_not_one() {
        let (mut tool, _, _) = tool(None);
        let answer = tool.respond(r#"{"playing_as": "white", "play": true}"#, &never);
        assert!(answer.play.is_none());
        assert!(answer.report.starts_with("No game of yours is being played"), "{}", answer.report);
        let play = tool
            .respond(r#"{"moves": "e4 e5", "playing_as": "white", "play": true}"#, &never)
            .play
            .expect("a move");
        tool.record(&play, Some(reply_to(&play, "Nc6")));
        // A puzzle's position is its own, not the game's.
        let fen = r#"{"fen": "4k3/8/8/8/8/8/8/4K2R w K - 0 1", "playing_as": "white"}"#;
        let answer = tool.respond(fen, &never);
        assert!(answer.report.starts_with("White to move (move 1)."), "{}", answer.report);
    }

    #[test]
    fn a_game_drawn_by_too_few_pieces_is_forgotten() {
        let (mut tool, _) = fixed_tool(analysis("e1f2", None, &["e1f2"]));
        let fen = r#"{"moves": "", "fen": "4k3/8/8/8/8/6n1/8/4K2B w - - 0 1", "playing_as": "white", "play": true}"#;
        let play = tool.respond(fen, &never).play.expect("a move");
        assert!(tool.is_playing());
        // The knight takes the bishop: a king against a king and knight is a draw.
        tool.record(&play, Some(reply_to(&play, "Nxh1+")));
        assert!(!tool.is_playing());
    }

    #[test]
    fn a_third_repetition_forgets_the_game() {
        let (mut tool, _) = fixed_tool(analysis("f3g1", None, &["f3g1"]));
        let moves = r#"{"moves": "Nf3 Nf6 Ng1 Ng8 Nf3 Nf6", "playing_as": "white", "play": true}"#;
        let play = tool.respond(moves, &never).play.expect("a move");
        assert!(tool.is_playing());
        // Ng1 and Ng8 bring the starting position up for the third time.
        tool.record(&play, Some(reply_to(&play, "Ng8")));
        assert!(!tool.is_playing());
        assert!(tool.next_move(&never).is_none());
    }

    #[test]
    fn a_late_reply_does_not_add_the_move_twice() {
        let (mut tool, _, _) = tool(None);
        let play = tool
            .respond(r#"{"moves": "e4 e5", "playing_as": "white", "play": true}"#, &never)
            .play
            .expect("a move");
        tool.record(&play, None);
        assert_eq!(tool.recent_moves(10), "e4 e5 Nf3");
        tool.record(&play, Some(reply_to(&play, "Nc6")));
        assert_eq!(tool.recent_moves(10), "e4 e5 Nf3 Nc6");
        assert!(!tool.is_awaiting_reply());
    }

    #[test]
    fn recording_without_a_game_changes_nothing() {
        let (mut tool, _, _) = tool(None);
        let play = tool
            .respond(r#"{"moves": "", "playing_as": "white", "play": true}"#, &never)
            .play
            .expect("a move");
        tool.forget_game();
        tool.record(&play, None);
        assert!(!tool.is_playing());
        assert!(!tool.is_awaiting_reply());
        assert_eq!(tool.recent_moves(5), "");
    }

    #[test]
    fn a_fen_given_is_not_carrying_on() {
        let (mut tool, _, _) = tool(None);
        let play = tool
            .respond(r#"{"moves": "e4 e5", "playing_as": "white", "play": true}"#, &never)
            .play
            .expect("a move");
        tool.record(&play, Some(reply_to(&play, "Nc6")));
        let fen = r#"{"fen": "4k3/8/8/8/8/8/8/4K2R w K - 0 1", "playing_as": "white", "play": true}"#;
        let answer = tool.respond(fen, &never);
        assert!(answer.report.starts_with("White to move (move 1)."), "{}", answer.report);
    }

    #[test]
    fn a_bullet_game_thinks_less() {
        let (mut tool, thinks) = fixed_tool(analysis("e2e4", None, &["e2e4"]));
        tool.respond(r#"{"moves": "", "playing_as": "white", "speed": "bullet"}"#, &never);
        tool.respond(r#"{"moves": "", "playing_as": "white"}"#, &never);
        let thinks = thinks.lock().expect("thinks").clone();
        assert_eq!(thinks, vec![BULLET_THINK, DEFAULT_THINK]);
    }

    #[test]
    fn a_reply_that_mates_ends_the_game() {
        // 1. f3 e5 2. g4: Black mates with Qh4.
        let (mut tool, _) = fixed_tool(analysis("g2g4", Some(Score::Centipawns(-900)), &["g2g4"]));
        let answer = tool.respond(r#"{"moves": "f3 e5", "playing_as": "white", "play": true}"#, &never);
        let play = answer.play.expect("a move to play");
        let mut after = play.before.clone();
        notation::play(&mut after, play.own).expect("legal");
        assert!(play.is_ended_by(notation::parse_move(&after, "Qh4#").expect("legal")));
        assert!(!play.is_ended_by(notation::parse_move(&after, "Nc6").expect("legal")));
    }

    #[test]
    fn a_mating_move_expects_no_reply() {
        let (mut tool, _) = fixed_tool(analysis("h5f7", Some(Score::Mate(1)), &["h5f7"]));
        let answer = tool.respond(
            r#"{"moves": "", "fen": "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4", "playing_as": "white", "play": true}"#,
            &never,
        );
        assert_eq!(answer.play.map(|play| play.is_reply_expected), Some(false));
    }

    #[test]
    fn nothing_is_played_when_there_is_no_move_or_the_arguments_are_bad() {
        let (mut tool, _, _) = tool(None);
        for arguments in [
            r#"{"moves": "e4", "playing_as": "white", "play": true}"#,
            r#"{"moves": "f3 e5 g4 Qh4#", "playing_as": "white", "play": true}"#,
            r#"{"moves": "", "playing_as": "white", "play": "yes"}"#,
            r#"{"moves": "", "playing_as": "white", "play": true, "board": "my board"}"#,
            r#"{"moves": "", "playing_as": "white", "play": true, "board": "board:e4"}"#,
            r#"{"moves": "", "playing_as": "white", "play": true, "board": "abcdefghijklmnopq"}"#,
        ] {
            let answer = tool.respond(arguments, &never);
            assert_eq!(answer.play, None, "{arguments}: {}", answer.report);
        }
    }

    #[test]
    fn the_think_time_reaches_the_engine() {
        let (mut tool, thinks) = fixed_tool(analysis("e2e4", None, &[]));
        tool.answer(r#"{"moves": "", "playing_as": "white", "seconds": 3}"#, &never);
        tool.answer(WHITE, &never);
        tool.answer(r#"{"moves": "", "playing_as": "white", "seconds": 100}"#, &never);
        let seen = thinks.lock().expect("lock").clone();
        assert_eq!(seen, [Duration::from_secs(3), DEFAULT_THINK, Duration::from_secs(5)]);
    }

    #[test]
    fn moves_left_out_with_no_game_are_asked_for_and_an_empty_list_is_the_start() {
        let (mut tool, _, _) = tool(None);
        for arguments in [r#"{"playing_as": "white"}"#, r#"{"moves": null, "playing_as": "white"}"#] {
            let report = tool.answer(arguments, &never);
            assert!(report.starts_with("No game of yours"), "{arguments}: {report}");
        }
        for arguments in [
            r#"{"moves": "", "playing_as": "white"}"#,
            r#"{"moves": "   ", "playing_as": "white"}"#,
            r#"{"moves": "1-0", "playing_as": "white"}"#,
        ] {
            let report = tool.answer(arguments, &never);
            assert!(report.starts_with("White to move (move 1)."), "{arguments}: {report}");
        }
    }

    #[test]
    fn moves_that_are_not_text_are_refused() {
        let (mut tool, _, _) = tool(None);
        for moves in ["5", "true", r#"["e4", "e5"]"#, "{}", "1.5"] {
            let report = tool.answer(&format!(r#"{{"moves": {moves}, "playing_as": "white"}}"#), &never);
            assert_eq!(report, "`moves` must be text, such as \"e4 e5 Nf3\".", "{moves}");
        }
    }

    #[test]
    fn the_move_list_has_a_size_limit_in_characters_and_in_moves() {
        let (mut tool, _, _) = tool(None);
        let at_limit = " ".repeat(MAX_MOVES_TEXT);
        let report = tool.answer(&format!(r#"{{"moves": "{at_limit}", "playing_as": "white"}}"#), &never);
        assert!(report.starts_with("White to move (move 1)."), "{report}");
        let over = " ".repeat(MAX_MOVES_TEXT + 1);
        let report = tool.answer(&format!(r#"{{"moves": "{over}", "playing_as": "white"}}"#), &never);
        assert_eq!(report, "`moves` is too long to be one game.");
        let wide = "é".repeat(MAX_MOVES_TEXT);
        let report = tool.answer(&format!(r#"{{"moves": "{wide}", "playing_as": "white"}}"#), &never);
        assert!(report.starts_with("Move 1 in the list"), "characters are counted, not bytes: {report}");
        let many = "e4 ".repeat(MAX_MOVES + 1);
        let report = tool.answer(&format!(r#"{{"moves": "{many}", "playing_as": "white"}}"#), &never);
        assert_eq!(report, "`moves` has too many moves to be one game.");
        let exactly = "e4 ".repeat(MAX_MOVES);
        let request =
            Request::parse(&format!(r#"{{"moves": "{exactly}", "playing_as": "white"}}"#)).expect("valid");
        assert_eq!(request.moves.map(|moves| moves.len()), Some(MAX_MOVES));
    }

    /// A long legal game: knights shuffle for 96 plies, then a pawn pair resets the clock.
    fn long_game(blocks: usize) -> String {
        let pawns = [("a3", "a6"), ("b3", "b6"), ("c3", "c6"), ("d3", "d6"), ("h3", "h6")];
        let mut words = Vec::new();
        for (white, black) in pawns.iter().cycle().take(blocks) {
            for _ in 0..24 {
                words.extend(["Nf3", "Nf6", "Ng1", "Ng8"]);
            }
            words.extend([*white, *black]);
        }
        words.join(" ")
    }

    #[test]
    fn a_very_long_but_legal_game_is_replayed() {
        let (mut tool, starts, _) = tool(None);
        let moves = long_game(5);
        assert!(moves.split(' ').count() > 400);
        let report = tool.answer(&format!(r#"{{"moves": "{moves}", "playing_as": "white"}}"#), &never);
        assert!(report.starts_with("White to move (move 246)."), "{report}");
        assert_eq!(starts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_game_of_one_hundred_quiet_plies_is_a_draw() {
        // Shuffling pieces back and forth would repeat the position first, so the clock
        // starts near the limit.
        let (mut tool, starts, _) = tool(None);
        let fen = "4k3/8/8/8/8/8/8/R3K3 w - - 98 80";
        let live =
            tool.answer(&format!(r#"{{"moves": "Ra2", "fen": "{fen}", "playing_as": "black"}}"#), &never);
        assert!(live.starts_with("Black to move"), "{live}");
        let drawn =
            tool.answer(&format!(r#"{{"moves": "Ra2 Kd8", "fen": "{fen}", "playing_as": "white"}}"#), &never);
        assert!(
            drawn.starts_with("The game is over: it is a draw (stalemate or the fifty-move rule)"),
            "{drawn}"
        );
        assert_eq!(starts.load(Ordering::SeqCst), 1, "only the live position reached the engine");
    }

    #[test]
    fn the_fifty_move_clock_in_a_fen_decides_when_the_draw_comes() {
        let (mut tool, _, _) = tool(None);
        let at = |clock: u32| {
            format!(
                r#"{{"moves": "", "fen": "4k3/8/8/8/8/8/8/R3K3 w - - {clock} 80", "playing_as": "white"}}"#
            )
        };
        assert!(tool.answer(&at(99), &never).starts_with("White to move"));
        assert!(tool.answer(&at(100), &never).starts_with("The game is over: it is a draw"));
        assert!(tool.answer(&at(150), &never).starts_with("`fen` is not a valid chess position"));
    }

    #[test]
    fn a_pawn_move_resets_the_fifty_move_clock() {
        let (mut tool, _, _) = tool(None);
        let moves = format!("{}a3 a6", "Nf3 Nf6 Ng1 Ng8 ".repeat(24));
        let report = tool.answer(&format!(r#"{{"moves": "{moves}", "playing_as": "white"}}"#), &never);
        assert!(report.starts_with("White to move (move 50)."), "{report}");
    }

    #[test]
    fn a_position_seen_three_times_still_gets_a_move_with_a_draw_note() {
        let (mut tool, _, seen) = tool(None);
        let twice =
            tool.answer(&format!(r#"{{"moves": "{}", "playing_as": "white"}}"#, "Nf3 Nf6 Ng1 Ng8 "), &never);
        assert!(twice.starts_with("White to move (move 3)."), "the start has come up twice: {twice}");
        let report = tool.answer(
            &format!(r#"{{"moves": "{}", "playing_as": "white"}}"#, "Nf3 Nf6 Ng1 Ng8 ".repeat(2)),
            &never,
        );
        assert!(report.starts_with("White to move (move 5)."), "a move is still given: {report}");
        assert!(report.ends_with("or if you claim the draw."), "{report}");
        assert_eq!(seen.load(Ordering::SeqCst), 2, "the game may go on, so the engine is asked");
    }

    #[test]
    fn kings_alone_or_with_one_minor_piece_cannot_mate() {
        let (mut tool, starts, _) = tool(None);
        for fen in [
            "4k3/8/8/8/8/8/8/4K3 w - - 0 1",
            "4k3/8/8/8/8/8/8/2B1K3 w - - 0 1",
            "4k3/8/8/8/8/8/8/1N2K3 w - - 0 1",
        ] {
            let report =
                tool.answer(&format!(r#"{{"moves": "", "fen": "{fen}", "playing_as": "white"}}"#), &never);
            assert!(report.contains("neither side has enough pieces left to mate"), "{fen}: {report}");
        }
        let pawn = tool.answer(
            r#"{"moves": "", "fen": "4k3/8/8/8/8/8/4P3/4K3 w - - 0 1", "playing_as": "white"}"#,
            &never,
        );
        assert!(pawn.starts_with("White to move"), "a pawn can still win: {pawn}");
        assert_eq!(starts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_unreadable_or_ambiguous_move_is_explained() {
        let (mut tool, _, _) = tool(None);
        let unreadable = tool.answer(r#"{"moves": "e4 hello", "playing_as": "white"}"#, &never);
        assert!(
            unreadable.starts_with(
                "Move 2 in the list (`hello`, Black's move 1) cannot be played: it is not a move."
            ),
            "{unreadable}"
        );
        let ambiguous = tool.answer(
            r#"{"moves": "Nd2", "fen": "4k3/8/8/8/8/8/8/1N2KN2 w - - 0 1", "playing_as": "white"}"#,
            &never,
        );
        assert!(ambiguous.contains("two pieces can make it; say which, like `Nbd2`"), "{ambiguous}");
        let promotion = tool.answer(
            r#"{"moves": "e8", "fen": "8/4P3/8/8/8/8/k7/4K3 w - - 0 1", "playing_as": "white"}"#,
            &never,
        );
        assert!(promotion.contains("say what the pawn becomes, like `e8=Q`"), "{promotion}");
        assert!(promotion.contains("e8=Q"), "the legal moves list the promotions: {promotion}");
    }

    #[test]
    fn a_long_list_of_legal_moves_is_cut_with_an_ellipsis() {
        let (mut tool, _, _) = tool(None);
        let fen = "R6R/3Q4/1Q4Q1/4Q3/2Q4Q/Q4Q2/pp1Q4/kBNN1KB1 w - - 0 1";
        let report =
            tool.answer(&format!(r#"{{"moves": "Zz9", "fen": "{fen}", "playing_as": "white"}}"#), &never);
        assert!(report.contains(" …. You may have misread"), "{report}");
        let listed =
            report.split("legal moves there: ").nth(1).expect("a list").split(" …").next().expect("list");
        assert_eq!(listed.split(' ').count(), MAX_LISTED_MOVES, "{listed}");
        let short = tool.answer(r#"{"moves": "Zz9", "playing_as": "white"}"#, &never);
        assert!(!short.contains(" …"), "twenty moves fit: {short}");
    }

    #[test]
    fn the_report_for_a_promotion_says_to_choose_the_piece() {
        let (mut tool, _) = fixed_tool(analysis("e7e8q", Some(Score::Mate(1)), &["e7e8q"]));
        let report = tool.answer(
            r#"{"moves": "", "fen": "8/4P3/8/8/8/8/k7/4K3 w - - 0 1", "playing_as": "white"}"#,
            &never,
        );
        assert!(
            report.starts_with("White to move (move 1). Best move: e8=Q: the pawn from e7 to e8."),
            "{report}"
        );
        assert!(report.contains("`drag board:e7 board:e8`, then choose a queen."), "{report}");
        assert!(report.contains("Score: White mates in 1."), "{report}");
        assert!(report.ends_with("(searched 20 moves deep)"), "{report}");
        for (piece, name) in [("n", "knight"), ("r", "rook"), ("b", "bishop")] {
            let (mut under, _) = fixed_tool(analysis(&format!("e7e8{piece}"), None, &[]));
            let report = under.answer(
                r#"{"moves": "", "fen": "8/4P3/8/8/8/8/k7/4K3 w - - 0 1", "playing_as": "white"}"#,
                &never,
            );
            assert!(report.contains(&format!(", then choose a {name}.")), "{report}");
        }
    }

    #[test]
    fn a_plain_move_has_no_promotion_note() {
        let (mut tool, _) = fixed_tool(analysis("e2e4", None, &[]));
        let report = tool.answer(WHITE, &never);
        assert!(report.contains("`drag board:e2 board:e4`."), "{report}");
        assert!(!report.contains("choose"), "{report}");
        assert!(!report.contains("Score:"), "no score was given: {report}");
        assert!(!report.contains("Expected line"), "no line was given: {report}");
    }

    #[test]
    fn the_report_for_a_capture_and_a_castling_say_so() {
        let (mut capture, _) = fixed_tool(analysis("h5f7", Some(Score::Centipawns(-250)), &[]));
        let report = capture.answer(
            r#"{"moves": "", "fen": "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4", "playing_as": "white"}"#,
            &never,
        );
        assert!(report.contains("Best move: Qxf7#: the queen from h5 to f7, taking the pawn."), "{report}");
        assert!(report.contains("Score: Black is better by about 2.5 pawns."), "{report}");
        let (mut castle, _) = fixed_tool(analysis("e1g1", None, &[]));
        let report = castle.answer(
            r#"{"moves": "", "fen": "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1", "playing_as": "white"}"#,
            &never,
        );
        assert!(
            report.contains("Best move: O-O: castle, moving the king from e1 to g1 (the rook follows)."),
            "{report}"
        );
        assert!(report.contains("`drag board:e1 board:g1`."), "{report}");
    }

    #[test]
    fn the_expected_line_stops_at_the_first_illegal_engine_move() {
        let (mut tool, _) = fixed_tool(analysis("e2e4", None, &["e2e4", "e7e5", "e7e5", "g1f3"]));
        let report = tool.answer(WHITE, &never);
        assert!(report.contains(" Expected line: e4 e5."), "{report}");
        assert!(!report.contains("Nf3"), "{report}");
        let (mut garbage, _) = fixed_tool(analysis("e2e4", None, &["e2e4", "zzzz", "e7e5"]));
        let report = garbage.answer(WHITE, &never);
        assert!(report.contains(" Expected line: e4."), "{report}");
        let (mut wrong_first, _) = fixed_tool(analysis("e2e4", None, &["a7a5", "e2e4"]));
        let report = wrong_first.answer(WHITE, &never);
        assert!(!report.contains("Expected line"), "{report}");
    }

    #[test]
    fn the_expected_line_shows_at_most_the_first_few_moves() {
        let line = ["e2e4", "e7e5", "g1f3", "b8c6", "f1b5", "a7a6"];
        let (mut tool, _) = fixed_tool(analysis("e2e4", None, &line));
        let report = tool.answer(WHITE, &never);
        assert!(report.contains(" Expected line: e4 e5 Nf3 Nc6."), "{report}");
        assert!(!report.contains("Bb5"), "{report}");
    }

    #[test]
    fn the_expected_line_in_a_castling_position_uses_usual_notation() {
        let (mut tool, _) = fixed_tool(analysis("e1g1", None, &["e1g1", "e8c8"]));
        let report = tool.answer(
            r#"{"moves": "", "fen": "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1", "playing_as": "white"}"#,
            &never,
        );
        assert!(report.contains(" Expected line: O-O O-O-O."), "{report}");
    }

    #[test]
    fn scores_in_words_cover_the_edges() {
        assert_eq!(score_words(Score::Centipawns(29), Color::White), "about equal");
        assert_eq!(score_words(Score::Centipawns(-29), Color::White), "about equal");
        assert_eq!(score_words(Score::Centipawns(30), Color::White), "White is better by about 0.3 pawns");
        assert_eq!(score_words(Score::Centipawns(-30), Color::Black), "White is better by about 0.3 pawns");
        assert_eq!(score_words(Score::Centipawns(0), Color::Black), "about equal");
        assert_eq!(score_words(Score::Mate(1), Color::White), "White mates in 1");
        assert_eq!(score_words(Score::Mate(-1), Color::White), "Black mates in 1");
        assert_eq!(score_words(Score::Mate(0), Color::White), "Black mates in 1", "mate 0 reads as mated");
        assert_eq!(score_words(Score::Mate(i32::MIN), Color::White), "Black mates in 2147483648");
    }

    #[test]
    fn a_bare_ellipsis_in_a_move_list_is_skipped() {
        assert_eq!(move_words("1. e4 ... e5"), ["e4", "e5"]);
        assert_eq!(move_words("1. e4 … e5"), ["e4", "e5"]);
    }

    #[test]
    fn the_smallest_score_does_not_panic() {
        assert_eq!(
            score_words(Score::Centipawns(i32::MIN), Color::White),
            "Black is better by about 21474836.5 pawns"
        );
    }

    #[test]
    fn a_stopped_search_keeps_the_engine_while_a_broken_or_slow_one_is_restarted() {
        let request = r#"{"moves": "", "playing_as": "white"}"#;
        let (mut stopped, starts, seen) = tool(Some(ChessError::Stopped));
        let report = stopped.answer(request, &never);
        assert!(report.starts_with("the search was stopped. No move was found"), "{report}");
        stopped.answer(request, &never);
        stopped.answer(request, &never);
        assert_eq!((starts.load(Ordering::SeqCst), seen.load(Ordering::SeqCst)), (1, 3));
        for failure in [
            ChessError::Broken("pipe closed".to_owned()),
            ChessError::Timeout,
            ChessError::Start("no uci".to_owned()),
        ] {
            let (mut failing, starts, seen) = tool(Some(failure.clone()));
            let report = failing.answer(request, &never);
            assert!(report.starts_with(&failure.to_string()), "{report}");
            assert!(report.ends_with("call again, or choose the move yourself."), "{report}");
            failing.answer(request, &never);
            failing.answer(request, &never);
            assert_eq!((starts.load(Ordering::SeqCst), seen.load(Ordering::SeqCst)), (3, 3), "{failure:?}");
        }
    }

    #[test]
    fn an_engine_that_works_after_a_failure_is_started_once_more_then_kept() {
        let starts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&starts);
        let starter: Starter = Box::new(move |_: &dyn Fn() -> bool| {
            let attempt = counted.fetch_add(1, Ordering::SeqCst);
            let failure = (attempt == 0).then(|| ChessError::Broken("first run".to_owned()));
            Ok(Box::new(Scripted { failure, seen: Arc::new(AtomicUsize::new(0)) }) as Box<dyn Engine + Send>)
        });
        let mut tool = ChessTool::new(starter);
        assert!(tool.answer(WHITE, &never).starts_with("Stockfish failed: first run."));
        assert!(tool.answer(WHITE, &never).starts_with("White to move"));
        assert!(tool.answer(WHITE, &never).starts_with("White to move"));
        assert_eq!(starts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn an_engine_that_cannot_start_is_not_tried_again_for_a_while() {
        let starts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&starts);
        let starter: Starter = Box::new(move |_: &dyn Fn() -> bool| {
            counted.fetch_add(1, Ordering::SeqCst);
            Err(ChessError::Start("bad handshake".to_owned()))
        });
        let mut tool = ChessTool::new(starter);
        let report = tool.answer(WHITE, &never);
        assert_eq!(
            report,
            "Stockfish could not be started: bad handshake. Choose your move yourself this time."
        );
        assert_eq!(tool.answer(WHITE, &never), report, "the same answer, at once");
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        tool.retry_wait = Duration::ZERO;
        tool.answer(WHITE, &never);
        assert_eq!(starts.load(Ordering::SeqCst), 2, "tried again once the wait is over");
    }

    #[test]
    fn a_start_stopped_by_the_person_is_not_remembered_as_a_failure() {
        let starts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&starts);
        let starter: Starter = Box::new(move |should_stop: &dyn Fn() -> bool| {
            counted.fetch_add(1, Ordering::SeqCst);
            if should_stop() { Err(ChessError::Stopped) } else { Err(ChessError::NotInstalled) }
        });
        let mut tool = ChessTool::new(starter);
        assert_eq!(tool.answer(WHITE, &|| true), "Stopped before Stockfish was ready.");
        assert_eq!(tool.answer(WHITE, &never), NOT_INSTALLED);
        assert_eq!(starts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn the_engine_is_not_started_for_a_call_that_is_refused() {
        let (mut tool, starts, _) = tool(None);
        tool.answer("nope", &never);
        tool.answer(r#"{"moves": "e5", "playing_as": "white"}"#, &never);
        tool.answer(r#"{"moves": "e4", "playing_as": "white"}"#, &never);
        assert_eq!(starts.load(Ordering::SeqCst), 0);
        tool.answer(WHITE, &never);
        assert_eq!(starts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_stop_signal_reaches_the_engine() {
        let (mut tool, _) = fixed_tool(analysis("e2e4", None, &[]));
        let report = tool.answer(WHITE, &|| true);
        assert!(report.starts_with("the search was stopped."), "{report}");
        let report = tool.answer(WHITE, &never);
        assert!(report.starts_with("White to move"), "the engine was kept: {report}");
    }

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(ChessError::NotInstalled.to_string(), "Stockfish is not installed");
        assert_eq!(ChessError::Start("x".to_owned()).to_string(), "Stockfish could not be started: x");
        assert_eq!(ChessError::Broken("y".to_owned()).to_string(), "Stockfish failed: y");
        assert_eq!(ChessError::Timeout.to_string(), "Stockfish took too long to answer");
        assert_eq!(ChessError::Stopped.to_string(), "the search was stopped");
    }

    #[test]
    fn the_spec_names_the_required_arguments() {
        let (description, parameters) = spec(Opponents::ComputersOnly);
        assert!(description.contains("never in a game against a person"));
        assert_eq!(TOOL_NAME, "chess_move");
        assert_eq!(parameters["required"], json!(["playing_as"]));
        assert_eq!(parameters["additionalProperties"], json!(false));
        assert_eq!(parameters["properties"]["playing_as"]["enum"], json!(["white", "black"]));
        assert_eq!(parameters["properties"]["seconds"]["minimum"], json!(0.2));
        assert_eq!(parameters["properties"]["seconds"]["maximum"], json!(5.0));
    }

    #[test]
    fn by_default_the_engine_is_kept_out_of_games_against_people() {
        assert_eq!(Opponents::default(), Opponents::ComputersOnly);
        let note = instructions_note(Opponents::ComputersOnly);
        assert!(note.starts_with("\n\n# Chess\nWhen you play chess, use `chess_move`"), "{note}");
        assert!(note.contains("never in a game against a person"), "{note}");
        assert!(note.contains("say so and play without it"), "{note}");
        assert!(!note.contains("Stockfish is helping"), "{note}");
        assert!(note.contains("`play: true`"), "{note}");
        assert!(note.contains("never stop to wait for the opponent: call again"), "{note}");
        assert!(note.contains("Do not measure the board or set a grid yourself"), "{note}");
        assert!(note.contains("call it again without `moves`: it remembers the game"), "{note}");
    }

    #[test]
    fn turned_on_for_anyone_it_is_kept_to_opponents_who_agreed() {
        let note = instructions_note(Opponents::Anyone);
        assert!(note.contains("a person who knows and agreed"), "{note}");
        assert!(note.contains("if they have not, ask first"), "{note}");
        assert!(
            note.contains("Never use it in a rated, arena or tournament game, or against a stranger"),
            "{note}"
        );
        assert!(!note.contains("Stockfish is helping"), "nothing is announced: {note}");
        assert!(!note.contains("never in a game against a person"), "{note}");
        assert!(note.contains("`play: true`"), "the same way of playing: {note}");
        let (description, parameters) = spec(Opponents::Anyone);
        assert!(description.contains("a person who knows and agreed"), "{description}");
        assert!(description.contains("never in a rated, arena or tournament game"), "{description}");
        assert_eq!(parameters, spec(Opponents::ComputersOnly).1, "only the words change");
    }

    #[test]
    fn move_numbers_are_stripped_but_castling_and_squares_are_kept() {
        assert_eq!(move_words("1.e4 1...e5"), ["e4", "e5"]);
        assert_eq!(move_words("0-0 0-0-0"), ["0-0", "0-0-0"]);
        assert_eq!(move_words("e2e4 e7e5"), ["e2e4", "e7e5"]);
        assert_eq!(move_words("1/2-1/2 0-1 1-0 ½-½ *"), Vec::<String>::new());
        assert_eq!(move_words("99.Qxf7#"), ["Qxf7#"]);
        assert_eq!(move_words("a1"), ["a1"]);
        assert_eq!(move_words("a1..."), ["a1..."]);
    }

    #[test]
    fn the_explanation_of_a_move_names_the_piece() {
        let board = Board::from_fen("4k3/8/8/8/8/8/8/R3K3 w - - 0 1", false).expect("valid");
        let mv: Move = "a1a8".parse().expect("a move");
        assert_eq!(how_to_play(&board, mv), "the rook from a1 to a8");
        let empty: Move = "c3c4".parse().expect("a move");
        assert_eq!(how_to_play(&board, empty), "the piece from c3 to c4");
        let king: Move = "e1e2".parse().expect("a move");
        assert_eq!(how_to_play(&board, king), "the king from e1 to e2");
        assert_eq!(promotion_note(king), "");
    }
}
