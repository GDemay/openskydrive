//! Moves as people write them (`Nf3`, `exd5`, `O-O`, `e8=Q+`) and as engines do (`g1f3`).
//! Pure: nothing here does I/O.
//!
//! The chess library writes castling as the king taking its own rook (`e1h1`); people and
//! Stockfish write it as the king's two-square step (`e1g1`). Every move that leaves this
//! module is in that usual form.

use cozy_chess::{Board, Color, File, GameStatus, Move, Piece, Square};

/// Why a written move could not be played.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveError {
    /// Not a move in any notation this module reads.
    Unreadable,
    /// A readable move that no legal move matches.
    Illegal,
    /// More than one legal move matches; the text must say which piece moves.
    Ambiguous,
    /// A pawn reaching the last rank without saying what it becomes.
    MissingPromotion,
}

/// Every legal move in `board`, in the usual form.
pub fn legal_moves(board: &Board) -> Vec<Move> {
    let mut moves = Vec::new();
    board.generate_moves(|piece_moves| {
        moves.extend(piece_moves.into_iter().map(|mv| usual_form(board, mv)));
        false
    });
    moves
}

/// True when `mv`, in the library's form, is a castling: the king onto its own rook.
fn is_castling(board: &Board, mv: Move) -> bool {
    board.piece_on(mv.from) == Some(Piece::King) && board.color_on(mv.to) == board.color_on(mv.from)
}

/// `mv` from the library's form to the usual one.
fn usual_form(board: &Board, mv: Move) -> Move {
    if !is_castling(board, mv) {
        return mv;
    }
    let file = if mv.to.file() > mv.from.file() { File::G } else { File::C };
    Move { from: mv.from, to: Square::new(file, mv.from.rank()), promotion: None }
}

/// `mv` from the usual form to the library's, or `None` when it is not legal in `board`.
fn library_form(board: &Board, mv: Move) -> Option<Move> {
    let mut found = None;
    board.generate_moves(|piece_moves| {
        found = piece_moves.into_iter().find(|candidate| usual_form(board, *candidate) == mv);
        found.is_some()
    });
    found
}

/// Plays `mv`, in the usual form, on `board`.
///
/// # Errors
/// Returns [`MoveError::Illegal`] when it is not a legal move there.
pub fn play(board: &mut Board, mv: Move) -> Result<(), MoveError> {
    let library = library_form(board, mv).ok_or(MoveError::Illegal)?;
    board.play_unchecked(library);
    Ok(())
}

/// The letter of a piece in standard notation; none for a pawn.
fn piece_letter(piece: Piece) -> Option<char> {
    match piece {
        Piece::Pawn => None,
        Piece::Knight => Some('N'),
        Piece::Bishop => Some('B'),
        Piece::Rook => Some('R'),
        Piece::Queen => Some('Q'),
        Piece::King => Some('K'),
    }
}

/// The piece a letter or figurine stands for: `N` or `♘` is a knight. Lower-case letters
/// are not pieces, since `b` is also a file.
fn piece_of(letter: char) -> Option<Piece> {
    match letter {
        'N' | '♘' | '♞' => Some(Piece::Knight),
        'B' | '♗' | '♝' => Some(Piece::Bishop),
        'R' | '♖' | '♜' => Some(Piece::Rook),
        'Q' | '♕' | '♛' => Some(Piece::Queen),
        'K' | '♔' | '♚' => Some(Piece::King),
        _ => None,
    }
}

fn file_char(file: File) -> char {
    char::from(file)
}

fn rank_char(square: Square) -> char {
    char::from(square.rank())
}

