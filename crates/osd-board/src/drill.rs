//! Closer looks: a lesson board can open a child board about one of its parts, and that child
//! another, down to [`MAX_DEPTH`] levels. What each level was doing is parked here while a
//! child is shown and handed back, as it was, when the child is left.

use crate::tool::MAX_TITLE_CHARS;

pub use crate::state::MAX_DEPTH;

/// The mark between the titles of a board and its closer look.
pub const SEPARATOR: &str = " › ";

/// The levels set aside under the current board, the top board first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrillStack<T> {
    parked: Vec<T>,
}

impl<T> Default for DrillStack<T> {
    fn default() -> Self {
        Self { parked: Vec::new() }
    }
}

impl<T> DrillStack<T> {
    /// How many levels are set aside: 0 on the top board.
    pub fn depth(&self) -> usize {
        self.parked.len()
    }

    /// True when the current board is a closer look.
    pub fn is_deeper(&self) -> bool {
        !self.parked.is_empty()
    }

    /// Sets `level` aside to open a closer look.
    ///
    /// # Errors
    /// Gives `level` back, with the reason for the model, when [`MAX_DEPTH`] levels are
    /// already set aside.
    pub fn push(&mut self, level: T) -> Result<(), (T, String)> {
        if self.parked.len() >= MAX_DEPTH {
            return Err((
                level,
                format!("Already {MAX_DEPTH} closer looks deep: go `up` before looking closer."),
            ));
        }
        self.parked.push(level);
        Ok(())
    }

    /// The level the current closer look was opened from, taken back; `None` on the top board.
    pub fn pop(&mut self) -> Option<T> {
        self.parked.pop()
    }

    /// The levels set aside, the top board first.
    pub fn parked(&self) -> &[T] {
        &self.parked
    }

    /// Forgets every level, as when a new lesson starts or the board closes.
    pub fn clear(&mut self) {
        self.parked.clear();
    }

    /// Takes every level out, the top board first, leaving the stack empty.
    pub fn take_all(&mut self) -> Vec<T> {
        std::mem::take(&mut self.parked)
    }
}

/// The title of a closer look at `part` opened from a board titled `parent`: the way down,
/// `Parent › Part`. When that is longer than a title may be, the oldest titles give way to an
/// ellipsis, so the part looked at always shows.
pub fn breadcrumb(parent: &str, part: &str) -> String {
    let part = one_line(part);
    let parent = one_line(parent);
    let full = if parent.is_empty() { part.clone() } else { format!("{parent}{SEPARATOR}{part}") };
    if full.chars().count() <= MAX_TITLE_CHARS {
        return full;
    }
    // Drop titles from the front, then cut the part itself if it alone is too long.
    let mut titles: Vec<&str> = full.split(SEPARATOR).collect();
    while titles.len() > 1 {
        titles.remove(0);
        let shortened = format!("…{SEPARATOR}{}", titles.join(SEPARATOR));
        if shortened.chars().count() <= MAX_TITLE_CHARS {
            return shortened;
        }
    }
    let mut cut: String = part.chars().take(MAX_TITLE_CHARS - 1).collect();
    cut.push('…');
    cut
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_come_back_in_reverse_order_and_the_depth_is_capped() {
        let mut stack = DrillStack::default();
        assert!(!stack.is_deeper() && stack.pop().is_none());
        for level in 1..=MAX_DEPTH {
            assert!(stack.push(level).is_ok());
            assert_eq!(stack.depth(), level);
        }
        let (refused, reason) = stack.push(99).expect_err("too deep");
        assert_eq!(refused, 99, "the level is handed back");
        assert!(reason.contains("`up`") && reason.contains(&MAX_DEPTH.to_string()), "{reason}");
        assert_eq!(stack.parked(), [1, 2, 3]);
        assert_eq!(stack.pop(), Some(3));
        assert!(stack.push(4).is_ok(), "room again after going up");
        assert_eq!(stack.take_all(), vec![1, 2, 4]);
        assert_eq!(stack.depth(), 0);
        stack.push(5).expect("room");
        stack.clear();
        assert_eq!(stack, DrillStack::default());
    }

    #[test]
    fn a_breadcrumb_shows_the_way_down() {
        assert_eq!(breadcrumb("How useEffect runs", "Effect runs"), "How useEffect runs › Effect runs");
        assert_eq!(breadcrumb("A › B", "C"), "A › B › C");
        assert_eq!(breadcrumb("", "Only"), "Only");
        assert_eq!(breadcrumb("Two\nlines", " part  one "), "Two lines › part one");
    }

    #[test]
    fn a_long_breadcrumb_drops_the_oldest_titles_first() {
        let parent = format!("{} › {}", "a".repeat(40), "b".repeat(30));
        let title = breadcrumb(&parent, "the part");
        assert_eq!(title, format!("… › {} › the part", "b".repeat(30)));
        assert!(title.chars().count() <= MAX_TITLE_CHARS);
        let huge = breadcrumb("p", &"é".repeat(200));
        assert_eq!(huge.chars().count(), MAX_TITLE_CHARS);
        assert!(huge.ends_with('…'));
        for parent_length in 0..120 {
            let title = breadcrumb(&"x".repeat(parent_length), "part");
            assert!(title.chars().count() <= MAX_TITLE_CHARS && title.ends_with("part"), "{title}");
        }
    }
}

