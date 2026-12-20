//! A written reply shown on the screen for a few seconds, as a label near the bottom.
//! Pure layout, no drawing.

use osd_command::{Color, Command, Point, Shape, ShapeKind, Style};
use std::time::Duration;

/// The id of the caption's label, so a newer reply replaces it and the timer clears only it.
pub const CAPTION_ID: &str = "osd_reply";
/// Font size of the caption, in picture pixels.
const FONT_SIZE: f64 = 20.0;
/// Most characters on one line of the caption.
const LINE_CHARS: usize = 56;
/// Most lines shown; a longer reply ends with an ellipsis.
const MAX_LINES: usize = 4;
/// Rough width of one character, as a share of the font size, for centring.
const CHAR_WIDTH: f64 = 0.55;
/// Height of one line, as a share of the font size.
const LINE_HEIGHT: f64 = 1.25;
/// The caption's bottom edge sits this share of the picture's height above its bottom,
/// clear of the Dock.
const BOTTOM_SHARE: f64 = 0.12;
/// Shortest time a caption stays up.
const BASE_TIME: Duration = Duration::from_secs(4);
/// Extra time per character, for reading.
const PER_CHAR: Duration = Duration::from_millis(60);
/// Longest time a caption stays up.
const MAX_TIME: Duration = Duration::from_secs(12);

/// Breaks `text` into lines of at most [`LINE_CHARS`] characters at spaces, at most
/// [`MAX_LINES`] of them. Runs of space and control characters become one space; a word
/// longer than a line is cut. Empty when there are no words.
pub fn wrap(text: &str) -> Vec<String> {
    let cleaned: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut is_cut = false;
    for word in cleaned.split_whitespace() {
        let word: String = word.chars().take(LINE_CHARS).collect();
        let needed = if line.is_empty() { 0 } else { line.chars().count() + 1 };
        if needed + word.chars().count() > LINE_CHARS && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
            if lines.len() == MAX_LINES {
                is_cut = true;
                break;
            }
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(&word);
    }
    if !line.is_empty() && lines.len() < MAX_LINES {
        lines.push(line);
    }
    if is_cut && let Some(last) = lines.last_mut() {
        let kept: String = last.chars().take(LINE_CHARS - 1).collect();
        *last = format!("{}…", kept.trim_end());
    }
    lines
}

/// The command that shows `text` as a caption on a picture of `width` x `height` pixels, or
/// `None` when it has no words.
pub fn caption(text: &str, width: f64, height: f64) -> Option<Command> {
    let lines = wrap(text);
    let longest = lines.iter().map(|line| line.chars().count()).max()?;
    let text_width = longest as f64 * FONT_SIZE * CHAR_WIDTH;
    let text_height = lines.len() as f64 * FONT_SIZE * LINE_HEIGHT;
    let x = ((width - text_width) / 2.0).max(FONT_SIZE);
    let y = (height * (1.0 - BOTTOM_SHARE) - text_height).max(FONT_SIZE);
    Some(Command::Draw(Shape {
        id: Some(CAPTION_ID.to_owned()),
        kind: ShapeKind::Label { origin: Point::new(x, y), text: lines.join("\n"), size: FONT_SIZE },
        style: Style {
            stroke: Some(Color { r: 255, g: 255, b: 255, a: 240 }),
            fill: Some(Color { r: 20, g: 20, b: 28, a: 210 }),
            width: 0.0,
        },
    }))
}

/// How long a caption of `text` stays up: long enough to read it.
pub fn caption_time(text: &str) -> Duration {
    let chars = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
    BASE_TIME.saturating_add(PER_CHAR.saturating_mul(chars)).min(MAX_TIME)
}

/// The command that takes the caption away.
pub fn clear_caption() -> Command {
    Command::Clear { id: Some(CAPTION_ID.to_owned()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_is_one_line_and_spaces_are_tidied() {
        assert_eq!(wrap("  Done.\n It is  open. "), vec!["Done. It is open."]);
        assert!(wrap(" \n\t").is_empty());
    }

    #[test]
    fn long_text_wraps_at_spaces_and_is_cut_with_an_ellipsis() {
        let text = "word ".repeat(100);
        let lines = wrap(&text);
        assert_eq!(lines.len(), MAX_LINES);
        assert!(lines.iter().all(|line| line.chars().count() <= LINE_CHARS));
        assert!(lines.last().is_some_and(|line| line.ends_with('…')));
        let two = wrap(&"abcd ".repeat(15));
        assert_eq!(two.len(), 2);
        assert!(!two[1].ends_with('…'));
    }

    #[test]
    fn a_word_longer_than_a_line_is_cut() {
        let lines = wrap(&"x".repeat(200));
        assert_eq!(lines, vec!["x".repeat(LINE_CHARS)]);
    }

    #[test]
    fn the_caption_is_a_named_label_inside_the_picture() {
        let Some(Command::Draw(shape)) = caption("Done, the page is open.", 1280.0, 828.0) else {
            panic!("a label is drawn");
        };
        assert_eq!(shape.id.as_deref(), Some(CAPTION_ID));
        let ShapeKind::Label { origin, text, .. } = shape.kind else { panic!("a label") };
        assert_eq!(text, "Done, the page is open.");
        assert!(origin.x > 0.0 && origin.x < 640.0, "centred: {}", origin.x);
        assert!(origin.y > 414.0 && origin.y < 828.0, "in the lower half: {}", origin.y);
        assert!(caption(" ", 1280.0, 828.0).is_none());
        assert_eq!(clear_caption(), Command::Clear { id: Some(CAPTION_ID.to_owned()) });
    }

    #[test]
    fn longer_text_stays_up_longer_within_limits() {
        assert_eq!(caption_time(""), BASE_TIME);
        assert!(caption_time("a few words here") > caption_time("ok"));
        assert_eq!(caption_time(&"a".repeat(10_000)), MAX_TIME);
    }
}