/// `mv`, legal in `board` and in the usual form, in standard notation, with `+` or `#`.
pub fn san(board: &Board, mv: Move) -> String {
    let Some(library) = library_form(board, mv) else {
        return mv.to_string();
    };
    let Some(piece) = board.piece_on(mv.from) else {
        return mv.to_string();
    };
    let mut text = String::new();
    if is_castling(board, library) {
        text.push_str(if mv.to.file() == File::G { "O-O" } else { "O-O-O" });
    } else {
        let is_capture =
            board.color_on(mv.to).is_some() || (piece == Piece::Pawn && mv.from.file() != mv.to.file());
        if let Some(letter) = piece_letter(piece) {
            text.push(letter);
            text.push_str(&disambiguation(board, mv, piece));
        } else if is_capture {
            text.push(file_char(mv.from.file()));
        }
        if is_capture {
            text.push('x');
        }
        text.push_str(&mv.to.to_string());
        if let Some(promotion) = mv.promotion.and_then(piece_letter) {
            text.push('=');
            text.push(promotion);
        }
    }
    let mut after = board.clone();
    after.play_unchecked(library);
    if !after.checkers().is_empty() {
        text.push(if after.status() == GameStatus::Won { '#' } else { '+' });
    }
    text
}

/// What tells `mv` apart from moves of another piece of the same kind to the same square:
/// nothing, the file, the rank, or both.
fn disambiguation(board: &Board, mv: Move, piece: Piece) -> String {
    let others: Vec<Square> = legal_moves(board)
        .into_iter()
        .filter(|other| {
            other.to == mv.to && other.from != mv.from && board.piece_on(other.from) == Some(piece)
        })
        // A castling never shares a destination with a king step in usual form, but a king
        // has only one square anyway.
        .map(|other| other.from)
        .collect();
    if others.is_empty() {
        return String::new();
    }
    if others.iter().all(|other| other.file() != mv.from.file()) {
        return file_char(mv.from.file()).to_string();
    }
    if others.iter().all(|other| other.rank() != mv.from.rank()) {
        return rank_char(mv.from).to_string();
    }
    mv.from.to_string()
}

/// Reads one move in standard notation (`Nf3`, `exd5`, `O-O`, `e8=Q`, figurines too) or in
/// engine notation (`g1f3`, `e7e8q`), and finds the legal move in `board` it names.
///
/// # Errors
/// Returns why the text names no single legal move.
pub fn parse_move(board: &Board, text: &str) -> Result<Move, MoveError> {
    let cleaned: String = text
        .trim()
        .trim_end_matches(['+', '#', '!', '?'])
        .replace("e.p.", "")
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    if cleaned.is_empty() {
        return Err(MoveError::Unreadable);
    }
    if let Ok(mv) = cleaned.to_ascii_lowercase().parse::<Move>()
        && cleaned.len() <= 5
        && cleaned.chars().next().is_some_and(|first| first.is_ascii_lowercase())
        && cleaned.chars().nth(1).is_some_and(|second| second.is_ascii_digit())
    {
        return engine_move(board, mv);
    }
    let castle = cleaned.replace('0', "O").to_ascii_uppercase();
    if castle == "O-O" || castle == "O-O-O" {
        return castling(board, castle == "O-O");
    }
    standard_move(board, &cleaned)
}

/// A move in engine notation, checked against the legal moves.
fn engine_move(board: &Board, mv: Move) -> Result<Move, MoveError> {
    let moves = legal_moves(board);
    if moves.contains(&mv) {
        return Ok(mv);
    }
    // `e7e8` for a pawn that must become something.
    if mv.promotion.is_none() && moves.iter().any(|legal| legal.from == mv.from && legal.to == mv.to) {
        return Err(MoveError::MissingPromotion);
    }
    Err(MoveError::Illegal)
}

/// The king's castling to the short (`O-O`) or the long side.
fn castling(board: &Board, is_short: bool) -> Result<Move, MoveError> {
    let king = board.king(board.side_to_move());
    let file = if is_short { File::G } else { File::C };
    let mv = Move { from: king, to: Square::new(file, king.rank()), promotion: None };
    let mut found = None;
    board.generate_moves(|piece_moves| {
        found = piece_moves
            .into_iter()
            .find(|candidate| is_castling(board, *candidate) && usual_form(board, *candidate) == mv);
        found.is_some()
    });
    found.map(|_| mv).ok_or(MoveError::Illegal)
}

