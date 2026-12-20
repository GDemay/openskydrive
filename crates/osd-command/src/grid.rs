//! Named grids: a board or a tile game measured once with `grid`, after which its cells are
//! named like chess squares (`board:e4`) instead of being looked up for every move.
//!
//! A cell is a column letter and a row number. Like a chess board seen from white, `a1` is
//! the bottom-left cell, letters go right and numbers go up. A flipped grid is seen from
//! the other side: `a1` is the top-right cell.

use crate::Point;
use std::collections::HashMap;
use std::fmt;

/// The most columns or rows a grid can have: one letter per column.
pub const MAX_SIDE: u32 = 26;
/// The most grids kept at once.
pub const MAX_GRIDS: usize = 8;
/// The longest grid name.
pub const MAX_NAME_CHARS: usize = 16;

/// A rectangle cut into equal cells.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    /// Top-left corner of the whole grid, in picture pixels.
    pub top_left: Point,
    /// Bottom-right corner of the whole grid, in picture pixels.
    pub bottom_right: Point,
    /// Number of columns, from 1 to [`MAX_SIDE`].
    pub columns: u32,
    /// Number of rows, from 1 to [`MAX_SIDE`].
    pub rows: u32,
    /// Seen from the other side: `a1` is the top-right cell.
    pub is_flipped: bool,
}

impl Grid {
    /// The middle of `cell` (such as `e4`), or `None` when it is not a cell of this grid.
    pub fn cell_center(&self, cell: &str) -> Option<Point> {
        let (column, row) = cell_position(cell)?;
        if column >= self.columns || row >= self.rows {
            return None;
        }
        // Counted from the left and from the top of the picture.
        let (from_left, from_top) =
            if self.is_flipped { (self.columns - 1 - column, row) } else { (column, self.rows - 1 - row) };
        let width = (self.bottom_right.x - self.top_left.x) / f64::from(self.columns);
        let height = (self.bottom_right.y - self.top_left.y) / f64::from(self.rows);
        Some(Point::new(
            self.top_left.x + width * (f64::from(from_left) + 0.5),
            self.top_left.y + height * (f64::from(from_top) + 0.5),
        ))
    }
}

/// The column and row of `cell`, both from 0, before they are checked against a grid.
fn cell_position(cell: &str) -> Option<(u32, u32)> {
    let mut characters = cell.chars();
    let letter = characters.next()?.to_ascii_lowercase();
    if !letter.is_ascii_lowercase() {
        return None;
    }
    let digits = characters.as_str();
    if digits.is_empty() || digits.len() > 2 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let row = digits.parse::<u32>().ok()?.checked_sub(1)?;
    Some((u32::from(letter) - u32::from('a'), row))
}

/// True when `name` can name a grid: a letter, then letters, digits or `_`.
pub fn is_grid_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters.next().is_some_and(|first| first.is_ascii_alphabetic())
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
        && name.chars().count() <= MAX_NAME_CHARS
}

/// Why a line naming a cell could not be resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridError {
    /// No grid has this name.
    UnknownGrid(String),
    /// The grid has no such cell.
    UnknownCell {
        /// The grid's name.
        grid: String,
        /// The cell asked for.
        cell: String,
        /// The grid's last cell, such as `h8`.
        last: String,
    },
    /// Too many grids; one must be replaced.
    TooMany,
}

impl fmt::Display for GridError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownGrid(name) => {
                write!(
                    formatter,
                    "there is no grid named {name}; set it first with `grid {name} X1,Y1 X2,Y2 COLSxROWS`"
                )
            }
            Self::UnknownCell { grid, cell, last } => {
                write!(formatter, "{grid} has no cell {cell}; its cells go from a1 to {last}")
            }
            Self::TooMany => {
                write!(formatter, "at most {MAX_GRIDS} grids are kept; reuse a name to replace one")
            }
        }
    }
}

impl std::error::Error for GridError {}

/// The grids set so far in a session, by name (names are not case-sensitive).
#[derive(Debug, Clone, Default)]
pub struct Grids {
    grids: HashMap<String, Grid>,
}

/// The verbs whose `NAME:CELL` positions are resolved. Text, labels and descriptions are
/// left as written.
const POSITION_VERBS: [&str; 4] = ["move", "click", "drag", "zoom"];

