//! The words of the confirm chip, without any drawing.

/// The chip's text: the question, then how long is left before no answer counts as no.
pub fn chip_text(question: &str, seconds_left: u64) -> String {
    format!("{question}\nNo answer in {seconds_left} s means no.")
}

#[cfg(test)]
mod tests {
    use super::chip_text;

    #[test]
    fn the_chip_says_that_no_answer_means_no() {
        assert_eq!(
            chip_text("Allow OpenSkyDrive to click \"Pay now\"?", 12),
            "Allow OpenSkyDrive to click \"Pay now\"?\nNo answer in 12 s means no."
        );
    }

    #[test]
    fn zero_seconds_left_is_shown_as_zero() {
        assert_eq!(chip_text("Allow?", 0), "Allow?\nNo answer in 0 s means no.");
    }

    #[test]
    fn a_very_large_count_is_shown_in_full() {
        assert_eq!(chip_text("Allow?", u64::MAX), "Allow?\nNo answer in 18446744073709551615 s means no.");
    }

    #[test]
    fn an_empty_question_leaves_the_second_line_alone() {
        assert_eq!(chip_text("", 5), "\nNo answer in 5 s means no.");
    }
}
