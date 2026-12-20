//! Finds a chess board in a picture of the screen, so the model does not have to measure
//! its corners by eye.
//!
//! A board shows up as two things at once: straight lines between its squares, evenly
//! spaced and as long as the board, and 64 squares whose colours alternate like a chess
//! board's. Lines are looked for first, since they are cheap to find and few; every evenly
//! spaced set of them is then checked square by square.

/// A picture as rows of packed colour samples.
#[derive(Debug, Clone, Copy)]
pub struct Picture<'a> {
    /// Pixels per row.
    pub width: usize,
    /// Number of rows.
    pub height: usize,
    /// Bytes per pixel; the first three are colour, in any order.
    pub bytes_per_pixel: usize,
    /// Bytes from the start of one row to the start of the next.
    pub bytes_per_row: usize,
    /// The samples.
    pub data: &'a [u8],
}

/// Where a board is, in picture pixels: a square from `left`, `top`, `size` on each side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoardBox {
    /// Left edge of the board.
    pub left: f64,
    /// Top edge of the board.
    pub top: f64,
    /// Length of a side.
    pub size: f64,
}

/// Smallest square side looked for, in pixels: a board smaller than 160 pixels is not
/// played on.
const MIN_SQUARE: f64 = 20.0;
/// Colour difference, summed over the three channels, that makes an edge.
const EDGE_THRESHOLD: u32 = 40;
/// Rows (or columns) of no edge that a line may jump: a piece's outline can touch a
/// square's border.
const MAX_GAP: usize = 4;
/// How far a line may be from where the spacing puts it, as a share of a square.
const LINE_TOLERANCE: f64 = 0.06;
/// The least share of squares whose colour must fit the pattern.
const MIN_PATTERN_SHARE: f64 = 0.9;
/// The least colour difference between light and dark squares, summed over channels.
const MIN_CONTRAST: f64 = 45.0;

/// A straight line between colours: its position, and the span it covers.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Line {
    at: f64,
    from: usize,
    to: usize,
}

impl Line {
    fn length(&self) -> usize {
        self.to - self.from
    }
}

/// Finds the most likely chess board in `picture`, or `None` when there is none.
pub fn find_board(picture: &Picture<'_>) -> Option<BoardBox> {
    if !picture.fits() {
        return None;
    }
    let columns = lines(picture, Direction::Vertical);
    let rows = lines(picture, Direction::Horizontal);
    let mut best: Option<(f64, BoardBox)> = None;
    let lefts = spaced_sets(&columns, picture.width);
    let tops = spaced_sets(&rows, picture.height);
    for &(left, square) in &lefts {
        for &(top, row_square) in &tops {
            if (row_square - square).abs() > square * 0.03 {
                continue;
            }
            let square = (square + row_square) / 2.0;
            let board = BoardBox { left, top, size: square * 8.0 };
            if !is_inside(picture, &board) {
                continue;
            }
            let Some(share) = pattern_share(picture, &board) else { continue };
            // A bigger board that fits as well is the real one, not a part of it.
            let score = share * board.size;
            if best.is_none_or(|(best_score, _)| score > best_score) {
                best = Some((score, board));
            }
        }
    }
    best.map(|(_, board)| board)
}

/// True when the board `board` is still where it was: inside the picture, with its squares
/// in the chequered pattern. A window moved or a new page fails it.
pub fn is_board_at(picture: &Picture<'_>, board: &BoardBox) -> bool {
    picture.fits() && is_inside(picture, board) && pattern_share(picture, board).is_some()
}

impl Picture<'_> {
    /// True when the layout matches the data.
    pub(crate) fn fits(&self) -> bool {
        self.bytes_per_pixel >= 3
            && self.width >= 2
            && self.height >= 2
            && self.width.checked_mul(self.bytes_per_pixel).is_some_and(|row| row <= self.bytes_per_row)
            && self.bytes_per_row.checked_mul(self.height).is_some_and(|needed| needed <= self.data.len())
    }

    /// The colour of the pixel at `x`, `y`, rounded, or `None` outside the picture. Only
    /// for a picture that [`Self::fits`].
    pub(crate) fn colour_at(&self, x: f64, y: f64) -> Option<[u8; 3]> {
        let (x, y) = (x.round(), y.round());
        if x < 0.0 || y < 0.0 || x >= self.width as f64 || y >= self.height as f64 {
            return None;
        }
        Some(colour(self, x as usize, y as usize))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    /// Lines running down the picture, found column by column.
    Vertical,
    /// Lines running across it, found row by row.
    Horizontal,
}

