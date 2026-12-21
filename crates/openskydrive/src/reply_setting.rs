//! The reply mode the person chose, kept between launches in a small file under
//! `~/Library/Application Support/OpenSkyDrive`. A missing or unreadable file means voice.

use osd_engine::reply_mode::ReplyMode;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The file's name inside the app's folder.
const FILE_NAME: &str = "reply-mode";

/// The setting file, or `None` when the home folder is unknown. The path is put together by
/// hand: the app never changes its working folder.
fn path() -> Option<PathBuf> {
    path_in(std::env::var_os("HOME").as_deref())
}

fn path_in(home: Option<&OsStr>) -> Option<PathBuf> {
    home.map(Path::new)
        .filter(|home| home.is_absolute())
        .map(|home| home.join("Library/Application Support/OpenSkyDrive").join(FILE_NAME))
}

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
    path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map_or_else(ReplyMode::default, |text| parse(&text))
}

/// Saves `mode` for the next launch.
///
/// # Errors
/// Returns an error when the home folder is unknown or the file cannot be written.
pub fn save(mode: ReplyMode) -> std::io::Result<()> {
    let path = path().ok_or_else(|| std::io::Error::other("the home folder is unknown"))?;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(path, format(mode))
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

    #[test]
    fn the_file_lives_in_the_apps_folder_under_an_absolute_home() {
        assert_eq!(
            path_in(Some(OsStr::new("/Users/someone"))),
            Some(PathBuf::from("/Users/someone/Library/Application Support/OpenSkyDrive/reply-mode"))
        );
        assert_eq!(path_in(Some(OsStr::new("relative"))), None);
        assert_eq!(path_in(None), None);
    }
}