/// A move in standard notation other than castling.
fn standard_move(board: &Board, text: &str) -> Result<Move, MoveError> {
    let mut characters: Vec<char> =
        text.chars().filter(|character| !matches!(character, 'x' | ':' | '-' | '=')).collect();
    let piece = match characters.first().copied().and_then(piece_of) {
        Some(piece) => {
            characters.remove(0);
            piece
        }
        None => Piece::Pawn,
    };
    // A promotion is the piece letter after the destination: `e8Q` once `=` is gone.
    let promotion = match characters.last().copied() {
        Some(letter) if piece == Piece::Pawn && !letter.is_ascii_digit() => {
            characters.pop();
            Some(piece_of(letter.to_ascii_uppercase()).ok_or(MoveError::Unreadable)?)
        }
        _ => None,
    };
    if characters.len() < 2 {
        return Err(MoveError::Unreadable);
    }
    let destination: String = characters[characters.len() - 2..].iter().collect();
    let to: Square = destination.parse().map_err(|_| MoveError::Unreadable)?;
    let hints = &characters[..characters.len() - 2];
    if hints.len() > 2 {
        return Err(MoveError::Unreadable);
    }
    let from_file = hints.iter().find(|hint| hint.is_ascii_lowercase()).copied();
    let from_rank = hints.iter().find(|hint| hint.is_ascii_digit()).copied();
    if hints.len() != usize::from(from_file.is_some()) + usize::from(from_rank.is_some()) {
        return Err(MoveError::Unreadable);
    }
    let candidates: Vec<Move> = legal_moves(board)
        .into_iter()
        .filter(|mv| {
            mv.to == to
                && board.piece_on(mv.from) == Some(piece)
                // Castling is written O-O, never as a king move.
                && library_form(board, *mv).is_some_and(|library| !is_castling(board, library))
                && from_file.is_none_or(|file| file_char(mv.from.file()) == file)
                && from_rank.is_none_or(|rank| rank_char(mv.from) == rank)
        })
        .collect();
    let matching: Vec<Move> = candidates.iter().copied().filter(|mv| mv.promotion == promotion).collect();
    match matching.as_slice() {
        [mv] => Ok(*mv),
        [] if promotion.is_none() && candidates.iter().any(|mv| mv.promotion.is_some()) => {
            Err(MoveError::MissingPromotion)
        }
        [] => Err(MoveError::Illegal),
        _ => Err(MoveError::Ambiguous),
    }
}