#[cfg(test)]
mod stack_tests {
    use super::*;

    fn full_stack() -> DrillStack<usize> {
        let mut stack = DrillStack::default();
        for level in 1..=MAX_DEPTH {
            stack.push(level).expect("room");
        }
        stack
    }

    #[test]
    fn going_up_on_the_top_board_gives_nothing_and_changes_nothing() {
        let mut stack: DrillStack<usize> = DrillStack::default();
        for _ in 0..3 {
            assert_eq!(stack.pop(), None);
        }
        assert_eq!((stack.depth(), stack.is_deeper(), stack.parked().len()), (0, false, 0));
        assert!(stack.take_all().is_empty());
        assert_eq!(stack, DrillStack::default());
    }

    #[test]
    fn a_refused_push_leaves_the_stack_as_it_was_and_hands_the_level_back() {
        let mut stack = full_stack();
        for attempt in 0..3 {
            let (level, reason) = stack.push(100 + attempt).expect_err("full");
            assert_eq!(level, 100 + attempt);
            assert!(reason.contains("3 closer looks"), "{reason}");
        }
        assert_eq!(stack.parked(), [1, 2, 3]);
        assert_eq!(stack.depth(), MAX_DEPTH);
    }

    #[test]
    fn a_level_that_owns_data_comes_back_intact_after_a_refusal() {
        let mut stack: DrillStack<String> = DrillStack::default();
        for name in ["a", "b", "c"] {
            stack.push(name.to_owned()).expect("room");
        }
        let (given_back, _) = stack.push("kept".to_owned()).expect_err("full");
        assert_eq!(given_back, "kept");
        assert_eq!(stack.pop().as_deref(), Some("c"));
    }

    #[test]
    fn popping_everything_then_pushing_again_starts_from_depth_zero() {
        let mut stack = full_stack();
        while stack.pop().is_some() {}
        assert!(!stack.is_deeper());
        stack.push(7).expect("room again");
        assert_eq!(stack.parked(), [7]);
    }

    #[test]
    fn clearing_forgets_every_level_and_is_harmless_twice() {
        let mut stack = full_stack();
        stack.clear();
        stack.clear();
        assert_eq!((stack.depth(), stack.pop()), (0, None));
        stack.push(1).expect("room after a clear");
        assert_eq!(stack.take_all(), vec![1]);
        assert_eq!(stack.depth(), 0);
    }

    #[test]
    fn a_breadcrumb_copes_with_blank_and_awkward_parts() {
        assert_eq!(breadcrumb("Parent", ""), "Parent › ", "an empty part leaves the way down shown");
        assert_eq!(breadcrumb("", ""), "");
        assert_eq!(breadcrumb("   ", "Part"), "Part");
        assert_eq!(breadcrumb("P", "a › b"), "P › a › b");
        assert_eq!(breadcrumb("P", "tab\tand\u{a0}nbsp"), "P › tab and nbsp");
    }

    #[test]
    fn a_breadcrumb_never_cuts_a_character_and_never_exceeds_the_limit() {
        for part_length in [0, 1, 40, 79, 80, 81, 200] {
            for parent_length in [0, 1, 40, 79, 80, 81, 200] {
                for unit in ["é", "漢", "😀", "a"] {
                    let title = breadcrumb(&unit.repeat(parent_length), &unit.repeat(part_length));
                    assert!(
                        title.chars().count() <= MAX_TITLE_CHARS,
                        "{parent_length}/{part_length}/{unit}: {} chars",
                        title.chars().count()
                    );
                }
            }
        }
    }

    #[test]
    fn three_levels_of_breadcrumbs_keep_the_newest_titles() {
        let mut title = "Top".to_owned();
        for part in
            ["Second level title", "Third level title is longer", "Fourth level is the deepest one of all"]
        {
            title = breadcrumb(&title, part);
            assert!(title.chars().count() <= MAX_TITLE_CHARS, "{title}");
            assert!(title.ends_with(part), "{title}");
        }
        assert!(title.starts_with("… › "), "{title}");
    }
}
