//! Chess evaluation: the real realtime model, in text mode, plays White against Stockfish at
//! a low skill level, on a game described in words (the move list and where every piece
//! stands), once with the chess tool and once without. A full-strength Stockfish scores the
//! final position. It needs Stockfish installed and spends tokens, so it runs on demand only:
//!
//! ```text
//! OPENAI_API_KEY=... cargo run -q -p osd-chess --example chess_eval [-- GAMES]
//! ```
//!
//! `OSD_MODEL` picks another model, `OSD_CHESS_MOVES` how many moves the model plays (12),
//! `OSD_OPPONENT_SKILL` the opponent's Stockfish skill level from 0 to 20 (3), and
//! `OSD_SKIP_BASELINE` skips the games without the tool.

// The report on standard output is what this tool is for.
#![allow(clippy::print_stdout)]

use cozy_chess::{Board, Color, GameStatus, Move, Piece, Square};
use osd_chess::stockfish::{self, Stockfish};
use osd_chess::uci::Score;
use osd_chess::{ChessTool, Engine, Position, notation};
use osd_engine::protocol::{SessionSettings, ToolSpec, Usage};
use osd_engine::realtime::{ApiKey, RealtimeConfig, run};
use osd_engine::{EngineEvent, EngineInput, instructions};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::unbounded_channel;

/// What the model is told about this test before the request.
const TEST_NOTE: &str = "This is a test without a real screen, and there are no pictures. \
    Each `act` result describes the screen in words instead: treat that description as the picture. \
    The chess board is already named `board` with `grid` (a1 bottom-left, you play White). \
    The screen now: ";
/// Longest a game may run.
const GAME_TIME: Duration = Duration::from_secs(420);
/// How long the opponent thinks per move.
const OPPONENT_THINK: Duration = Duration::from_millis(200);
/// How long the judge thinks about the final position.
const JUDGE_THINK: Duration = Duration::from_secs(2);
/// Reminders sent in a row while the model does not move.
const MAX_IDLE_NUDGES: u32 = 4;

/// The game as the eval's "screen" shows it.
struct Game {
    board: Board,
    moves: Vec<String>,
    /// The same moves as `moves`, for the engines, which need the whole game.
    played: Vec<Move>,
    /// The square of a piece picked up by a click, waiting for the click on its target.
    picked: Option<Square>,
    model_moves: u32,
    illegal_attempts: u32,
    opponent: Stockfish,
}

impl Game {
    fn new(opponent: Stockfish) -> Self {
        Self {
            board: Board::default(),
            moves: Vec::new(),
            played: Vec::new(),
            picked: None,
            model_moves: 0,
            illegal_attempts: 0,
            opponent,
        }
    }

    /// The game so far, as the engines take it.
    fn position(&self) -> Position {
        Position { start: Board::default(), moves: self.played.clone(), board: self.board.clone() }
    }

    fn is_over(&self) -> bool {
        self.board.status() != GameStatus::Ongoing
    }

    /// The move list as the page writes it.
    fn move_list(&self) -> String {
        if self.moves.is_empty() {
            return "(no moves yet)".to_owned();
        }
        self.moves
            .chunks(2)
            .enumerate()
            .map(|(index, pair)| format!("{}. {}", index + 1, pair.join(" ")))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Where every piece stands, as the picture would show it.
    fn pieces(&self, color: Color) -> String {
        let mut placed = Vec::new();
        for piece in [Piece::King, Piece::Queen, Piece::Rook, Piece::Bishop, Piece::Knight, Piece::Pawn] {
            for square in self.board.colored_pieces(color, piece) {
                placed.push(format!("{} {square}", format!("{piece:?}").to_lowercase()));
            }
        }
        placed.join(", ")
    }

    fn describe(&self) -> String {
        let state = match self.board.status() {
            GameStatus::Won => format!("Checkmate: {} won.", notation::side_name(!self.board.side_to_move())),
            GameStatus::Drawn => "The game is a draw.".to_owned(),
            GameStatus::Ongoing if !self.board.checkers().is_empty() => {
                "Your move; you are in check.".to_owned()
            }
            GameStatus::Ongoing => "Your move.".to_owned(),
        };
        format!(
            "Lichess, a game against the computer; you play White. Move list: {}. White pieces: {}. Black pieces: {}. {state}",
            self.move_list(),
            self.pieces(Color::White),
            self.pieces(Color::Black)
        )
    }

    /// One command line, as the screen would take it: drags and clicks on `board:` cells
    /// move pieces; anything else does nothing here.
    fn apply(&mut self, line: &str) -> Result<(), String> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let verb = words.first().map(|word| word.to_ascii_lowercase()).unwrap_or_default();
        let mut cells = Vec::new();
        for word in &words {
            if let Some((grid, cell)) = word.split_once(':') {
                if grid != "board" {
                    return Err(format!("there is no grid named `{grid}`"));
                }
                cells.push(cell.parse::<Square>().map_err(|_| format!("`{cell}` is not a cell of `board`"))?);
            }
        }
        match (verb.as_str(), cells.as_slice()) {
            ("drag", [from, to]) => {
                self.picked = None;
                self.try_move(*from, *to);
            }
            ("click", [square]) => match self.picked.take() {
                Some(from) if from != *square => self.try_move(from, *square),
                Some(_) => {}
                None if self.board.color_on(*square) == Some(Color::White) => self.picked = Some(*square),
                None => {}
            },
            _ => {}
        }
        Ok(())
    }

