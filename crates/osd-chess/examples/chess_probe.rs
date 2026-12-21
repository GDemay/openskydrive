//! Asks the Stockfish installed on this Mac for moves in a few positions and prints the
//! tool's answers with their timing. Run: `cargo run -p osd-chess --example chess_probe`.

#![allow(clippy::print_stdout)]

use osd_chess::ChessTool;
use std::time::Instant;

fn main() {
    let calls = [
        r#"{"moves": "", "playing_as": "white"}"#,
        r#"{"moves": "1. e4 e5 2. Nf3 Nc6 3. Bc4 Nf6", "playing_as": "white", "seconds": 0.5}"#,
        r#"{"moves": "", "fen": "r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4", "playing_as": "white"}"#,
        r#"{"moves": "e4 e5 Qh5 Nc6 Bc4 Nf6", "playing_as": "white"}"#,
        r#"{"moves": "e4 e5 Nf3 Nc6 Bc4 Nf6 Qxf7", "playing_as": "black"}"#,
        r#"{"moves": "e4 e5 Nf3 Nc6 Bb5 a6 Ba4 Nf6 O-O", "playing_as": "black", "seconds": 2}"#,
    ];
    let mut tool = ChessTool::with_stockfish();
    let never = || false;
    for arguments in calls {
        let started = Instant::now();
        let answer = tool.answer(arguments, &never);
        println!("{arguments}\n  {:.2} s: {answer}\n", started.elapsed().as_secs_f64());
    }
}
