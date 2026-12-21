//! The reply mode the person chose, kept between launches in a small file under
//! `~/Library/Application Support/OpenSkyDrive`. A missing or unreadable file means voice.

use crate::settings;
use osd_engine::reply_mode::ReplyMode;

/// The file's name inside the app's folder.
const FILE_NAME: &str = "reply-mode";

/// The mode a file's text names; anything else is voice.
pub fn parse(text: &str) -> ReplyMode {
    ReplyMode::from_word(text).unwrap_or_default()
}

/// The file's text for `mode`.
pub fn format(mode: ReplyMode) -> String {
    format!("{}\n", mode.word())
}

/// The mode saved by an earlier launch, or voice.
pub fn load() -> ReplyMode {
    settings::read(FILE_NAME).map_or_else(ReplyMode::default, |text| parse(&text))
}

/// Saves the mode `current` gives for the next launch. `current` is read while saves are
/// held, so the file always ends with the latest mode even when two saves meet.
///
/// # Errors
/// Returns an error when the home folder is unknown or the file cannot be written.
pub fn save(current: impl FnOnce() -> ReplyMode) -> std::io::Result<()> {
    settings::write_current(FILE_NAME, || format(current()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mode_reads_back_as_itself() {
        for mode in [ReplyMode::Voice, ReplyMode::Text] {
            assert_eq!(parse(&format(mode)), mode);
        }
        assert_eq!(format(ReplyMode::Text), "text\n");
    }

    #[test]
    fn an_empty_or_unknown_file_means_voice() {
        for text in ["", "\n", "loud", "text text", "\u{0}"] {
            assert_eq!(parse(text), ReplyMode::Voice, "{text:?}");
        }
        assert_eq!(parse("  Text \r\n"), ReplyMode::Text);
    }
}
