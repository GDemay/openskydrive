//! Sees the opponent's reply on the board, by comparing each square with how it looked
//! before the move was played.
//!
//! A fast opponent answers before anyone looks, so waiting for the board to change after
//! the move misses the reply. Comparing with the picture from before the move does not: the
//! squares that changed are the move's own, plus the reply's. Since the position is known,
//! the reply is the one legal move that explains the other changed squares.

use crate::board_finder::{BoardBox, Picture};
use crate::notation;
#[cfg(test)]
use cozy_chess::Color;
use cozy_chess::{Board, File, Move, Piece, Square};

/// How each square looks: its average colour, over the part where a piece stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardView {
    /// By square index, a1 first, h8 last.
    squares: Vec<[u8; 3]>,
}

/// How much a square's average colour must move, summed over channels, to count as
/// changed: a piece arriving or leaving, or a highlight, moves it far more.
const CHANGE_THRESHOLD: u32 = 24;
/// Samples taken across and down the middle of a square.
const SAMPLES: usize = 6;

/// What the board shows after the move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// Nothing but the move itself has changed: no reply yet.
    NotYet,
    /// The opponent played this move.
    Seen(Move),
    /// Other squares changed, but no single legal move explains them (a menu over the
    /// board, an animation half done, a premove shown).
    Unclear,
}

/// How the board in `board` looks in `picture`, seen from black's side when `is_flipped`.
/// `None` when the board is not wholly in the picture.
pub fn view(picture: &Picture<'_>, board: &BoardBox, is_flipped: bool) -> Option<BoardView> {
    if !picture.fits() {
        return None;
    }
    let square = board.size / 8.0;
    let mut squares = Vec::with_capacity(64);
    for index in 0..64 {
        let (file, rank) = (index % 8, index / 8);
        // Counted from the left and from the top of the picture.
        let (column, row) = if is_flipped { (7 - file, rank) } else { (file, 7 - rank) };
        let left = board.left + square * column as f64;
        let top = board.top + square * row as f64;
        let mut sum = [0u32; 3];
        for step_down in 0..SAMPLES {
            for step_across in 0..SAMPLES {
                // From 20% to 80% of the square: where a piece is, clear of the borders.
                let x = left + square * (0.2 + 0.6 * step_across as f64 / (SAMPLES - 1) as f64);
                let y = top + square * (0.2 + 0.6 * step_down as f64 / (SAMPLES - 1) as f64);
                let colour = picture.colour_at(x, y)?;
                for channel in 0..3 {
                    sum[channel] += u32::from(colour[channel]);
                }
            }
        }
        let count = (SAMPLES * SAMPLES) as u32;
        squares.push(sum.map(|total| u8::try_from(total / count).unwrap_or(u8::MAX)));
    }
    Some(BoardView { squares })
}

/// The squares that look different in `after` than in `before`.
pub fn changed_squares(before: &BoardView, after: &BoardView) -> Vec<Square> {
    before
        .squares
        .iter()
        .zip(&after.squares)
        .enumerate()
        .filter(|(_, (first, second))| {
            first.iter().zip(second.iter()).map(|(a, b)| u32::from(a.abs_diff(*b))).sum::<u32>()
                > CHANGE_THRESHOLD
        })
        .map(|(index, _)| Square::index(index))
        .collect()
}

/// The squares a move changes: where it starts and ends, the rook's two squares in a
/// castle, and the pawn taken en passant. `mv` is in the usual form (`e1g1` to castle).
pub fn squares_of(board: &Board, mv: Move) -> Vec<Square> {
    let mut squares = vec![mv.from, mv.to];
    let piece = board.piece_on(mv.from);
    if piece == Some(Piece::King) && file_distance(mv.from, mv.to) == 2 {
        let rank = mv.from.rank();
        let (rook_from, rook_to) =
            if mv.to.file() > mv.from.file() { (File::H, File::F) } else { (File::A, File::D) };
        squares.push(Square::new(rook_from, rank));
        squares.push(Square::new(rook_to, rank));
    }
    let is_capture = board.piece_on(mv.to).is_some();
    if piece == Some(Piece::Pawn) && mv.from.file() != mv.to.file() && !is_capture {
        squares.push(Square::new(mv.to.file(), mv.from.rank()));
    }
    squares
}