    /// A move by the model; an illegal one snaps back, as on the page.
    fn try_move(&mut self, from: Square, to: Square) {
        if self.is_over() || self.board.side_to_move() != Color::White {
            self.illegal_attempts += 1;
            return;
        }
        // The page asks what a pawn becomes; this test always takes a queen.
        let is_last_rank =
            self.board.piece_on(from) == Some(Piece::Pawn) && to.rank() == cozy_chess::Rank::Eighth;
        let mv = Move { from, to, promotion: is_last_rank.then_some(Piece::Queen) };
        if !notation::legal_moves(&self.board).contains(&mv) {
            self.illegal_attempts += 1;
            return;
        }
        self.play(mv);
        self.model_moves += 1;
        if !self.is_over() {
            let never = || false;
            if let Ok(reply) = self.opponent.analyse(&self.position(), OPPONENT_THINK, &never) {
                self.play(reply.best);
            }
        }
    }

    fn play(&mut self, mv: Move) {
        self.moves.push(notation::san(&self.board, mv));
        if notation::play(&mut self.board, mv).is_ok() {
            self.played.push(mv);
        }
    }
}

/// How one game went.
struct Outcome {
    label: &'static str,
    model_moves: u32,
    illegal_attempts: u32,
    tool_calls: u32,
    followed: u32,
    /// Moves the tool played itself, with `play`.
    played_by_tool: u32,
    seconds: f64,
    usage: Usage,
    result: String,
    moves: String,
}

/// The `act` result: how the lines went, then the screen.
fn act_report(results: &[(String, Result<(), String>)], screen: &str) -> String {
    let ran = results.iter().take_while(|(_, result)| result.is_ok()).count();
    let mut report =
        match results.iter().find_map(|(line, result)| result.as_ref().err().map(|error| (line, error))) {
            None => format!("All {ran} commands ran."),
            Some((line, error)) => {
                format!("{ran} commands ran, then `{line}` failed: {error}. The rest were skipped.")
            }
        };
    report.push_str("\nThe screen now: ");
    report.push_str(screen);
    report
}

/// The move a tool answer advises, as its `drag` gives it.
fn advised_move(report: &str) -> Option<(String, String)> {
    let rest = report.split("`drag board:").nth(1)?;
    let (from, rest) = rest.split_once(" board:")?;
    let to = rest.split('`').next()?;
    Some((from.to_owned(), to.to_owned()))
}

/// The final position in words, from White's view, by a full-strength engine.
fn judge(game: &Game, judge: &mut Stockfish) -> String {
    match game.board.status() {
        GameStatus::Won => {
            return format!("checkmate, {} won", notation::side_name(!game.board.side_to_move()));
        }
        GameStatus::Drawn => return "draw".to_owned(),
        GameStatus::Ongoing => {}
    }
    let never = || false;
    let Ok(analysis) = judge.analyse(&game.position(), JUDGE_THINK, &never) else {
        return "not judged".to_owned();
    };
    let white = |value: i32| if game.board.side_to_move() == Color::White { value } else { -value };
    match analysis.score {
        Some(Score::Centipawns(value)) => format!("White {:+.1} pawns", f64::from(white(value)) / 100.0),
        Some(Score::Mate(moves)) => {
            let moves = white(moves);
            if moves > 0 { format!("White mates in {moves}") } else { format!("Black mates in {}", -moves) }
        }
        None => "not judged".to_owned(),
    }
}

