//! The language the person chose, kept between launches in a small file under
//! `~/Library/Application Support/OpenSkyDrive`. A missing or unreadable file means English.

use crate::settings;
use osd_engine::language::Language;

/// The file's name inside the app's folder.
const FILE_NAME: &str = "language";

/// The language a file's text names; anything else is the default (English).
pub fn parse(text: &str) -> Language {
    Language::from_word(text).unwrap_or_default()
}

/// The file's text for `language`.
pub fn format(language: Language) -> String {
    format!("{}\n", language.word())
}

/// The language saved by an earlier launch, or English.
pub fn load() -> Language {
    settings::read(FILE_NAME).map_or_else(Language::default, |text| parse(&text))
}

#[cfg(test)]
fn load_at(path: &std::path::Path) -> Language {
    settings::read_at(path).map_or_else(Language::default, |text| parse(&text))
}

/// Saves the language `current` gives for the next launch.
///
/// # Errors
/// Returns an error when the home folder is unknown or the file cannot be written.
pub fn save(current: impl FnOnce() -> Language) -> std::io::Result<()> {
    settings::write_current(FILE_NAME, || format(current()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_reads_back_as_itself() {
        for language in Language::ALL {
            assert_eq!(parse(&format(language)), language);
        }
        assert_eq!(format(Language::French), "fr\n");
        assert_eq!(format(Language::Auto), "auto\n");
    }

    #[test]
    fn saved_languages_load_back_from_a_fresh_folder() {
        let home = crate::settings::tests::TempHome::new("language");
        let file = home.0.join("OpenSkyDrive").join(FILE_NAME);
        assert_eq!(load_at(&file), Language::English);
        for language in Language::ALL {
            settings::write_at(&file, &format(language)).expect("saved");
            assert_eq!(load_at(&file), language);
        }
    }

    #[test]
    fn unknown_or_corrupt_files_fall_back_to_english() {
        let home = crate::settings::tests::TempHome::new("language-bad");
        let file = home.0.join(FILE_NAME);
        std::fs::create_dir_all(&home.0).expect("folder");
        std::fs::write(&file, [0xff, 0xfe]).expect("bytes");
        assert_eq!(load_at(&file), Language::English);
        for text in ["", "\n", "klingon", "fr\nen", "fr # comment"] {
            assert_eq!(parse(text), Language::English, "{text:?}");
        }
    }
}