fn file_distance(first: Square, second: Square) -> u32 {
    u32::from(char::from(first.file())).abs_diff(u32::from(char::from(second.file())))
}

/// The squares `own`, played in `before_own`, changes by itself: those it moves pieces on
/// and, when it checks, the king the site then marks.
pub fn move_squares(before_own: &Board, own: Move) -> Vec<Square> {
    let mut squares = squares_of(before_own, own);
    let mut after_own = before_own.clone();
    if notation::play(&mut after_own, own).is_ok() && !after_own.checkers().is_empty() {
        squares.push(after_own.king(after_own.side_to_move()));
    }
    squares
}

/// The squares in `changed` that `own` and the marks it clears do not explain: what else
/// is on the board, such as a promotion picker or the reply.
pub fn beyond_move(before_own: &Board, own: Move, changed: &[Square], marked: &[Square]) -> Vec<Square> {
    let own_squares = move_squares(before_own, own);
    changed
        .iter()
        .copied()
        .filter(|square| !own_squares.contains(square) && !marked.contains(square))
        .collect()
}

/// How the board has changed since the move was played.
#[derive(Debug, Clone, Copy, Default)]
pub struct Changes<'a> {
    /// Squares that differ from the picture taken before the move.
    pub since_move: &'a [Square],
    /// Squares that differ from the first look after the move: only the reply changes
    /// those, so a reply onto squares the move cleared of marks still shows.
    pub since_first_look: &'a [Square],
}

/// What the board shows after `own`, played in `before_own`: no reply yet, the reply, or a
/// change no legal reply explains. `marked` are squares a site marked before the move (the
/// last move's, a king in check): the move clears those marks, so they change with no
/// piece moving.
pub fn find_reply(before_own: &Board, own: Move, changes: Changes<'_>, marked: &[Square]) -> Reply {
    let mut after_own = before_own.clone();
    if notation::play(&mut after_own, own).is_err() {
        return Reply::Unclear;
    }
    let own_squares = move_squares(before_own, own);
    // Squares the move changed by itself say nothing. A marked square that changes again
    // after the first look does: only a reply goes back onto it. The move's own squares
    // change again too when the reply comes, as the site moves its highlight off them, so
    // those are never taken as the reply's.
    let is_ignorable = |square: &Square| own_squares.contains(square) || marked.contains(square);
    let mut extra: Vec<Square> =
        changes.since_move.iter().copied().filter(|square| !is_ignorable(square)).collect();
    for square in changes.since_first_look {
        if marked.contains(square) && !own_squares.contains(square) && !extra.contains(square) {
            extra.push(*square);
        }
    }
    if extra.is_empty() {
        return Reply::NotYet;
    }
    let mut candidates: Vec<Move> = Vec::new();
    for reply in notation::legal_moves(&after_own) {
        let reply_squares = squares_of(&after_own, reply);
        // A site marks the king a reply checks, so that square may change too.
        let checked_king = checked_king_after(&after_own, reply);
        let is_explained =
            extra.iter().all(|square| reply_squares.contains(square) || checked_king == Some(*square));
        // The reply's squares must have changed, except those the move had already changed:
        // a black knight taking on a square a black pawn stood on before looks much the same.
        let has_changed =
            reply_squares.iter().all(|square| changes.since_move.contains(square) || is_ignorable(square));
        if is_explained && has_changed {
            candidates.push(reply);
        }
    }
    // When several replies fit, as when a reply could land on a square whose mark the move
    // cleared, the one whose squares changed after the first look is the one seen happening.
    if candidates.len() > 1 {
        let seen_moving = |reply: &Move| {
            squares_of(&after_own, *reply)
                .iter()
                .filter(|square| changes.since_first_look.contains(square))
                .count()
        };
        let most = candidates.iter().map(seen_moving).max().unwrap_or_default();
        if most > 0 {
            candidates.retain(|reply| seen_moving(reply) == most);
        }
    }
    // Promotions to different pieces look alike from here; the queen is nearly always it.
    candidates.dedup_by(|second, first| first.from == second.from && first.to == second.to);
    match candidates.as_slice() {
        [reply] => Reply::Seen(prefer_queen(&after_own, *reply)),
        _ => Reply::Unclear,
    }
}