fn start_engine(path: &std::path::Path) -> Result<Stockfish, Box<dyn std::error::Error>> {
    Ok(Stockfish::start(path, &|| false)?)
}

#[allow(clippy::too_many_lines)]
async fn play_game(
    label: &'static str,
    with_tool: bool,
    api_key: &str,
    model: &str,
    target_moves: u32,
    opponent: Stockfish,
) -> (Outcome, Game) {
    let mut settings_instructions = instructions::build(1280, 828, false);
    let mut tools = Vec::new();
    if with_tool {
        let (description, parameters) = osd_chess::spec(osd_chess::Opponents::ComputersOnly);
        tools.push(ToolSpec { name: osd_chess::TOOL_NAME.to_owned(), description, parameters });
        settings_instructions.push_str(&osd_chess::instructions_note(osd_chess::Opponents::ComputersOnly));
    }
    let config = RealtimeConfig {
        api_key: ApiKey::new(api_key),
        model: model.to_owned(),
        settings: SessionSettings {
            instructions: settings_instructions,
            voice: "marin".to_owned(),
            language: osd_engine::language::Language::English,
            is_text_only: true,
            tools,
        },
        max_session: None,
    };
    let (inputs, engine_inputs) = unbounded_channel();
    let (engine_events, mut events) = unbounded_channel();
    let session = tokio::spawn(run(config, engine_inputs, engine_events));
    let send = |input: EngineInput| {
        let _ = inputs.send(input);
    };
    let started = Instant::now();
    let mut game = Game::new(opponent);
    let mut coach = ChessTool::with_stockfish();
    let mut outcome = Outcome {
        label,
        model_moves: 0,
        illegal_attempts: 0,
        tool_calls: 0,
        followed: 0,
        played_by_tool: 0,
        seconds: 0.0,
        usage: Usage::default(),
        result: String::new(),
        moves: String::new(),
    };
    let mut advice: Option<(String, String)> = None;
    let mut lines: HashMap<String, Vec<String>> = HashMap::new();
    let mut had_call = false;
    let mut idle_nudges = 0_u32;
    let mut moves_at_last_nudge = 0;
    let is_done = |game: &Game| game.is_over() || game.model_moves >= target_moves;
    let deadline = tokio::time::sleep(GAME_TIME);
    tokio::pin!(deadline);
    loop {
        let event = tokio::select! {
            event = events.recv() => match event { Some(event) => event, None => break },
            () = &mut deadline => break,
        };
        match event {
            EngineEvent::Ready => {
                send(EngineInput::Context(format!("{TEST_NOTE}{}", game.describe())));
                send(EngineInput::Text(format!(
                    "Play this chess game as White against the computer, as well as you can: make {target_moves} moves, then stop and tell me how it stands."
                )));
            }
            EngineEvent::CommandLine { call_id, line } => lines.entry(call_id).or_default().push(line),
            EngineEvent::CallFinished { call_id, .. } => {
                had_call = true;
                let before = game.moves.len();
                let mut results = Vec::new();
                for line in lines.remove(&call_id).unwrap_or_default() {
                    // The model's own move is the first one this call adds.
                    let is_first_move = game.moves.len() == before;
                    let result = game.apply(&line);
                    if is_first_move && game.moves.len() > before {
                        let played = &game.moves[before];
                        let mut replay = Board::default();
                        for word in &game.moves[..before] {
                            if let Ok(mv) = notation::parse_move(&replay, word) {
                                let _ = notation::play(&mut replay, mv);
                            }
                        }
                        if let (Some((from, to)), Ok(mv)) =
                            (advice.take(), notation::parse_move(&replay, played))
                            && mv.from.to_string() == from
                            && mv.to.to_string() == to
                        {
                            outcome.followed += 1;
                        }
                    }
                    let is_failed = result.is_err();
                    results.push((line, result));
                    if is_failed {
                        break;
                    }
                }
                send(EngineInput::CallResult {
                    call_id,
                    report: act_report(&results, &game.describe()),
                    watch_frames: Vec::new(),
                    picture: None,
                    zoom: None,
                    should_reply: !is_done(&game),
                });
                if is_done(&game) {
                    break;
                }
            }
            EngineEvent::ToolCall { call_id, name, arguments } => {
                had_call = true;
                outcome.tool_calls += 1;
                let never = || false;
                let answer = if name == osd_chess::TOOL_NAME {
                    coach.respond(&arguments, &never)
                } else {
                    osd_chess::Answer { report: "Unknown tool.".to_owned(), play: None }
                };
                // With `play`, the move is played as the app plays it: like a one-line batch,
                // whose result follows the engine's report.
                let report = match answer.play {
                    Some(play) if play.board == "board" => {
                        let line = format!("drag board:{} board:{}", play.from, play.to);
                        let before = game.model_moves;
                        let result = game.apply(&line);
                        let said = if game.model_moves > before {
                            outcome.played_by_tool += 1;
                            format!("Played for you with `{line}`.")
                        } else {
                            format!("Not played with `{line}`: see below.")
                        };
                        format!(
                            "{}\n\n{said}\n\n{}",
                            answer.report,
                            act_report(&[(line, result)], &game.describe())
                        )
                    }
                    Some(play) => format!(
                        "{}\n\nNot played: no board is named `{}` yet. Name it with `grid`, then play `drag {2}:{3} {2}:{4}` yourself.",
                        answer.report, play.board, play.board, play.from, play.to
                    ),
                    None => {
                        advice = advised_move(&answer.report);
                        answer.report
                    }
                };
                send(EngineInput::CallResult {
                    call_id,
                    report,
                    watch_frames: Vec::new(),
                    picture: None,
                    zoom: None,
                    should_reply: !is_done(&game),
                });
                if is_done(&game) {
                    break;
                }
            }
            EngineEvent::Usage(usage) => {
                outcome.usage.input += usage.input;
                outcome.usage.output += usage.output;
            }
            EngineEvent::ResponseDone { status, is_followup_requested } => {
                let is_idle =
                    !std::mem::take(&mut had_call) && !is_followup_requested && status == "completed";
                if !is_idle || is_done(&game) {
                    continue;
                }
                if game.model_moves == moves_at_last_nudge {
                    idle_nudges += 1;
                } else {
                    idle_nudges = 1;
                    moves_at_last_nudge = game.model_moves;
                }
                if idle_nudges > MAX_IDLE_NUDGES {
                    break;
                }
                send(EngineInput::Remind(format!("It is your move: keep playing. {}", game.describe())));
            }
            EngineEvent::Error(message) => eprintln!("  service error: {message}"),
            _ => {}
        }
    }
    drop(inputs);
    let _ = session.await;
    outcome.seconds = started.elapsed().as_secs_f64();
    outcome.model_moves = game.model_moves;
    outcome.illegal_attempts = game.illegal_attempts;
    outcome.moves = game.move_list();
    (outcome, game)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let games: u32 = std::env::args().nth(1).map(|games| games.parse()).transpose()?.unwrap_or(1);
    let api_key = std::env::var("OPENAI_API_KEY").map_err(|_| "set OPENAI_API_KEY")?;
    let model = std::env::var("OSD_MODEL").unwrap_or_else(|_| "gpt-realtime-2.1".to_owned());
    let target_moves: u32 =
        std::env::var("OSD_CHESS_MOVES").ok().map(|moves| moves.parse()).transpose()?.unwrap_or(12);
    let skill: u32 =
        std::env::var("OSD_OPPONENT_SKILL").ok().map(|skill| skill.parse()).transpose()?.unwrap_or(3);
    let is_baseline_skipped = std::env::var_os("OSD_SKIP_BASELINE").is_some();
    let path = stockfish::find().ok_or("Stockfish is not installed: brew install stockfish")?;
    let mut judge_engine = start_engine(&path)?;
    for game_number in 1..=games {
        for (label, with_tool) in [("with tool", true), ("no tool", false)] {
            if !with_tool && is_baseline_skipped {
                continue;
            }
            let mut opponent = start_engine(&path)?;
            opponent.set_option("Skill Level", &skill.min(20).to_string())?;
            let (mut outcome, game) =
                play_game(label, with_tool, &api_key, &model, target_moves, opponent).await;
            outcome.result = judge(&game, &mut judge_engine);
            println!(
                "game {game_number} | {:<9} | {:>2} moves, {:>2} illegal tries, {:>2} tool calls, {:>2} played by the tool, {:>2} advice followed | {:>5.1} s ({:.1} s a move) | {:>6} in, {:>5} out tokens | {}",
                outcome.label,
                outcome.model_moves,
                outcome.illegal_attempts,
                outcome.tool_calls,
                outcome.played_by_tool,
                outcome.followed,
                outcome.seconds,
                outcome.seconds / f64::from(outcome.model_moves.max(1)),
                outcome.usage.input,
                outcome.usage.output,
                outcome.result
            );
            println!("    {}", outcome.moves);
        }
    }
    Ok(())
}
