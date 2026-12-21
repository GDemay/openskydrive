//! The tutor mode the person chose, kept between launches in a small file under
//! `~/Library/Application Support/OpenSkyDrive`. A missing or unreadable file means offer.

use crate::settings;
use osd_engine::tutor_mode::TutorMode;

/// The file's name inside the app's folder.
const FILE_NAME: &str = "tutor-mode";

/// The mode a file's text names; anything else is the default, offer.
pub fn parse(text: &str) -> TutorMode {
    TutorMode::from_word(text).unwrap_or_default()
}

/// The file's text for `mode`.
pub fn format(mode: TutorMode) -> String {
    format!("{}\n", mode.word())
}

/// The mode saved by an earlier launch, or offer.
pub fn load() -> TutorMode {
    settings::read(FILE_NAME).map_or_else(TutorMode::default, |text| parse(&text))
}

/// [`load`] for the setting file at `path`.
#[cfg(test)]
fn load_at(path: &std::path::Path) -> TutorMode {
    settings::read_at(path).map_or_else(TutorMode::default, |text| parse(&text))
}

/// Saves the mode `current` gives for the next launch. `current` is read while saves are
/// held, so the file always ends with the latest mode even when two saves meet.
///
/// # Errors
/// Returns an error when the home folder is unknown or the file cannot be written.
pub fn save(current: impl FnOnce() -> TutorMode) -> std::io::Result<()> {
    settings::write_current(FILE_NAME, || format(current()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mode_reads_back_as_itself() {
        for mode in TutorMode::ALL {
            assert_eq!(parse(&format(mode)), mode);
        }
        assert_eq!(format(TutorMode::Always), "always\n");
        assert_eq!(format(TutorMode::Off), "off\n");
    }

    #[test]
    fn saved_modes_load_back_from_a_fresh_folder() {
        let home = crate::settings::tests::TempHome::new("tutor");
        let file = home.0.join("OpenSkyDrive").join(FILE_NAME);
        assert_eq!(load_at(&file), TutorMode::Offer, "a missing file means offer");
        for mode in TutorMode::ALL {
            settings::write_at(&file, &format(mode)).expect("saved");
            assert_eq!(load_at(&file), mode);
        }
    }

    #[test]
    fn an_unreadable_file_means_offer() {
        let home = crate::settings::tests::TempHome::new("tutor-bytes");
        let file = home.0.join(FILE_NAME);
        std::fs::create_dir_all(&home.0).expect("folder");
        std::fs::write(&file, [0xff, 0xfe]).expect("bytes");
        assert_eq!(load_at(&file), TutorMode::Offer);
    }

    #[test]
    fn spacing_case_and_line_endings_are_forgiven() {
        for (text, expected) in [
            ("off", TutorMode::Off),
            ("off\n\n\n", TutorMode::Off),
            ("\r\nalways\r\n", TutorMode::Always),
            ("\t Always \t", TutorMode::Always),
            ("OFFER", TutorMode::Offer),
            ("oFf", TutorMode::Off),
        ] {
            assert_eq!(parse(text), expected, "{text:?}");
        }
    }

    #[test]
    fn extra_lines_or_words_make_the_file_unknown_so_it_means_offer() {
        // The file holds one word: anything more is not guessed at.
        for text in ["off\nalways", "always\r\noff\r\n", "off # quiet", "mode=off", "\u{feff}off", "ofF1"] {
            assert_eq!(parse(text), TutorMode::Offer, "{text:?}");
        }
    }

    #[test]
    fn an_empty_or_unknown_file_means_offer() {
        for text in ["", "\n", "on", "always always", "\u{0}", "yes"] {
            assert_eq!(parse(text), TutorMode::Offer, "{text:?}");
        }
        assert_eq!(parse("  OFF \r\n"), TutorMode::Off);
    }
}