fn colour(picture: &Picture<'_>, x: usize, y: usize) -> [u8; 3] {
    let start = y * picture.bytes_per_row + x * picture.bytes_per_pixel;
    [picture.data[start], picture.data[start + 1], picture.data[start + 2]]
}

fn difference(first: [u8; 3], second: [u8; 3]) -> u32 {
    first.iter().zip(second).map(|(a, b)| u32::from(a.abs_diff(b))).sum()
}

/// Every long straight line between colours, merged where neighbouring columns (or rows)
/// see the same one.
fn lines(picture: &Picture<'_>, direction: Direction) -> Vec<Line> {
    let (across, along) = match direction {
        Direction::Vertical => (picture.width, picture.height),
        Direction::Horizontal => (picture.height, picture.width),
    };
    let min_length = (MIN_SQUARE * 6.0) as usize;
    let mut found: Vec<Line> = Vec::new();
    for position in 1..across - 1 {
        let is_edge = |step: usize| {
            let (before, after) = match direction {
                Direction::Vertical => {
                    (colour(picture, position - 1, step), colour(picture, position + 1, step))
                }
                Direction::Horizontal => {
                    (colour(picture, step, position - 1), colour(picture, step, position + 1))
                }
            };
            difference(before, after) > EDGE_THRESHOLD
        };
        let Some((from, to)) = longest_run(along, is_edge) else { continue };
        if to - from < min_length {
            continue;
        }
        // Between pixels `position - 1` and `position + 1`, the border is mid-way.
        let line = Line { at: position as f64 + 0.5, from, to };
        match found.last_mut() {
            Some(last) if line.at - last.at <= 2.0 && overlaps(last, &line) => {
                // The same border seen twice: keep its middle and the longer span.
                last.at = (last.at + line.at) / 2.0;
                if line.length() > last.length() {
                    (last.from, last.to) = (line.from, line.to);
                }
            }
            _ => found.push(line),
        }
    }
    found
}

fn overlaps(first: &Line, second: &Line) -> bool {
    first.from < second.to && second.from < first.to
}

/// The longest stretch where `is_edge` holds, jumping gaps of up to [`MAX_GAP`].
fn longest_run(length: usize, is_edge: impl Fn(usize) -> bool) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    let mut start: Option<usize> = None;
    let mut last_edge = 0;
    for step in 0..length {
        if !is_edge(step) {
            continue;
        }
        match start {
            Some(_) if step - last_edge <= MAX_GAP + 1 => {}
            _ => start = Some(step),
        }
        last_edge = step;
        if let Some(from) = start
            && best.is_none_or(|(best_from, best_to)| step + 1 - from > best_to - best_from)
        {
            best = Some((from, step + 1));
        }
    }
    best
}

