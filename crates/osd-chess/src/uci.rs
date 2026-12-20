//! The text Stockfish reads and writes (the Universal Chess Interface): commands built, and
//! its `info` and `bestmove` lines read. Pure: nothing here does I/O.
//!
//! Only positions the app built itself are sent, written out by the chess library, so no
//! text from the model can reach the engine as a command.

use crate::Position;
use cozy_chess::Move;
use std::time::Duration;

/// How good the position is for the side to move, as the engine scores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Score {
    /// An advantage in hundredths of a pawn; negative when the other side is better.
    Centipawns(i32),
    /// Mate in this many moves; negative when the side to move is the one mated.
    Mate(i32),
}

/// What the engine found in a position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Analysis {
    /// The move it would play, in the usual form (`e1g1` for castling).
    pub best: Move,
    /// Its score of the position, from the side to move, when it gave one.
    pub score: Option<Score>,
    /// How many moves deep it searched.
    pub depth: u32,
    /// The line it expects, starting with `best`, in engine notation.
    pub line: Vec<String>,
}

/// The command that sets the position: where the game started and every move since, so
/// the engine sees repetitions.
pub fn position_command(position: &Position) -> String {
    let mut command = format!("position fen {}", position.start);
    if !position.moves.is_empty() {
        command.push_str(" moves");
        for mv in &position.moves {
            command.push(' ');
            command.push_str(&mv.to_string());
        }
    }
    command
}

/// The command that searches for `think`, at least a tenth of a second.
pub fn go_command(think: Duration) -> String {
    format!("go movetime {}", think.as_millis().max(100))
}

/// What one `info` line says about the main line: depth, score and moves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Info {
    /// Depth searched.
    pub depth: Option<u32>,
    /// The score; `None` for a bound, which is not the engine's last word.
    pub score: Option<Score>,
    /// The line it expects.
    pub line: Vec<String>,
}

/// Reads an `info` line, or `None` when it says nothing about the main line (a string,
/// a current move, or a second line of a multi-line search).
pub fn parse_info(line: &str) -> Option<Info> {
    let mut words = line.split_whitespace();
    if words.next() != Some("info") {
        return None;
    }
    let words: Vec<&str> = words.collect();
    if words.first() == Some(&"string") {
        return None;
    }
    let mut info = Info::default();
    let mut index = 0;
    let mut has_main_fields = false;
    while index < words.len() {
        match words[index] {
            "depth" => {
                info.depth = words.get(index + 1).and_then(|word| word.parse().ok());
                index += 2;
            }
            "multipv" => {
                if words.get(index + 1) != Some(&"1") {
                    return None;
                }
                index += 2;
            }
            "score" => {
                let value = words.get(index + 2).and_then(|word| word.parse::<i32>().ok());
                info.score = match (words.get(index + 1), value) {
                    (Some(&"cp"), Some(value)) => Some(Score::Centipawns(value)),
                    (Some(&"mate"), Some(value)) => Some(Score::Mate(value)),
                    _ => None,
                };
                has_main_fields = true;
                // A score without its number skips only the words it has, not what follows.
                index += if value.is_some() { 3 } else { 2 };
                if matches!(words.get(index), Some(&"lowerbound" | &"upperbound")) {
                    info.score = None;
                    index += 1;
                }
            }
            "pv" => {
                info.line = words[index + 1..].iter().map(|word| (*word).to_owned()).collect();
                has_main_fields = true;
                break;
            }
            _ => index += 1,
        }
    }
    has_main_fields.then_some(info)
}