impl Grids {
    /// Sets or replaces the grid `name`.
    ///
    /// # Errors
    /// Returns [`GridError::TooMany`] when a new name would pass [`MAX_GRIDS`].
    pub fn set(&mut self, name: &str, grid: Grid) -> Result<(), GridError> {
        let key = name.to_ascii_lowercase();
        if !self.grids.contains_key(&key) && self.grids.len() >= MAX_GRIDS {
            return Err(GridError::TooMany);
        }
        self.grids.insert(key, grid);
        Ok(())
    }

    /// The grid `name`, if set.
    pub fn get(&self, name: &str) -> Option<&Grid> {
        self.grids.get(&name.to_ascii_lowercase())
    }

    /// `line` with every `NAME:CELL` position written as `X,Y`, and `wait until changed NAME`
    /// as the grid's corners. Other lines come back unchanged.
    ///
    /// # Errors
    /// Returns a [`GridError`] when a named grid or cell does not exist.
    pub fn resolve(&self, line: &str) -> Result<String, GridError> {
        let trimmed = line.trim();
        let mut words = trimmed.split_whitespace();
        let verb = words.next().unwrap_or_default().to_ascii_lowercase();
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if verb == "wait" {
            return self.resolve_wait(&tokens).map(|resolved| resolved.unwrap_or_else(|| line.to_owned()));
        }
        // `click on …` and the like describe a target in words, which stay as they are.
        let is_described = tokens.iter().any(|token| token.eq_ignore_ascii_case("on"));
        if !POSITION_VERBS.contains(&verb.as_str()) || is_described {
            return Ok(line.to_owned());
        }
        let mut resolved = Vec::with_capacity(tokens.len());
        let mut changed = false;
        for token in &tokens {
            match self.cell_point(token)? {
                Some(point) => {
                    resolved.push(format!("{},{}", round(point.x), round(point.y)));
                    changed = true;
                }
                None => resolved.push((*token).to_owned()),
            }
        }
        Ok(if changed { resolved.join(" ") } else { line.to_owned() })
    }

    /// `wait until changed NAME [up to MS]` with the grid's corners, if it names a grid.
    fn resolve_wait(&self, tokens: &[&str]) -> Result<Option<String>, GridError> {
        let [wait, until, changed, name, rest @ ..] = tokens else { return Ok(None) };
        let is_until_changed = until.eq_ignore_ascii_case("until") && changed.eq_ignore_ascii_case("changed");
        // Corners, or `up to`, are not a grid name.
        if !is_until_changed || name.eq_ignore_ascii_case("up") || !is_grid_name(name) {
            return Ok(None);
        }
        let grid = self.get(name).ok_or_else(|| GridError::UnknownGrid((*name).to_owned()))?;
        let corners = format!(
            "{},{},{},{}",
            round(grid.top_left.x),
            round(grid.top_left.y),
            round(grid.bottom_right.x),
            round(grid.bottom_right.y)
        );
        let mut words = vec![(*wait).to_owned(), (*until).to_owned(), (*changed).to_owned(), corners];
        words.extend(rest.iter().map(|word| (*word).to_owned()));
        Ok(Some(words.join(" ")))
    }

    /// The point `token` names when it is `NAME:CELL`; `None` when it is not of that form.
    fn cell_point(&self, token: &str) -> Result<Option<Point>, GridError> {
        let Some((name, cell)) = token.split_once(':') else { return Ok(None) };
        if !is_grid_name(name) {
            return Ok(None);
        }
        let grid = self.get(name).ok_or_else(|| GridError::UnknownGrid(name.to_owned()))?;
        grid.cell_center(cell).map(Some).ok_or_else(|| GridError::UnknownCell {
            grid: name.to_owned(),
            cell: cell.to_owned(),
            last: last_cell(grid),
        })
    }
}

fn last_cell(grid: &Grid) -> String {
    let letter = char::from_u32(u32::from('a') + grid.columns.saturating_sub(1)).unwrap_or('z');
    format!("{letter}{}", grid.rows)
}