/// Each set of 7 evenly spaced lines, as long as 8 squares, that could be a board's inner
/// lines: the board's first edge and the size of a square.
fn spaced_sets(lines: &[Line], extent: usize) -> Vec<(f64, f64)> {
    let mut sets = Vec::new();
    for (index, first) in lines.iter().enumerate() {
        for second in &lines[index + 1..] {
            let square = second.at - first.at;
            if square < MIN_SQUARE {
                continue;
            }
            // The two lines are taken as the first two inner lines.
            let edge = first.at - square;
            let matched: Vec<&Line> = (1..=7)
                .filter_map(|step| {
                    let expected = edge + square * f64::from(step);
                    lines.iter().find(|line| {
                        (line.at - expected).abs() <= square * LINE_TOLERANCE
                            && line.length() as f64 >= square * 6.0
                    })
                })
                .collect();
            if matched.len() < 7 {
                continue;
            }
            // Fitted to all seven, so one line a pixel off does not skew the squares.
            let (edge, square) = fit(&matched);
            // The board's own two edges must be lines too: without them, a board's border
            // could be taken for an inner line, putting the box a square off, over the page.
            // At the picture's own edge there is nothing to see a line against.
            let has_line_at = |expected: f64| {
                expected <= 1.5
                    || expected >= extent as f64 - 1.5
                    || lines.iter().any(|line| {
                        (line.at - expected).abs() <= square * LINE_TOLERANCE
                            && line.length() as f64 >= square * 4.0
                    })
            };
            if !has_line_at(edge) || !has_line_at(edge + square * 8.0) {
                continue;
            }
            if !sets.iter().any(|&(other, _): &(f64, f64)| (other - edge).abs() < 1.0) {
                sets.push((edge, square));
            }
        }
    }
    sets
}

/// The edge and square size that put seven inner lines closest to where they are.
fn fit(lines: &[&Line]) -> (f64, f64) {
    let count = lines.len() as f64;
    let steps: Vec<f64> = (1..=lines.len()).map(|step| step as f64).collect();
    let mean_step = steps.iter().sum::<f64>() / count;
    let mean_at = lines.iter().map(|line| line.at).sum::<f64>() / count;
    let spread: f64 = steps.iter().map(|step| (step - mean_step).powi(2)).sum();
    let together: f64 =
        steps.iter().zip(lines).map(|(step, line)| (step - mean_step) * (line.at - mean_at)).sum();
    let square = together / spread;
    (mean_at - square * mean_step, square)
}

fn is_inside(picture: &Picture<'_>, board: &BoardBox) -> bool {
    board.left >= -1.0
        && board.top >= -1.0
        && board.left + board.size <= picture.width as f64 + 1.0
        && board.top + board.size <= picture.height as f64 + 1.0
}

/// The share of squares whose colour fits the alternating pattern, or `None` when light
/// and dark squares are too alike to be a board.
fn pattern_share(picture: &Picture<'_>, board: &BoardBox) -> Option<f64> {
    let square = board.size / 8.0;
    let mut colours = Vec::with_capacity(64);
    for row in 0..8 {
        for column in 0..8 {
            colours.push(((row + column) % 2, square_colour(picture, board, square, column, row)?));
        }
    }
    let mean = |parity: usize| {
        let picked: Vec<[u8; 3]> =
            colours.iter().filter(|(own, _)| *own == parity).map(|(_, colour)| *colour).collect();
        let mut sum = [0.0; 3];
        for colour in &picked {
            for channel in 0..3 {
                sum[channel] += f64::from(colour[channel]);
            }
        }
        sum.map(|total| total / picked.len() as f64)
    };
    let (light, dark) = (mean(0), mean(1));
    let distance = |colour: [u8; 3], to: [f64; 3]| {
        colour.iter().zip(to).map(|(value, target)| (f64::from(*value) - target).abs()).sum::<f64>()
    };
    if light.iter().zip(dark).map(|(a, b)| (a - b).abs()).sum::<f64>() < MIN_CONTRAST {
        return None;
    }
    let fitting = colours
        .iter()
        .filter(|(parity, colour)| {
            let (own, other) = if *parity == 0 { (light, dark) } else { (dark, light) };
            distance(*colour, own) < distance(*colour, other)
        })
        .count();
    let share = fitting as f64 / 64.0;
    (share >= MIN_PATTERN_SHARE).then_some(share)
}