/// The move in a `bestmove` line: `Some(None)` when the engine has none (`(none)`, the game
/// being over), `None` when the line is not a `bestmove` line.
pub fn parse_bestmove(line: &str) -> Option<Option<String>> {
    let mut words = line.split_whitespace();
    if words.next() != Some("bestmove") {
        return None;
    }
    Some(words.next().filter(|word| *word != "(none)").map(str::to_owned))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cozy_chess::Board;

    #[test]
    fn the_position_is_sent_as_the_librarys_own_fen() {
        assert_eq!(
            position_command(&Position::new(Board::default(), Vec::new()).expect("legal")),
            "position fen rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1"
        );
        assert_eq!(go_command(Duration::from_millis(1500)), "go movetime 1500");
        assert_eq!(go_command(Duration::ZERO), "go movetime 100");
    }

    #[test]
    fn an_info_line_gives_depth_score_and_line() {
        let info = parse_info(
            "info depth 18 seldepth 25 multipv 1 score cp 35 nodes 1200 nps 900000 time 120 pv e2e4 e7e5 g1f3",
        )
        .expect("main line");
        assert_eq!(info.depth, Some(18));
        assert_eq!(info.score, Some(Score::Centipawns(35)));
        assert_eq!(info.line, ["e2e4", "e7e5", "g1f3"]);
        let mate = parse_info("info depth 5 score mate -2 pv h7h6 d1h5").expect("main line");
        assert_eq!(mate.score, Some(Score::Mate(-2)));
    }

    #[test]
    fn other_info_lines_are_ignored() {
        assert_eq!(parse_info("info string NNUE evaluation using nn-1.nnue"), None);
        assert_eq!(parse_info("info depth 12 currmove e2e4 currmovenumber 1"), None);
        assert_eq!(parse_info("info depth 12 multipv 2 score cp 10 pv d2d4"), None);
        assert_eq!(parse_info("bestmove e2e4"), None);
        let bound = parse_info("info depth 9 score cp 50 lowerbound pv e2e4").expect("main line");
        assert_eq!(bound.score, None, "a bound is not the final score");
        assert_eq!(bound.line, ["e2e4"]);
    }

    #[test]
    fn a_bestmove_line_gives_the_move_or_none() {
        assert_eq!(parse_bestmove("bestmove e2e4 ponder e7e5"), Some(Some("e2e4".to_owned())));
        assert_eq!(parse_bestmove("bestmove (none)"), Some(None));
        assert_eq!(parse_bestmove("bestmove"), Some(None));
        assert_eq!(parse_bestmove("info depth 1"), None);
    }

    #[test]
    fn a_mate_score_of_zero_is_read() {
        let info = parse_info("info depth 1 score mate 0 pv").expect("main line");
        assert_eq!(info.score, Some(Score::Mate(0)));
        assert!(info.line.is_empty());
    }

    #[test]
    fn negative_and_large_scores_are_read() {
        let info = parse_info("info depth 3 score cp -1234 pv e2e4").expect("main line");
        assert_eq!(info.score, Some(Score::Centipawns(-1234)));
        let overflow = parse_info("info depth 3 score cp 99999999999 pv e2e4").expect("main line");
        assert_eq!(overflow.score, None, "a number that does not fit is not a score");
        assert_eq!(overflow.line, ["e2e4"]);
    }

    #[test]
    fn a_score_with_no_number_is_no_score() {
        let truncated = parse_info("info depth 4 score mate").expect("has a score keyword");
        assert_eq!(truncated.score, None);
        assert_eq!(truncated.depth, Some(4));
        let kind_only = parse_info("info score").expect("has a score keyword");
        assert_eq!(kind_only.score, None);
        let unknown = parse_info("info depth 4 score wdl 10 pv e2e4").expect("main line");
        assert_eq!(unknown.score, None);
    }

    #[test]
    fn a_missing_depth_number_is_no_depth() {
        let info = parse_info("info depth score cp 20 pv e2e4").expect("main line");
        assert_eq!(info.depth, None);
        assert_eq!(info.line, ["e2e4"]);
        assert_eq!(parse_info("info depth"), None);
        assert_eq!(parse_info("info depth abc"), None);
    }

    #[test]
    fn a_missing_score_number_keeps_the_line_after_it() {
        let info = parse_info("info depth 10 score cp pv e2e4 e7e5").expect("main line");
        assert_eq!(info.score, None);
        assert_eq!(info.line, ["e2e4", "e7e5"], "the pv is still the engine's line");
    }

    #[test]
    fn a_line_with_moves_but_no_score_is_still_the_main_line() {
        let info = parse_info("info depth 7 pv e2e4 e7e5").expect("main line");
        assert_eq!(info.score, None);
        assert_eq!(info.depth, Some(7));
        assert_eq!(info.line, ["e2e4", "e7e5"]);
        let empty = parse_info("info pv").expect("main line");
        assert!(empty.line.is_empty());
    }

    #[test]
    fn an_info_line_without_main_fields_is_ignored() {
        assert_eq!(parse_info("info"), None);
        assert_eq!(parse_info("info depth 3 seldepth 4 nodes 100 nps 5000 time 3"), None);
        assert_eq!(parse_info("info hashfull 12 tbhits 0"), None);
        assert_eq!(parse_info(""), None);
        assert_eq!(parse_info("   "), None);
        assert_eq!(parse_info("information score cp 5 pv e2e4"), None);
        assert_eq!(parse_info("INFO score cp 5 pv e2e4"), None);
    }

    #[test]
    fn only_the_first_line_of_a_multi_line_search_counts() {
        assert_eq!(parse_info("info depth 12 multipv 10 score cp 10 pv d2d4"), None);
        assert_eq!(parse_info("info depth 12 multipv score cp 10 pv d2d4"), None);
        assert!(parse_info("info depth 12 multipv 1 score cp 10 pv d2d4").is_some());
    }

    #[test]
    fn an_upper_bound_is_not_a_final_score_either() {
        let bound = parse_info("info depth 9 score mate 3 upperbound pv e2e4").expect("main line");
        assert_eq!(bound.score, None);
        assert_eq!(bound.line, ["e2e4"]);
    }

    #[test]
    fn extra_spaces_and_tabs_between_words_are_fine() {
        let info =
            parse_info("  info \t depth   6   score   cp   -7   pv   e2e4\te7e5  ").expect("main line");
        assert_eq!((info.depth, info.score), (Some(6), Some(Score::Centipawns(-7))));
        assert_eq!(info.line, ["e2e4", "e7e5"]);
    }

    #[test]
    fn a_very_long_line_is_read_in_full() {
        let moves = "e2e4 ".repeat(20_000);
        let line = format!("info depth 99 score cp 1 pv {moves}");
        let info = parse_info(&line).expect("main line");
        assert_eq!(info.line.len(), 20_000);
        assert_eq!(info.depth, Some(99));
        let noise = format!("info string {}", "x".repeat(100_000));
        assert_eq!(parse_info(&noise), None);
    }

    #[test]
    fn a_bestmove_line_may_carry_extra_words() {
        assert_eq!(parse_bestmove("bestmove e2e4"), Some(Some("e2e4".to_owned())));
        assert_eq!(
            parse_bestmove("bestmove   e2e4   ponder   e7e5   extra words"),
            Some(Some("e2e4".to_owned()))
        );
        assert_eq!(parse_bestmove("  bestmove e7e8q"), Some(Some("e7e8q".to_owned())));
        assert_eq!(parse_bestmove("bestmove (none) ponder e7e5"), Some(None));
        assert_eq!(parse_bestmove("bestmove\te1g1\tponder\ta7a6"), Some(Some("e1g1".to_owned())));
    }

    #[test]
    fn a_line_that_only_starts_like_bestmove_is_not_one() {
        assert_eq!(parse_bestmove("bestmovee2e4"), None);
        assert_eq!(parse_bestmove("Bestmove e2e4"), None);
        assert_eq!(parse_bestmove(""), None);
        assert_eq!(parse_bestmove("readyok"), None);
        assert_eq!(parse_bestmove("info string bestmove e2e4"), None);
    }

    #[test]
    fn a_bestmove_of_nothing_but_spaces_is_none() {
        assert_eq!(parse_bestmove("bestmove    "), Some(None));
    }

    #[test]
    fn the_search_time_is_never_below_a_tenth_of_a_second() {
        assert_eq!(go_command(Duration::from_millis(99)), "go movetime 100");
        assert_eq!(go_command(Duration::from_micros(10)), "go movetime 100");
        assert_eq!(go_command(Duration::from_millis(100)), "go movetime 100");
        assert_eq!(go_command(Duration::from_secs(5)), "go movetime 5000");
        assert_eq!(go_command(Duration::from_secs_f64(0.2)), "go movetime 200");
    }

    #[test]
    fn the_position_command_carries_the_moves_made_so_far() {
        let moves = vec!["e2e4".parse().expect("a move"), "e7e5".parse().expect("a move")];
        let position = Position::new(Board::default(), moves).expect("legal");
        assert_eq!(
            position_command(&position),
            "position fen rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1 moves e2e4 e7e5"
        );
        assert!(!position_command(&position).contains('\n'), "one command per line");
        let castled = Position::new(
            Board::from_fen("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1", false).expect("valid"),
            vec!["e1g1".parse().expect("a move")],
        )
        .expect("legal");
        assert!(position_command(&castled).ends_with(" moves e1g1"), "castling in the usual form");
    }
}