/// The side's name, as the reports say it.
pub fn side_name(color: Color) -> &'static str {
    match color {
        Color::White => "White",
        Color::Black => "Black",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(fen: &str) -> Board {
        Board::from_fen(fen, false).expect("a valid FEN")
    }

    fn moved(board: &Board, text: &str) -> String {
        parse_move(board, text).map(|mv| mv.to_string()).unwrap_or_else(|error| format!("{error:?}"))
    }

    #[test]
    fn opening_moves_are_read_in_both_notations() {
        let start = Board::default();
        assert_eq!(moved(&start, "e4"), "e2e4");
        assert_eq!(moved(&start, "Nf3"), "g1f3");
        assert_eq!(moved(&start, "g1f3"), "g1f3");
        assert_eq!(moved(&start, "♘f3"), "g1f3");
        assert_eq!(moved(&start, "e5"), "Illegal");
        assert_eq!(moved(&start, "Ke2"), "Illegal");
        assert_eq!(moved(&start, "hello"), "Unreadable");
        assert_eq!(moved(&start, ""), "Unreadable");
    }

    #[test]
    fn castling_is_the_kings_two_square_step_both_ways() {
        let ready = board("r3k2r/pppppppp/8/8/8/8/PPPPPPPP/R3K2R w KQkq - 0 1");
        assert_eq!(moved(&ready, "O-O"), "e1g1");
        assert_eq!(moved(&ready, "0-0-0"), "e1c1");
        assert_eq!(moved(&ready, "e1g1"), "e1g1");
        assert_eq!(moved(&ready, "e1h1"), "Illegal", "the library's own form is not accepted");
        assert_eq!(moved(&ready, "Kg1"), "Illegal", "castling is written O-O");
        let castle = parse_move(&ready, "O-O").expect("legal");
        assert_eq!(san(&ready, castle), "O-O");
        let mut after = ready.clone();
        play(&mut after, castle).expect("legal");
        assert_eq!(after.piece_on(Square::G1), Some(Piece::King));
        assert_eq!(after.piece_on(Square::F1), Some(Piece::Rook));
        assert!(legal_moves(&ready).contains(&castle));
    }

    #[test]
    fn captures_checks_and_mates_are_written_as_people_write_them() {
        let scholar = board("r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4");
        let mate = parse_move(&scholar, "Qxf7#").expect("legal");
        assert_eq!(mate.to_string(), "h5f7");
        assert_eq!(san(&scholar, mate), "Qxf7#");
        let check = board("4k3/8/8/8/8/8/8/R3K3 w - - 0 1");
        assert_eq!(san(&check, parse_move(&check, "Ra8").expect("legal")), "Ra8+");
        let pawns = board("4k3/8/8/3p4/4P3/8/8/4K3 w - - 0 1");
        assert_eq!(san(&pawns, parse_move(&pawns, "exd5").expect("legal")), "exd5");
        assert_eq!(moved(&pawns, "ed5"), "e4d5", "a capture without its x");
    }

    #[test]
    fn en_passant_is_a_capture() {
        let passant = board("4k3/8/8/3pP3/8/8/8/4K3 w - d6 0 1");
        let mv = parse_move(&passant, "exd6 e.p.").expect("legal");
        assert_eq!(mv.to_string(), "e5d6");
        assert_eq!(san(&passant, mv), "exd6");
    }

    #[test]
    fn a_promotion_must_say_what_the_pawn_becomes() {
        let promote = board("8/4P3/8/8/8/8/k7/4K3 w - - 0 1");
        assert_eq!(moved(&promote, "e8=Q"), "e7e8q");
        assert_eq!(moved(&promote, "e8N"), "e7e8n");
        assert_eq!(moved(&promote, "e7e8q"), "e7e8q");
        assert_eq!(moved(&promote, "e8"), "MissingPromotion");
        assert_eq!(moved(&promote, "e7e8"), "MissingPromotion");
        assert_eq!(san(&promote, parse_move(&promote, "e8=Q").expect("legal")), "e8=Q");
    }

    #[test]
    fn two_pieces_that_reach_one_square_are_told_apart() {
        let knights = board("4k3/8/8/8/8/8/8/1N2KN2 w - - 0 1");
        assert_eq!(moved(&knights, "Nd2"), "Ambiguous");
        assert_eq!(moved(&knights, "Nbd2"), "b1d2");
        assert_eq!(moved(&knights, "Nfd2"), "f1d2");
        assert_eq!(moved(&knights, "Ngd2"), "Illegal", "there is no knight on the g file");
        let rooks = board("R7/8/7k/8/8/8/8/R3K3 w - - 0 1");
        assert_eq!(moved(&rooks, "Ra4"), "Ambiguous");
        assert_eq!(moved(&rooks, "R1a4"), "a1a4");
        assert_eq!(san(&rooks, parse_move(&rooks, "R8a4").expect("legal")), "R8a4");
        let two = board("4k3/8/8/8/8/8/8/1N2KN2 w - - 0 1");
        let mv = parse_move(&two, "Nbd2").expect("legal");
        assert_eq!(san(&two, mv), "Nbd2");
    }

    #[test]
    fn three_queens_need_the_whole_square() {
        let queens = board("7k/8/8/8/Q1Q5/8/Q7/4K3 w - - 0 1");
        let mv = parse_move(&queens, "Qa4b3").expect("legal");
        assert_eq!(mv.to_string(), "a4b3");
        assert_eq!(san(&queens, mv), "Qa4b3");
        assert_eq!(moved(&queens, "Qab3"), "Ambiguous");
        assert_eq!(moved(&queens, "Q4b3"), "Ambiguous");
    }

    #[test]
    fn marks_after_a_move_are_ignored() {
        let start = Board::default();
        assert_eq!(moved(&start, "e4!?"), "e2e4");
        assert_eq!(moved(&start, " Nf3+ "), "g1f3");
        assert_eq!(moved(&start, "Nf3xyz"), "Unreadable");
    }

    #[test]
    fn every_legal_move_reads_back_from_its_own_notation() {
        let positions = [
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
            "rnbq1k1r/pp1Pbppp/2p5/8/2B5/8/PPP1NnPP/RNBQK2R w KQ - 1 8",
            "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1",
        ];
        for fen in positions {
            let position = board(fen);
            for mv in legal_moves(&position) {
                let written = san(&position, mv);
                assert_eq!(parse_move(&position, &written), Ok(mv), "{fen}: {written}");
                assert_eq!(parse_move(&position, &mv.to_string()), Ok(mv), "{fen}: {mv}");
            }
        }
    }

    #[test]
    fn black_castles_both_ways_and_it_is_written_the_same() {
        let ready = board("r3k2r/8/8/8/8/8/8/R3K2R b KQkq - 0 1");
        assert_eq!(moved(&ready, "O-O"), "e8g8");
        assert_eq!(moved(&ready, "O-O-O"), "e8c8");
        assert_eq!(moved(&ready, "0-0"), "e8g8");
        assert_eq!(moved(&ready, "e8c8"), "e8c8");
        let long = parse_move(&ready, "O-O-O").expect("legal");
        assert_eq!(san(&ready, long), "O-O-O");
        let mut after = ready.clone();
        play(&mut after, long).expect("legal");
        assert_eq!(after.piece_on(Square::C8), Some(Piece::King));
        assert_eq!(after.piece_on(Square::D8), Some(Piece::Rook));
        assert_eq!(after.piece_on(Square::A8), None);
    }

    #[test]
    fn castling_is_refused_through_check_out_of_check_or_past_a_piece() {
        let through = board("3k1r2/8/8/8/8/8/8/R3K2R w KQ - 0 1");
        assert_eq!(moved(&through, "O-O"), "Illegal", "the king would cross an attacked square");
        assert_eq!(moved(&through, "O-O-O"), "e1c1");
        let in_check = board("3kr3/8/8/8/8/8/8/R3K2R w KQ - 0 1");
        assert_eq!(moved(&in_check, "O-O"), "Illegal");
        assert_eq!(moved(&in_check, "O-O-O"), "Illegal");
        let blocked = board("r3k2r/8/8/8/8/8/8/RN2K1NR w KQkq - 0 1");
        assert_eq!(moved(&blocked, "O-O"), "Illegal");
        assert_eq!(moved(&blocked, "O-O-O"), "Illegal");
    }

    #[test]
    fn castling_is_refused_when_the_rights_are_gone() {
        let none = board("r3k2r/8/8/8/8/8/8/R3K2R w kq - 0 1");
        assert_eq!(moved(&none, "O-O"), "Illegal");
        assert_eq!(moved(&none, "O-O-O"), "Illegal");
        assert_eq!(moved(&none, "e1g1"), "Illegal");
        let short_only = board("r3k2r/8/8/8/8/8/8/R3K2R w K - 0 1");
        assert_eq!(moved(&short_only, "O-O"), "e1g1");
        assert_eq!(moved(&short_only, "O-O-O"), "Illegal");
        let no_rook = board("r3k3/8/8/8/8/8/8/R3K3 w Qq - 0 1");
        assert_eq!(moved(&no_rook, "O-O"), "Illegal", "there is no rook to castle with");
        assert_eq!(moved(&no_rook, "O-O-O"), "e1c1");
    }

    #[test]
    fn en_passant_is_only_legal_when_the_fen_allows_it() {
        let allowed = board("4k3/8/8/3pP3/8/8/8/4K3 w - d6 0 1");
        assert_eq!(moved(&allowed, "exd6"), "e5d6");
        assert_eq!(moved(&allowed, "e5d6"), "e5d6");
        let late = board("4k3/8/8/3pP3/8/8/8/4K3 w - - 0 1");
        assert_eq!(moved(&late, "exd6"), "Illegal", "the chance was not there");
        assert_eq!(moved(&late, "e5d6"), "Illegal");
        let mut after = allowed.clone();
        play(&mut after, parse_move(&allowed, "exd6").expect("legal")).expect("legal");
        assert_eq!(after.piece_on(Square::D5), None, "the passed pawn is taken");
        assert_eq!(after.piece_on(Square::D6), Some(Piece::Pawn));
    }

    #[test]
    fn a_pawn_taking_into_the_last_rank_becomes_each_piece() {
        let promote = board("3r4/4P3/8/8/8/8/k7/4K3 w - - 0 1");
        for (text, engine, written) in [
            ("exd8=Q", "e7d8q", "exd8=Q"),
            ("exd8=R", "e7d8r", "exd8=R"),
            ("exd8=B", "e7d8b", "exd8=B"),
            ("exd8=N", "e7d8n", "exd8=N"),
            ("exd8Q", "e7d8q", "exd8=Q"),
            ("e7xd8=q", "e7d8q", "exd8=Q"),
        ] {
            let mv = parse_move(&promote, text).expect(text);
            assert_eq!(mv.to_string(), engine, "{text}");
            assert_eq!(san(&promote, mv), written, "{text}");
        }
        assert_eq!(moved(&promote, "exd8"), "MissingPromotion");
        assert_eq!(moved(&promote, "e7d8"), "MissingPromotion");
        assert_eq!(moved(&promote, "exd8=K"), "Illegal", "a pawn cannot become a king");
        assert_eq!(moved(&promote, "exd8=P"), "Unreadable");
    }

    #[test]
    fn a_promotion_that_gives_check_is_marked() {
        let promote = board("6k1/4P3/8/8/8/8/8/4K3 w - - 0 1");
        assert_eq!(san(&promote, parse_move(&promote, "e8=Q").expect("legal")), "e8=Q+");
        assert_eq!(san(&promote, parse_move(&promote, "e8=N").expect("legal")), "e8=N");
        let mate = board("6k1/4PRpp/8/8/8/8/8/4K3 w - - 0 1");
        assert_eq!(san(&mate, parse_move(&mate, "e8=Q").expect("legal")), "e8=Q#");
    }

    #[test]
    fn under_promotion_is_read_in_engine_form() {
        let promote = board("8/4P3/8/8/8/8/k7/4K3 w - - 0 1");
        for (text, piece) in [("e7e8n", Piece::Knight), ("e7e8b", Piece::Bishop), ("e7e8r", Piece::Rook)] {
            let mv = parse_move(&promote, text).expect(text);
            assert_eq!(mv.promotion, Some(piece), "{text}");
        }
        assert!(parse_move(&promote, "e7e8k").is_err(), "no promotion to a king");
        assert!(parse_move(&promote, "e7e8p").is_err(), "no promotion to a pawn");
        let black = board("4k3/8/8/8/8/8/p7/4K3 b - - 0 1");
        assert_eq!(moved(&black, "a2a1n"), "a2a1n");
        assert_eq!(moved(&black, "a1=N"), "a2a1n");
        let not_last_rank = board("4k3/8/4P3/8/8/8/8/4K3 w - - 0 1");
        assert_eq!(moved(&not_last_rank, "e6e7q"), "Illegal", "a pawn cannot promote before the last rank");
    }

    #[test]
    fn a_pinned_piece_does_not_need_telling_apart() {
        let pinned = board("4r1k1/8/8/8/8/8/4N3/1N2K3 w - - 0 1");
        assert_eq!(moved(&pinned, "Nc3"), "b1c3", "the knight on e2 cannot move");
        assert_eq!(san(&pinned, parse_move(&pinned, "Nc3").expect("legal")), "Nc3");
    }

    #[test]
    fn a_move_that_leaves_the_king_in_check_is_illegal() {
        let pinned = board("4r1k1/8/8/8/8/8/4N3/4K3 w - - 0 1");
        assert_eq!(moved(&pinned, "Nc3"), "Illegal");
        assert_eq!(moved(&pinned, "e2c3"), "Illegal");
        let rank = board("7k/8/8/8/8/8/r7/4K3 w - - 0 1");
        assert_eq!(moved(&rank, "Ke2"), "Illegal", "the king steps into the rook's line");
        assert_eq!(moved(&rank, "Kd1"), "e1d1");
        let checked = board("4k3/8/8/8/8/8/4r3/R3K3 w - - 0 1");
        assert_eq!(moved(&checked, "Ra2"), "Illegal", "check must be answered");
        assert_eq!(moved(&checked, "Kxe2"), "e1e2");
    }

    #[test]
    fn a_figurine_stands_for_every_piece_in_either_colour() {
        let open = board("4k3/8/8/8/8/8/8/R1BQKN2 w - - 0 1");
        for (text, engine) in [
            ("♖a3", "a1a3"),
            ("♗e3", "c1e3"),
            ("♕d4", "d1d4"),
            ("♔e2", "e1e2"),
            ("♘g3", "f1g3"),
            ("♜a3", "a1a3"),
            ("♝e3", "c1e3"),
            ("♛d4", "d1d4"),
            ("♚e2", "e1e2"),
            ("♞g3", "f1g3"),
            ("♘xe2", "Illegal"),
        ] {
            assert_eq!(moved(&open, text), engine, "{text}");
        }
        assert_eq!(moved(&open, "♙e4"), "Unreadable", "a pawn figurine is not a piece letter");
    }

    #[test]
    fn a_figurine_pawn_capture_and_check_marks_are_read() {
        let scholar = board("r1bqkb1r/pppp1ppp/2n2n2/4p2Q/2B1P3/8/PPPP1PPP/RNB1K1NR w KQkq - 4 4");
        assert_eq!(moved(&scholar, "♕xf7#"), "h5f7");
        assert_eq!(moved(&scholar, "♗xf7+"), "c4f7");
    }

    #[test]
    fn check_is_marked_with_plus_and_mate_with_hash() {
        let back_rank = board("6k1/5ppp/8/8/8/8/8/R3K3 w - - 0 1");
        assert_eq!(san(&back_rank, parse_move(&back_rank, "Ra8").expect("legal")), "Ra8#");
        let escape = board("7k/5pp1/8/8/8/8/8/R3K3 w - - 0 1");
        assert_eq!(san(&escape, parse_move(&escape, "Ra8").expect("legal")), "Ra8+");
        let quiet = board("4k3/8/8/8/8/8/8/R3K3 w - - 0 1");
        assert_eq!(san(&quiet, parse_move(&quiet, "Ra2").expect("legal")), "Ra2");
        assert_eq!(moved(&back_rank, "Ra8+"), "a1a8", "a wrong mark is ignored");
        assert_eq!(moved(&back_rank, "Ra8#"), "a1a8");
    }

    #[test]
    fn a_double_check_is_marked_once() {
        let discovered = board("4k3/8/8/8/4N3/8/8/4R1K1 w - - 0 1");
        let double = parse_move(&discovered, "Nf6").expect("legal");
        assert_eq!(san(&discovered, double), "Nf6+", "the knight and the rook both give check");
        let uncovered = parse_move(&discovered, "Nc3").expect("legal");
        assert_eq!(san(&discovered, uncovered), "Nc3+", "a discovered check is a check");
        let quiet = parse_move(&discovered, "Kg2").expect("legal");
        assert_eq!(san(&discovered, quiet), "Kg2");
    }

    #[test]
    fn lower_case_piece_letters_are_never_a_piece() {
        let start = Board::default();
        for text in ["nf3", "bb5", "qd4", "kd2", "rb1", "nc3", "qxf7"] {
            let result = parse_move(&start, text);
            assert!(
                matches!(result, Err(MoveError::Illegal | MoveError::Unreadable)),
                "{text} must not read as a piece move: {result:?}"
            );
        }
        let open = board("4k3/8/8/8/8/8/8/2B1K3 w - - 0 1");
        assert_eq!(moved(&open, "Be3"), "c1e3");
        let lower = moved(&open, "be3");
        assert!(lower == "Illegal" || lower == "Unreadable", "{lower}");
    }

    #[test]
    fn a_lower_case_b_is_a_pawn_capture_not_a_bishop() {
        let pawn = board("4k3/8/8/8/8/2p5/1P6/2B1K3 w - - 0 1");
        assert_eq!(moved(&pawn, "bxc3"), "b2c3");
        assert_eq!(moved(&pawn, "bc3"), "b2c3");
        assert_eq!(moved(&pawn, "Bxc3"), "Illegal", "the bishop on c1 cannot reach c3");
        let bishop = board("4k3/8/8/8/8/2p5/8/B3K3 w - - 0 1");
        assert_eq!(moved(&bishop, "bxc3"), "Illegal", "there is no pawn to do it");
        assert_eq!(moved(&bishop, "Bxc3"), "a1c3");
    }

    #[test]
    fn text_that_is_not_a_move_is_unreadable() {
        let start = Board::default();
        for text in ["", "   ", "+", "#", "x", "e", "e9", "i4", "Nf", "N", "O-O-O-O", "Ng1f3x2", "1234", "🙂"]
        {
            let result = parse_move(&start, text);
            assert!(result.is_err(), "{text:?} is not a move: {result:?}");
        }
        assert_eq!(moved(&start, "   "), "Unreadable");
        assert_eq!(moved(&start, "e9"), "Unreadable");
    }

    #[test]
    fn castling_text_is_refused_when_it_is_not_legal_at_the_start() {
        let start = Board::default();
        assert_eq!(moved(&start, "O-O"), "Illegal");
        assert_eq!(moved(&start, "O-O-O"), "Illegal");
        assert_eq!(moved(&start, "e1g1"), "Illegal");
    }

    #[test]
    fn a_standard_fen_is_all_the_library_is_asked_to_read() {
        let chess960 = "nrbbqkrn/pppppppp/8/8/8/8/PPPPPPPP/NRBBQKRN w GBgb - 0 1";
        assert!(Board::from_fen(chess960, false).is_err(), "the notation assumes standard chess");
    }

    #[test]
    fn legal_moves_count_matches_known_positions() {
        assert_eq!(legal_moves(&Board::default()).len(), 20);
        assert_eq!(
            legal_moves(&board("r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1")).len(),
            48
        );
        assert_eq!(legal_moves(&board("7k/5Q2/6K1/8/8/8/8/8 b - - 0 1")).len(), 0);
        let castling_in_usual_form = legal_moves(&board("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1"));
        assert!(
            castling_in_usual_form
                .iter()
                .all(|mv| mv.to != Square::H1 && mv.to != Square::A1 || mv.from != Square::E1)
        );
    }

    #[test]
    fn playing_an_illegal_move_is_an_error_and_leaves_the_board_alone() {
        let mut position = Board::default();
        let before = position.clone();
        let illegal = Move { from: Square::E2, to: Square::E5, promotion: None };
        assert_eq!(play(&mut position, illegal), Err(MoveError::Illegal));
        assert_eq!(position, before);
        let library_castle = Move { from: Square::E1, to: Square::H1, promotion: None };
        let ready = board("r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1");
        let mut copy = ready.clone();
        assert_eq!(play(&mut copy, library_castle), Err(MoveError::Illegal));
        assert_eq!(copy, ready);
    }

    #[test]
    fn san_of_a_move_that_is_not_legal_falls_back_to_engine_form() {
        let start = Board::default();
        let illegal = Move { from: Square::E2, to: Square::E5, promotion: None };
        assert_eq!(san(&start, illegal), "e2e5");
    }

    #[test]
    fn side_names_are_capitalised() {
        assert_eq!(side_name(Color::White), "White");
        assert_eq!(side_name(Color::Black), "Black");
    }
}