/// A square's own colour: the middle value of samples near its corners, where pieces rarely
/// reach, so a piece, a highlight or a coordinate letter does not decide it.
fn square_colour(
    picture: &Picture<'_>,
    board: &BoardBox,
    square: f64,
    column: usize,
    row: usize,
) -> Option<[u8; 3]> {
    let left = board.left + square * column as f64;
    let top = board.top + square * row as f64;
    let near = square * 0.15;
    let far = square * 0.85;
    let mut samples = Vec::with_capacity(4);
    for (dx, dy) in [(near, near), (far, near), (near, far), (far, far)] {
        let x = (left + dx).round();
        let y = (top + dy).round();
        if x < 0.0 || y < 0.0 || x >= picture.width as f64 || y >= picture.height as f64 {
            return None;
        }
        samples.push(colour(picture, x as usize, y as usize));
    }
    // By brightness, the middle two of four, averaged.
    samples.sort_by_key(|sample| sample.iter().map(|value| u32::from(*value)).sum::<u32>());
    let middle =
        |channel: usize| ((u16::from(samples[1][channel]) + u16::from(samples[2][channel])) / 2) as u8;
    Some([middle(0), middle(1), middle(2)])
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIGHT: [u8; 3] = [240, 217, 181];
    const DARK: [u8; 3] = [181, 136, 99];
    const BACKGROUND: [u8; 3] = [38, 36, 33];

    /// A test picture: a page background, with what `draw` paints.
    struct Canvas {
        width: usize,
        height: usize,
        data: Vec<u8>,
    }

    impl Canvas {
        fn new(width: usize, height: usize) -> Self {
            let mut canvas = Self { width, height, data: vec![0; width * height * 4] };
            canvas.fill(0, 0, width, height, BACKGROUND);
            canvas
        }

        fn fill(&mut self, left: usize, top: usize, width: usize, height: usize, colour: [u8; 3]) {
            for y in top..(top + height).min(self.height) {
                for x in left..(left + width).min(self.width) {
                    let start = (y * self.width + x) * 4;
                    self.data[start..start + 3].copy_from_slice(&colour);
                    self.data[start + 3] = 255;
                }
            }
        }

        /// A board with `square`-pixel squares from `left`, `top`, with pieces on the
        /// usual start squares: dark and light discs in the middle of the squares.
        fn board(&mut self, left: usize, top: usize, square: usize, colours: ([u8; 3], [u8; 3])) {
            for row in 0..8 {
                for column in 0..8 {
                    let colour = if (row + column) % 2 == 0 { colours.0 } else { colours.1 };
                    self.fill(left + column * square, top + row * square, square, square, colour);
                    if matches!(row, 0 | 1 | 6 | 7) {
                        let piece = if row < 2 { [20, 20, 20] } else { [250, 250, 250] };
                        let inset = square / 4;
                        self.fill(
                            left + column * square + inset,
                            top + row * square + inset,
                            square - 2 * inset,
                            square - 2 * inset,
                            piece,
                        );
                    }
                }
            }
        }

        fn picture(&self) -> Picture<'_> {
            Picture {
                width: self.width,
                height: self.height,
                bytes_per_pixel: 4,
                bytes_per_row: self.width * 4,
                data: &self.data,
            }
        }
    }

    fn assert_near(found: Option<BoardBox>, left: f64, top: f64, size: f64) {
        let board = found.expect("a board is found");
        assert!((board.left - left).abs() <= 1.0, "left {} instead of {left}", board.left);
        assert!((board.top - top).abs() <= 1.0, "top {} instead of {top}", board.top);
        assert!((board.size - size).abs() <= 1.5, "size {} instead of {size}", board.size);
    }

    #[test]
    fn a_board_with_pieces_on_a_page_is_found_to_the_pixel() {
        let mut canvas = Canvas::new(1280, 828);
        canvas.board(300, 100, 72, (LIGHT, DARK));
        assert_near(find_board(&canvas.picture()), 300.0, 100.0, 576.0);
    }

    #[test]
    fn other_colours_and_sizes_are_found_too() {
        for (left, top, square, colours) in [
            (40, 30, 25, ([222, 227, 230], [140, 162, 173])),
            (500, 200, 60, ([235, 236, 208], [119, 149, 86])),
            (0, 0, 100, (LIGHT, DARK)),
        ] {
            let mut canvas = Canvas::new(1280, 828);
            canvas.board(left, top, square, colours);
            let size = (square * 8) as f64;
            assert_near(find_board(&canvas.picture()), left as f64, top as f64, size);
        }
    }

    #[test]
    fn panels_and_text_beside_the_board_do_not_move_it() {
        let mut canvas = Canvas::new(1280, 828);
        // A side panel with rows of "text", a long divider, and a button.
        canvas.fill(900, 80, 300, 600, [60, 58, 55]);
        for line in 0..20 {
            canvas.fill(920, 100 + line * 28, 200, 10, [200, 200, 200]);
        }
        canvas.fill(880, 0, 2, 828, [120, 120, 120]);
        canvas.fill(100, 720, 200, 40, [98, 153, 36]);
        canvas.board(250, 80, 75, (LIGHT, DARK));
        assert_near(find_board(&canvas.picture()), 250.0, 80.0, 600.0);
    }

    #[test]
    fn highlighted_squares_do_not_hide_the_board() {
        let mut canvas = Canvas::new(1280, 828);
        canvas.board(300, 100, 72, (LIGHT, DARK));
        // The last move's two squares are tinted, as sites show it.
        canvas.fill(300 + 4 * 72, 100 + 4 * 72, 72, 72, [205, 210, 106]);
        canvas.fill(300 + 4 * 72, 100 + 6 * 72, 72, 72, [170, 162, 58]);
        assert_near(find_board(&canvas.picture()), 300.0, 100.0, 576.0);
    }

    #[test]
    fn a_box_a_square_off_over_the_page_is_not_taken_for_the_board() {
        // Four squares of the last file look like the other colour, so a box shifted one
        // square left, over the dark page, would fit the pattern as well as the board does.
        let mut canvas = Canvas::new(1280, 828);
        canvas.board(300, 100, 72, (LIGHT, DARK));
        for row in [0, 2, 4, 6] {
            canvas.fill(300 + 7 * 72, 100 + row * 72, 72, 72, [225, 190, 150]);
        }
        assert_near(find_board(&canvas.picture()), 300.0, 100.0, 576.0);
    }

    #[test]
    fn a_board_is_checked_where_it_was_found() {
        let mut canvas = Canvas::new(1280, 828);
        canvas.board(300, 100, 72, (LIGHT, DARK));
        let board = find_board(&canvas.picture()).expect("a board");
        assert!(is_board_at(&canvas.picture(), &board));
        // The window moved: the board is 100 pixels to the right now.
        let mut moved = Canvas::new(1280, 828);
        moved.board(400, 100, 72, (LIGHT, DARK));
        assert!(!is_board_at(&moved.picture(), &board));
        assert!(!is_board_at(&Canvas::new(1280, 828).picture(), &board));
    }

    #[test]
    fn a_page_without_a_board_gives_nothing() {
        let mut canvas = Canvas::new(1280, 828);
        assert_eq!(find_board(&canvas.picture()), None);
        // Even stripes are evenly spaced lines, but not a chequered pattern.
        for stripe in 0..9 {
            canvas.fill(200 + stripe * 60, 100, 30, 500, LIGHT);
        }
        assert_eq!(find_board(&canvas.picture()), None);
        // A grid of equal squares in one colour is not a board either.
        let mut tiles = Canvas::new(1280, 828);
        for row in 0..8 {
            for column in 0..8 {
                tiles.fill(200 + column * 60, 100 + row * 60, 56, 56, LIGHT);
            }
        }
        assert_eq!(find_board(&tiles.picture()), None);
    }

    #[test]
    fn a_board_too_faint_to_tell_its_squares_apart_gives_nothing() {
        let mut canvas = Canvas::new(1280, 828);
        canvas.board(300, 100, 72, ([200, 200, 200], [190, 190, 190]));
        assert_eq!(find_board(&canvas.picture()), None);
    }

    #[test]
    fn a_layout_that_does_not_fit_the_data_gives_nothing() {
        let data = vec![0; 100];
        let picture =
            Picture { width: 100, height: 100, bytes_per_pixel: 4, bytes_per_row: 400, data: &data };
        assert_eq!(find_board(&picture), None);
        let picture = Picture { width: 10, height: 10, bytes_per_pixel: 2, bytes_per_row: 20, data: &data };
        assert_eq!(find_board(&picture), None);
    }
}