/// A coordinate to two decimals, without trailing zeros.
fn round(value: f64) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    format!("{rounded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(is_flipped: bool) -> Grid {
        Grid {
            top_left: Point::new(100.0, 50.0),
            bottom_right: Point::new(900.0, 850.0),
            columns: 8,
            rows: 8,
            is_flipped,
        }
    }

    fn grids() -> Grids {
        let mut grids = Grids::default();
        grids.set("board", board(false)).expect("room");
        grids
    }

    #[test]
    fn a1_is_bottom_left_and_h8_top_right() {
        assert_eq!(board(false).cell_center("a1"), Some(Point::new(150.0, 800.0)));
        assert_eq!(board(false).cell_center("h8"), Some(Point::new(850.0, 100.0)));
        assert_eq!(board(false).cell_center("e4"), Some(Point::new(550.0, 500.0)));
    }

    #[test]
    fn a_flipped_board_turns_around() {
        assert_eq!(board(true).cell_center("a1"), Some(Point::new(850.0, 100.0)));
        assert_eq!(board(true).cell_center("h8"), Some(Point::new(150.0, 800.0)));
    }

    #[test]
    fn cells_outside_the_grid_or_badly_written_are_not_cells() {
        for cell in ["i1", "a9", "a0", "", "a", "1a", "aa1", "a-1", "a100", "é1"] {
            assert_eq!(board(false).cell_center(cell), None, "{cell}");
        }
        assert_eq!(board(false).cell_center("E4"), board(false).cell_center("e4"));
    }

    #[test]
    fn positions_in_click_move_drag_and_zoom_become_points() {
        let grids = grids();
        assert_eq!(grids.resolve("click board:e4").as_deref(), Ok("click 550,500"));
        assert_eq!(grids.resolve("drag board:e2 board:e4").as_deref(), Ok("drag 550,700 550,500"));
        assert_eq!(grids.resolve("click right double Board:A1").as_deref(), Ok("click right double 150,800"));
        assert_eq!(grids.resolve("move board:h8 fast").as_deref(), Ok("move 850,100 fast"));
    }

    #[test]
    fn text_labels_and_descriptions_are_left_as_written() {
        let grids = grids();
        for line in
            ["text play board:e4", "label 1,2 \"board:e4\"", "click on the board:e4 square", "click 10,20"]
        {
            assert_eq!(grids.resolve(line).as_deref(), Ok(line), "{line}");
        }
    }

    #[test]
    fn unknown_grids_and_cells_say_what_exists() {
        let grids = grids();
        assert_eq!(grids.resolve("click tiles:a1"), Err(GridError::UnknownGrid("tiles".to_owned())));
        let error = grids.resolve("click board:z9").expect_err("no such cell");
        assert_eq!(error.to_string(), "board has no cell z9; its cells go from a1 to h8");
    }

    #[test]
    fn waiting_for_a_grid_to_change_watches_its_area() {
        let grids = grids();
        assert_eq!(
            grids.resolve("wait until changed board up to 9000").as_deref(),
            Ok("wait until changed 100,50,900,850 up to 9000")
        );
        for line in [
            "wait until changed",
            "wait until changed up to 500",
            "wait until changed 1,2,3,4",
            "wait for \"board\"",
        ] {
            assert_eq!(grids.resolve(line).as_deref(), Ok(line), "{line}");
        }
        assert!(grids.resolve("wait until changed tiles").is_err());
    }

    #[test]
    fn grids_are_capped_but_a_name_can_be_reused() {
        let mut grids = Grids::default();
        for index in 0..MAX_GRIDS {
            grids.set(&format!("g{index}"), board(false)).expect("room");
        }
        assert_eq!(grids.set("one_more", board(false)), Err(GridError::TooMany));
        assert_eq!(grids.set("G0", board(true)), Ok(()));
        assert_eq!(grids.get("g0").map(|grid| grid.is_flipped), Some(true));
    }

    #[test]
    fn grid_names_are_short_words() {
        assert!(is_grid_name("board"));
        assert!(is_grid_name("tiles_2"));
        for name in ["", "2board", "a-b", "x".repeat(MAX_NAME_CHARS + 1).as_str()] {
            assert!(!is_grid_name(name), "{name}");
        }
    }

    fn tiles(is_flipped: bool) -> Grid {
        Grid {
            top_left: Point::new(10.0, 20.0),
            bottom_right: Point::new(110.0, 80.0),
            columns: 4,
            rows: 3,
            is_flipped,
        }
    }

    fn tiles_grids(is_flipped: bool) -> Grids {
        let mut grids = Grids::default();
        grids.set("tiles", tiles(is_flipped)).expect("room");
        grids
    }

    /// 7 columns across 100 and 6 rows across 50 give cells that are not whole pixels.
    fn awkward_grids() -> Grids {
        let mut grids = Grids::default();
        let awkward = Grid {
            top_left: Point::new(0.0, 0.0),
            bottom_right: Point::new(100.0, 50.0),
            columns: 7,
            rows: 6,
            is_flipped: false,
        };
        grids.set("odd", awkward).expect("room");
        grids
    }

    #[test]
    fn a_tile_grid_that_is_not_square_has_its_own_cell_sizes() {
        // Cells are 25 wide and 20 tall.
        assert_eq!(tiles(false).cell_center("a1"), Some(Point::new(22.5, 70.0)));
        assert_eq!(tiles(false).cell_center("d3"), Some(Point::new(97.5, 30.0)));
        assert_eq!(tiles(false).cell_center("b2"), Some(Point::new(47.5, 50.0)));
        assert_eq!(tiles(false).cell_center("e1"), None);
        assert_eq!(tiles(false).cell_center("a4"), None);
    }

    #[test]
    fn a_flipped_tile_grid_turns_around_without_swapping_its_sides() {
        assert_eq!(tiles(true).cell_center("a1"), Some(Point::new(97.5, 30.0)));
        assert_eq!(tiles(true).cell_center("d3"), Some(Point::new(22.5, 70.0)));
        assert_eq!(tiles(true).cell_center("b2"), Some(Point::new(72.5, 50.0)));
        assert_eq!(tiles_grids(true).resolve("click tiles:a1").as_deref(), Ok("click 97.5,30"));
    }

    #[test]
    fn resolved_centres_are_exact_to_two_decimals_when_cells_are_not_whole_pixels() {
        let grids = awkward_grids();
        // Cell width 100/7 = 14.2857..., height 50/6 = 8.3333...
        assert_eq!(grids.resolve("click odd:a6").as_deref(), Ok("click 7.14,4.17"));
        assert_eq!(grids.resolve("click odd:b5").as_deref(), Ok("click 21.43,12.5"));
        assert_eq!(grids.resolve("click odd:g1").as_deref(), Ok("click 92.86,45.83"));
        assert_eq!(grids.resolve("click odd:d3").as_deref(), Ok("click 50,29.17"));
    }

    #[test]
    fn two_digit_rows_count_from_the_bottom() {
        let mut grids = Grids::default();
        let tall = Grid {
            top_left: Point::new(0.0, 0.0),
            bottom_right: Point::new(100.0, 120.0),
            columns: 10,
            rows: 12,
            is_flipped: false,
        };
        grids.set("tall", tall).expect("room");
        assert_eq!(grids.resolve("click tall:j12").as_deref(), Ok("click 95,5"));
        assert_eq!(grids.resolve("click tall:a10").as_deref(), Ok("click 5,25"));
        assert_eq!(grids.resolve("click tall:a1").as_deref(), Ok("click 5,115"));
        assert_eq!(tall.cell_center("a13"), None);
        assert_eq!(tall.cell_center("k1"), None);
        let error = grids.resolve("click tall:a13").expect_err("no such row");
        assert_eq!(error.to_string(), "tall has no cell a13; its cells go from a1 to j12");
    }

    #[test]
    fn a_line_with_several_tokens_and_spacing_resolves_each_one() {
        let grids = grids();
        assert_eq!(
            grids.resolve("  drag   board:a1    board:h1   board:h8  ").as_deref(),
            Ok("drag 150,800 850,800 850,100")
        );
        assert_eq!(grids.resolve("MOVE BOARD:E4").as_deref(), Ok("MOVE 550,500"));
    }

    #[test]
    fn a_drag_can_mix_named_cells_and_plain_points() {
        let grids = grids();
        assert_eq!(grids.resolve("drag board:e2 10,20").as_deref(), Ok("drag 550,700 10,20"));
        assert_eq!(grids.resolve("drag 10,20 board:e2").as_deref(), Ok("drag 10,20 550,700"));
        assert_eq!(grids.resolve("drag right 10,20 board:e2").as_deref(), Ok("drag right 10,20 550,700"));
    }

    #[test]
    fn zoom_takes_a_cell_too() {
        assert_eq!(grids().resolve("zoom board:d5").as_deref(), Ok("zoom 450,400"));
    }

    #[test]
    fn click_on_with_a_cell_in_the_description_is_left_as_is() {
        let grids = grids();
        for line in
            ["click on board:e4", "click ON board:e4", "move on board:e4", "drag on board:e2 board:e4"]
        {
            assert_eq!(grids.resolve(line).as_deref(), Ok(line), "{line}");
        }
        // Even an unknown grid is not looked up in a description.
        assert_eq!(grids.resolve("click on nowhere:a1").as_deref(), Ok("click on nowhere:a1"));
    }

    #[test]
    fn waiting_for_a_grid_to_change_ignores_the_case_of_the_name() {
        let grids = grids();
        assert_eq!(
            grids.resolve("wait until changed BOARD").as_deref(),
            Ok("wait until changed 100,50,900,850")
        );
        assert_eq!(
            grids.resolve("WAIT UNTIL CHANGED Board").as_deref(),
            Ok("WAIT UNTIL CHANGED 100,50,900,850")
        );
    }

    #[test]
    fn waiting_for_a_grid_to_change_keeps_the_time_limit() {
        let grids = grids();
        assert_eq!(
            grids.resolve("wait until changed board up to 500").as_deref(),
            Ok("wait until changed 100,50,900,850 up to 500")
        );
        // The grid's own name is "up" only by accident: it stays a plain wait.
        assert_eq!(
            grids.resolve("wait until changed up to 500").as_deref(),
            Ok("wait until changed up to 500")
        );
    }

    #[test]
    fn waiting_for_a_grid_with_fractional_corners_rounds_to_two_decimals() {
        let mut grids = Grids::default();
        let fractional = Grid {
            top_left: Point::new(0.125, 0.5),
            bottom_right: Point::new(10.999, 20.0),
            columns: 2,
            rows: 2,
            is_flipped: false,
        };
        grids.set("f", fractional).expect("room");
        assert_eq!(grids.resolve("wait until changed f").as_deref(), Ok("wait until changed 0.13,0.5,11,20"));
    }

    #[test]
    fn a_time_like_token_is_not_taken_for_a_cell() {
        let grids = grids();
        // `12:30` does not start with a letter, so it is not a grid name.
        assert_eq!(grids.resolve("click 12:30").as_deref(), Ok("click 12:30"));
        assert_eq!(grids.resolve("move 12:30 fast").as_deref(), Ok("move 12:30 fast"));
    }

    #[test]
    fn a_word_then_a_colon_is_looked_up_as_a_grid_name() {
        // Surprising but deliberate-looking: `a:b` has a valid grid name before the colon, so
        // an unknown grid is reported instead of the token being left alone.
        let grids = grids();
        assert_eq!(grids.resolve("click a:b"), Err(GridError::UnknownGrid("a".to_owned())));
        assert_eq!(grids.resolve("click note:5"), Err(GridError::UnknownGrid("note".to_owned())));
        // A known name with a bad cell is an unknown cell, not a pass-through.
        assert!(matches!(grids.resolve("click board:b"), Err(GridError::UnknownCell { .. })));
        // Only the position verbs look: text and other verbs are untouched.
        assert_eq!(grids.resolve("text a:b").as_deref(), Ok("text a:b"));
    }

    #[test]
    fn a_failed_resolve_names_the_grid_and_leaves_the_grids_unchanged() {
        let grids = grids();
        let error = grids.resolve("drag board:a1 board:i9").expect_err("no such cell");
        assert_eq!(error.to_string(), "board has no cell i9; its cells go from a1 to h8");
        assert_eq!(grids.resolve("click board:a1").as_deref(), Ok("click 150,800"));
    }

    #[test]
    fn every_resolved_line_parses_into_the_expected_command() {
        use crate::{Command, MouseButton, MoveTarget, WaitCondition, parse_line};
        let grids = grids();
        let parse = |line: &str| -> Command {
            let resolved = grids.resolve(line).expect("resolves");
            parse_line(&resolved).unwrap_or_else(|error| panic!("`{resolved}` should parse: {error}"))
        };
        assert_eq!(
            parse("click board:e4"),
            Command::Click { button: MouseButton::Left, count: 1, at: Some(Point::new(550.0, 500.0)) }
        );
        assert_eq!(
            parse("click right double board:a1"),
            Command::Click { button: MouseButton::Right, count: 2, at: Some(Point::new(150.0, 800.0)) }
        );
        assert_eq!(
            parse("move board:h8"),
            Command::Move { target: MoveTarget::Absolute(Point::new(850.0, 100.0)), speed: None }
        );
        assert_eq!(
            parse("drag board:e2 board:e4 10,20"),
            Command::Drag {
                button: MouseButton::Left,
                path: vec![Point::new(550.0, 700.0), Point::new(550.0, 500.0), Point::new(10.0, 20.0)],
            }
        );
        assert_eq!(parse("zoom board:d5"), Command::Zoom(Point::new(450.0, 400.0)));
        assert_eq!(
            parse("wait until changed board up to 500"),
            Command::Wait {
                condition: WaitCondition::Changed {
                    region: Some((Point::new(100.0, 50.0), Point::new(900.0, 850.0)))
                },
                up_to_milliseconds: 500,
            }
        );
    }
}