fn prefer_queen(board: &Board, reply: Move) -> Move {
    if reply.promotion.is_none() {
        return reply;
    }
    let queen = Move { promotion: Some(Piece::Queen), ..reply };
    if notation::legal_moves(board).contains(&queen) { queen } else { reply }
}

/// The squares a site marks in `board`, reached by `previous` from `before_previous`: that
/// move's own squares, and the king it checks.
pub fn marked_squares(before_previous: &Board, previous: Move, board: &Board) -> Vec<Square> {
    let mut marked = squares_of(before_previous, previous);
    if !board.checkers().is_empty() {
        marked.push(board.king(board.side_to_move()));
    }
    marked
}

/// The square of the king `reply` checks, if it checks.
fn checked_king_after(board: &Board, reply: Move) -> Option<Square> {
    let mut after = board.clone();
    notation::play(&mut after, reply).ok()?;
    if after.checkers().is_empty() {
        return None;
    }
    Some(after.king(after.side_to_move()))
}

/// The colour that has `square`'s pieces, for tests.
#[cfg(test)]
fn colour_on(board: &Board, square: Square) -> Option<Color> {
    board.color_on(square)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moves(board: &Board, list: &str) -> (Board, Vec<Move>) {
        let mut board = board.clone();
        let mut played = Vec::new();
        for word in list.split_whitespace() {
            let mv = notation::parse_move(&board, word).expect(word);
            notation::play(&mut board, mv).expect(word);
            played.push(mv);
        }
        (board, played)
    }

    fn mv(board: &Board, word: &str) -> Move {
        notation::parse_move(board, word).expect(word)
    }

    /// Changes seen since the move, none of them after the first look.
    fn moved(squares: &[Square]) -> Changes<'_> {
        Changes { since_move: squares, since_first_look: &[] }
    }

    fn squares(names: &str) -> Vec<Square> {
        names.split_whitespace().map(|name| name.parse().expect(name)).collect()
    }

    #[test]
    fn only_the_own_move_changed_means_no_reply_yet() {
        let board = Board::default();
        assert_eq!(find_reply(&board, mv(&board, "e4"), moved(&squares("e2 e4")), &[]), Reply::NotYet);
        assert_eq!(find_reply(&board, mv(&board, "e4"), moved(&[]), &[]), Reply::NotYet);
    }

    #[test]
    fn a_reply_is_named_from_the_squares_it_changed() {
        let board = Board::default();
        let reply = find_reply(&board, mv(&board, "e4"), moved(&squares("e2 e4 e7 e5")), &[]);
        let (after, _) = moves(&board, "e4");
        assert_eq!(reply, Reply::Seen(mv(&after, "e5")));
        let knight = find_reply(&board, mv(&board, "e4"), moved(&squares("e2 e4 b8 c6")), &[]);
        assert_eq!(knight, Reply::Seen(mv(&after, "Nc6")));
    }

    #[test]
    fn taking_the_piece_just_moved_is_seen() {
        // 1. e4 d5 2. exd5 Qxd5: the queen lands where the pawn just went.
        let (board, _) = moves(&Board::default(), "e4 d5");
        let reply = find_reply(&board, mv(&board, "exd5"), moved(&squares("e4 d5 d8")), &[]);
        let (after, _) = moves(&board, "exd5");
        assert_eq!(reply, Reply::Seen(mv(&after, "Qxd5")));
    }

    #[test]
    fn a_castle_by_either_side_changes_four_squares() {
        let (board, _) = moves(&Board::default(), "e4 e5 Nf3 Nf6 Bc4 Bc5");
        let own = mv(&board, "O-O");
        assert_eq!(squares_of(&board, own), squares("e1 g1 h1 f1"));
        assert_eq!(find_reply(&board, own, moved(&squares("e1 g1 h1 f1")), &[]), Reply::NotYet);
        let (after, _) = moves(&board, "O-O");
        let reply = find_reply(&board, own, moved(&squares("e1 g1 h1 f1 e8 g8 h8 f8")), &[]);
        assert_eq!(reply, Reply::Seen(mv(&after, "O-O")));
    }

    #[test]
    fn a_reply_that_checks_may_also_change_the_kings_square() {
        // 1. e4 e5 2. f4 Qh4+: the king on e1 is marked.
        let (board, _) = moves(&Board::default(), "e4 e5");
        let own = mv(&board, "f4");
        let (after, _) = moves(&board, "f4");
        let reply = find_reply(&board, own, moved(&squares("f2 f4 d8 h4 e1")), &[]);
        assert_eq!(reply, Reply::Seen(mv(&after, "Qh4+")));
    }

    #[test]
    fn an_en_passant_capture_changes_the_pawn_it_takes() {
        let (board, _) = moves(&Board::default(), "e4 a6 e5");
        let own = mv(&board, "d5");
        let (after, _) = moves(&board, "d5");
        let reply = find_reply(&board, own, moved(&squares("d7 d5 e5 d6")), &[]);
        assert_eq!(reply, Reply::Seen(mv(&after, "exd6")));
        assert_eq!(colour_on(&after, Square::D5), Some(Color::Black));
    }

    #[test]
    fn marks_the_move_clears_are_not_taken_for_a_reply() {
        // 1. e4 e5 2. Nf3 Nf6: g8 and f6 are tinted. Playing 3. Nc3 clears the tint, and
        // Nf6-g8, which those two squares would fit, was not played.
        let (before_last, _) = moves(&Board::default(), "e4 e5 Nf3");
        let previous = mv(&before_last, "Nf6");
        let (board, _) = moves(&Board::default(), "e4 e5 Nf3 Nf6");
        let marked = marked_squares(&before_last, previous, &board);
        assert_eq!(marked, squares("g8 f6"));
        let own = mv(&board, "Nc3");
        assert_eq!(find_reply(&board, own, moved(&squares("b1 c3 g8 f6")), &marked), Reply::NotYet);
        // A real reply is still seen beside the cleared marks.
        let (after, _) = moves(&board, "Nc3");
        let reply = find_reply(&board, own, moved(&squares("b1 c3 g8 f6 b8 c6")), &marked);
        assert_eq!(reply, Reply::Seen(mv(&after, "Nc6")));
    }

    #[test]
    fn a_king_in_check_is_marked_until_the_check_ends() {
        let (before_last, _) = moves(&Board::default(), "e4 e5 f4");
        let previous = mv(&before_last, "Qh4+");
        let (board, _) = moves(&Board::default(), "e4 e5 f4 Qh4+");
        assert_eq!(marked_squares(&before_last, previous, &board), squares("d8 h4 e1"));
    }

    #[test]
    fn a_capture_of_the_piece_just_moved_by_a_look_alike_is_seen() {
        // 5. Nxe5 Nxe5: a black knight now stands where a black pawn stood, so e5 looks the
        // same as before the move; only c6 changed beyond the move.
        let (board, _) = moves(&Board::default(), "e4 e5 Nf3 Nc6 Bb5 Nf6 O-O Bc5");
        let own = mv(&board, "Nxe5");
        let (after, _) = moves(&board, "Nxe5");
        let marked = squares("f8 c5");
        let reply = find_reply(&board, own, moved(&squares("f3 c6 f8 c5")), &marked);
        assert_eq!(reply, Reply::Seen(mv(&after, "Nxe5")));
    }

    #[test]
    fn the_king_a_move_checks_is_part_of_the_move() {
        // Bb5+ in 1. e4 d6: the site marks the black king on e8.
        let (board, _) = moves(&Board::default(), "e4 d6");
        let own = mv(&board, "Bb5+");
        assert_eq!(find_reply(&board, own, moved(&squares("f1 b5 e8")), &squares("d7 d6")), Reply::NotYet);
        let (after, _) = moves(&board, "Bb5+");
        let reply = find_reply(&board, own, moved(&squares("f1 b5 e8 c7 c6")), &squares("d7 d6"));
        assert_eq!(reply, Reply::Seen(mv(&after, "c6")));
    }

    #[test]
    fn a_reply_back_onto_marked_squares_shows_once_they_change_again() {
        // The king came to f6 from g6 and goes back: both squares were marked, so only a
        // change after the first look tells the reply.
        let board = Board::from_fen("8/8/5k2/8/8/8/8/4K2Q w - - 0 1", false).expect("fen");
        let own = mv(&board, "Qh4+");
        let marked = squares("g6 f6");
        let since_move = squares("h1 h4 f6 g6");
        assert_eq!(find_reply(&board, own, moved(&since_move), &marked), Reply::NotYet);
        let (after, _) = moves(&board, "Qh4+");
        let changes = Changes { since_move: &since_move, since_first_look: &squares("f6 g6") };
        assert_eq!(find_reply(&board, own, changes, &marked), Reply::Seen(mv(&after, "Kg6")));
    }

    #[test]
    fn the_highlight_leaving_the_own_move_is_not_taken_for_the_reply() {
        // From the live game: 2. d4 d5. The first look shows d2 and d4 highlighted; when d5
        // comes, d2 loses its highlight, and e7 (Black's last move) was marked before.
        let (before_last, _) = moves(&Board::default(), "e4");
        let (board, _) = moves(&Board::default(), "e4 e6");
        let marked = marked_squares(&before_last, mv(&before_last, "e6"), &board);
        let own = mv(&board, "d4");
        let (after, _) = moves(&board, "d4");
        let changes =
            Changes { since_move: &squares("d2 d4 d5 d7 e7"), since_first_look: &squares("d2 d5 d7") };
        assert_eq!(find_reply(&board, own, changes, &marked), Reply::Seen(mv(&after, "d5")));
        // 3. Nc3 dxe4: the pawn takes on e4 from d5, a square marked by the last move.
        let (before_last, _) = moves(&Board::default(), "e4 e6 d4");
        let (board, _) = moves(&Board::default(), "e4 e6 d4 d5");
        let marked = marked_squares(&before_last, mv(&before_last, "d5"), &board);
        let own = mv(&board, "Nc3");
        let (after, _) = moves(&board, "Nc3");
        let changes =
            Changes { since_move: &squares("b1 c3 e4 d5 d7"), since_first_look: &squares("b1 e4 d5") };
        assert_eq!(find_reply(&board, own, changes, &marked), Reply::Seen(mv(&after, "dxe4")));
    }

    #[test]
    fn only_what_the_move_does_not_explain_is_beyond_it() {
        let (board, _) = moves(&Board::default(), "e4 e5");
        let own = mv(&board, "Nf3");
        // The move's squares and the cleared marks of 1... e5 leave nothing.
        assert!(beyond_move(&board, own, &squares("g1 f3 e7 e5"), &squares("e7 e5")).is_empty());
        assert_eq!(beyond_move(&board, own, &squares("g1 f3 b8 c6"), &[]), squares("b8 c6"));
    }

    #[test]
    fn a_reply_seen_moving_wins_over_one_onto_a_cleared_mark() {
        // From the live game: 6. Nxf7 Kxf7. d7 had lost the mark of 5... d6, so Kd7 fit the
        // squares too; only Kxf7's squares changed after the first look.
        let (before_last, _) = moves(&Board::default(), "e4 e5 Nf3 Nf6 Nxe5 Nxe4 Qe2");
        let (board, _) = moves(&Board::default(), "e4 e5 Nf3 Nf6 Nxe5 Nxe4 Qe2 d6");
        let marked = marked_squares(&before_last, mv(&before_last, "d6"), &board);
        let own = mv(&board, "Nxf7");
        let (after, _) = moves(&board, "Nxf7");
        let changes = Changes { since_move: &squares("e5 d7 f7 e8"), since_first_look: &squares("e5 f7 e8") };
        assert_eq!(find_reply(&board, own, changes, &marked), Reply::Seen(mv(&after, "Kxf7")));
    }

    #[test]
    fn changes_no_legal_reply_explains_are_unclear() {
        let board = Board::default();
        // A square far from any reply, and two replies at once.
        assert_eq!(find_reply(&board, mv(&board, "e4"), moved(&squares("e2 e4 a4")), &[]), Reply::Unclear);
        assert_eq!(
            find_reply(&board, mv(&board, "e4"), moved(&squares("e2 e4 e7 e5 d7 d5")), &[]),
            Reply::Unclear
        );
        // Only one of a reply's two squares changed: the move is still on its way.
        assert_eq!(find_reply(&board, mv(&board, "e4"), moved(&squares("e2 e4 e7")), &[]), Reply::Unclear);
    }

    #[test]
    fn a_promotion_is_taken_for_a_queen() {
        let board = Board::from_fen("8/1P6/8/8/8/8/6p1/K1k5 w - - 0 1", false).expect("fen");
        let own = mv(&board, "b8=Q");
        let (after, _) = moves(&board, "b8=Q");
        let reply = find_reply(&board, own, moved(&squares("b7 b8 g2 g1")), &[]);
        assert_eq!(reply, Reply::Seen(mv(&after, "g1=Q")));
    }

    #[test]
    fn views_see_a_piece_move_from_one_square_to_another() {
        let (width, height) = (800, 800);
        let board = BoardBox { left: 100.0, top: 100.0, size: 560.0 };
        let paint = |pieces: &[(usize, usize)]| {
            let mut data = vec![0u8; width * height * 4];
            for y in 0..height {
                for x in 0..width {
                    let start = (y * width + x) * 4;
                    let (column, row) = ((x as f64 - 100.0) / 70.0, (y as f64 - 100.0) / 70.0);
                    let colour = if (0.0..8.0).contains(&column) && (0.0..8.0).contains(&row) {
                        let (column, row) = (column as usize, row as usize);
                        let is_piece = pieces.contains(&(column, row))
                            && (x as f64 - 100.0) % 70.0 > 15.0
                            && (x as f64 - 100.0) % 70.0 < 55.0;
                        if is_piece {
                            [20, 20, 20]
                        } else if (column + row) % 2 == 0 {
                            [240, 217, 181]
                        } else {
                            [181, 136, 99]
                        }
                    } else {
                        [38, 36, 33]
                    };
                    data[start..start + 3].copy_from_slice(&colour);
                }
            }
            data
        };
        let picture = |data: &[u8]| -> Option<BoardView> {
            let picture = Picture { width, height, bytes_per_pixel: 4, bytes_per_row: width * 4, data };
            view(&picture, &board, false)
        };
        // A piece on e2 (column 4, row 6 from the top), then on e4 (row 4).
        let before = picture(&paint(&[(4, 6)])).expect("a view");
        let after = picture(&paint(&[(4, 4)])).expect("a view");
        assert_eq!(changed_squares(&before, &after), squares("e2 e4"));
        assert_eq!(changed_squares(&before, &before), Vec::<Square>::new());
        // Seen from black's side, the same picture names the squares the other way round.
        let flipped = |data: &[u8]| {
            let picture = Picture { width, height, bytes_per_pixel: 4, bytes_per_row: width * 4, data };
            view(&picture, &board, true).expect("a view")
        };
        assert_eq!(
            changed_squares(&flipped(&paint(&[(4, 6)])), &flipped(&paint(&[(4, 4)]))),
            squares("d5 d7"),
            "in square order"
        );
        // A board partly off the picture gives no view.
        let outside = BoardBox { left: 500.0, top: 100.0, size: 560.0 };
        let data = paint(&[]);
        let picture = Picture { width, height, bytes_per_pixel: 4, bytes_per_row: width * 4, data: &data };
        assert_eq!(view(&picture, &outside, false), None);
    }
}
