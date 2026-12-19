//! Pulls complete command lines out of a tool call's arguments while they are still streaming.
//!
//! The arguments are a JSON object such as `{"commands":"move 10,10\\nclick"}` that arrives in
//! arbitrary pieces. Waiting for the whole object would delay the first action, so this reads
//! the `commands` string as it arrives and hands over each line the moment it is complete.

/// The argument that carries the command lines.
const FIELD: &str = "commands";

/// Finds the top-level `commands` field by skimming the JSON around it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Seeker {
    /// Nesting depth of objects and arrays; the field must be at depth 1.
    depth: u32,
    is_in_string: bool,
    is_escaped: bool,
    /// The string being read, kept only as far as needed to compare it with [`FIELD`].
    current: String,
    /// The last complete string at this position, a candidate key.
    last_string: Option<String>,
    /// True after `"commands":` at depth 1, while its value has not started.
    is_value_next: bool,
}

impl Seeker {
    /// Reads one character. Returns true when it is the opening quote of the field's value.
    fn step(&mut self, character: char) -> bool {
        if self.is_in_string {
            match character {
                _ if self.is_escaped => {
                    self.is_escaped = false;
                    self.keep('\u{0}');
                }
                '\\' => self.is_escaped = true,
                '"' => {
                    self.is_in_string = false;
                    self.last_string = Some(std::mem::take(&mut self.current));
                }
                other => self.keep(other),
            }
            return false;
        }
        match character {
            '"' if self.is_value_next => return true,
            '"' => {
                self.is_in_string = true;
                self.current.clear();
            }
            ':' => self.is_value_next = self.depth == 1 && self.last_string.as_deref() == Some(FIELD),
            '{' | '[' => {
                self.depth += 1;
                self.forget();
            }
            '}' | ']' => {
                self.depth = self.depth.saturating_sub(1);
                self.forget();
            }
            character if character.is_whitespace() => {}
            _ => self.forget(),
        }
        false
    }

    /// Remembers a string character, up to one more than the field name needs. An escaped
    /// character is stored as a placeholder so an escaped spelling never matches.
    fn keep(&mut self, character: char) {
        if self.current.len() <= FIELD.len() {
            self.current.push(character);
        }
    }

    fn forget(&mut self) {
        self.last_string = None;
        self.is_value_next = false;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    /// Before the opening quote of the `commands` value.
    Seeking(Seeker),
    /// Inside the string value.
    Text,
    /// After a backslash.
    Escape,
    /// Inside a `\uXXXX` escape, with the hex digits read so far.
    Unicode(String),
    /// After the closing quote. Everything else is ignored.
    Done,
    /// After an invalid escape. Everything else is ignored and the value counts as incomplete.
    Malformed,
}

/// Incremental reader for the `commands` argument.
#[derive(Debug, Clone)]
pub struct LineStream {
    state: State,
    line: String,
    /// First half of a surrogate pair, waiting for its second half.
    high_surrogate: Option<u16>,
}

impl Default for LineStream {
    fn default() -> Self {
        Self { state: State::Seeking(Seeker::default()), line: String::new(), high_surrogate: None }
    }
}

impl LineStream {
    /// Feeds the next piece of the arguments and returns the lines it completed. Blank lines
    /// are dropped. A line is complete only at a line break or at the closing quote, so a
    /// reply that is cut off never yields a partial command.
    pub fn feed(&mut self, piece: &str) -> Vec<String> {
        let mut lines = Vec::new();
        for character in piece.chars() {
            self.step(character, &mut lines);
        }
        lines
    }

    /// True once the closing quote has been read: every line of the value was handed over.
    /// False if the value was cut off, never appeared, or contained an invalid escape.
    pub fn is_done(&self) -> bool {
        self.state == State::Done
    }

    /// True once nothing more will be read, whether the value ended properly or not.
    pub fn has_stopped(&self) -> bool {
        matches!(self.state, State::Done | State::Malformed)
    }

    fn step(&mut self, character: char, lines: &mut Vec<String>) {
        match &mut self.state {
            State::Seeking(seeker) => {
                if seeker.step(character) {
                    self.state = State::Text;
                }
            }
            State::Text => match character {
                '"' => {
                    self.end_line(lines);
                    self.state = State::Done;
                }
                '\\' => self.state = State::Escape,
                other => self.push(other, lines),
            },
            State::Escape => {
                let decoded = match character {
                    'n' => Some('\n'),
                    't' => Some('\t'),
                    'r' => Some('\r'),
                    'b' => Some('\u{8}'),
                    'f' => Some('\u{c}'),
                    '"' | '\\' | '/' => Some(character),
                    'u' => None,
                    _ => {
                        self.state = State::Malformed;
                        return;
                    }
                };
                match decoded {
                    Some(decoded) => {
                        self.state = State::Text;
                        self.push(decoded, lines);
                    }
                    None => self.state = State::Unicode(String::new()),
                }
            }
            State::Unicode(digits) => {
                digits.push(character);
                if digits.len() < 4 {
                    return;
                }
                let is_hex = digits.chars().all(|digit| digit.is_ascii_hexdigit());
                let Some(unit) = u16::from_str_radix(digits, 16).ok().filter(|_| is_hex) else {
                    self.state = State::Malformed;
                    return;
                };
                self.state = State::Text;
                self.push_code_unit(unit, lines);
            }
            State::Done | State::Malformed => {}
        }
    }

    /// Adds one UTF-16 code unit, joining surrogate pairs.
    fn push_code_unit(&mut self, unit: u16, lines: &mut Vec<String>) {
        if (0xD800..0xDC00).contains(&unit) {
            self.flush_unpaired_surrogate();
            self.high_surrogate = Some(unit);
            return;
        }
        let units = match self.high_surrogate.take() {
            Some(high) => vec![high, unit],
            None => vec![unit],
        };
        for decoded in char::decode_utf16(units) {
            self.push(decoded.unwrap_or(char::REPLACEMENT_CHARACTER), lines);
        }
    }

    fn push(&mut self, character: char, lines: &mut Vec<String>) {
        self.flush_unpaired_surrogate();
        if character == '\n' {
            self.end_line(lines);
        } else {
            self.line.push(character);
        }
    }

    /// A first half of a surrogate pair that was never followed by its second half becomes
    /// the replacement character, in place, instead of joining some later escape.
    fn flush_unpaired_surrogate(&mut self) {
        if self.high_surrogate.take().is_some() {
            self.line.push(char::REPLACEMENT_CHARACTER);
        }
    }

    fn end_line(&mut self, lines: &mut Vec<String>) {
        self.flush_unpaired_surrogate();
        let mut line = std::mem::take(&mut self.line);
        if line.ends_with('\r') {
            line.pop();
        }
        if !line.trim().is_empty() {
            lines.push(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(pieces: &[&str]) -> Vec<String> {
        let mut stream = LineStream::default();
        pieces.iter().flat_map(|piece| stream.feed(piece)).collect()
    }

    #[test]
    fn yields_each_line_as_soon_as_it_ends() {
        let mut stream = LineStream::default();
        assert!(stream.feed("{\"comm").is_empty());
        assert!(stream.feed("ands\": \"move 10,").is_empty());
        assert_eq!(stream.feed("10\\ncli"), vec!["move 10,10"]);
        assert!(!stream.is_done());
        assert_eq!(stream.feed("ck\"}"), vec!["click"]);
        assert!(stream.is_done());
    }

    #[test]
    fn decodes_escapes_split_across_pieces() {
        let lines = feed_all(&[
            "{\"commands\":\"text say \\",
            "\"hi\\\" \\\\ \\u00",
            "e9 \\ud83d",
            "\\ude00\\",
            "nstop\"}",
        ]);
        assert_eq!(lines, vec!["text say \"hi\" \\ é 😀", "stop"]);
    }

    #[test]
    fn keeps_leading_spaces_and_drops_blank_lines() {
        let lines = feed_all(&["{\"commands\":\"text   x\\r\\n\\n  \\nclick\\n\"}"]);
        assert_eq!(lines, vec!["text   x", "click"]);
    }

    #[test]
    fn end_line_strips_trailing_cr_and_skips_whitespace_only_cr_lines() {
        let lines = feed_all(&["{\"commands\":\"move 1,2\\r\\n   \\r\\n\\r\\nclick\\r\"}"]);
        assert_eq!(lines, vec!["move 1,2", "click"]);
    }

    #[test]
    fn a_cut_off_reply_yields_no_partial_line() {
        let mut stream = LineStream::default();
        assert_eq!(stream.feed("{\"commands\":\"click 5,5\\ntext hel"), vec!["click 5,5"]);
        assert!(!stream.is_done());
    }

    #[test]
    fn ignores_other_fields_and_text_after_the_value() {
        let lines = feed_all(&["{\"note\":\"x\",\"commands\":\"stop\",\"more\":\"click\"}"]);
        assert_eq!(lines, vec!["stop"]);
    }

    #[test]
    fn malformed_escapes_stop_the_stream() {
        let mut stream = LineStream::default();
        assert!(stream.feed("{\"commands\":\"click\\q 1,1\\nstop\"}").is_empty());
        assert!(stream.has_stopped());
        assert!(!stream.is_done());
        assert!(feed_all(&["{\"commands\":\"a\\uZZZZ\\nstop\"}"]).is_empty());
    }

    const SAMPLE_DOCUMENT: &str = "{\"note\":\"x\",\"commands\":\"move 1,2\\ntext say \\\"hi\\\" \\u00e9 \\ud83d\\ude00\\r\\n\\n click\\nstop\"}";

    #[test]
    fn every_split_point_yields_the_same_lines() {
        let expected = feed_all(&[SAMPLE_DOCUMENT]);
        assert_eq!(expected, vec!["move 1,2", "text say \"hi\" é 😀", " click", "stop"]);
        let boundaries: Vec<usize> = SAMPLE_DOCUMENT
            .char_indices()
            .map(|(index, _)| index)
            .chain(std::iter::once(SAMPLE_DOCUMENT.len()))
            .collect();
        for &split in &boundaries {
            let (head, tail) = SAMPLE_DOCUMENT.split_at(split);
            assert_eq!(feed_all(&[head, tail]), expected, "split at {split}");
        }
        for &first in &boundaries {
            for &second in boundaries.iter().filter(|&&index| index >= first) {
                let pieces =
                    [&SAMPLE_DOCUMENT[..first], &SAMPLE_DOCUMENT[first..second], &SAMPLE_DOCUMENT[second..]];
                assert_eq!(feed_all(&pieces), expected, "splits at {first} and {second}");
            }
        }
    }

    #[test]
    fn one_character_at_a_time_matches_whole_feed() {
        let expected = feed_all(&[SAMPLE_DOCUMENT]);
        let singles: Vec<String> = SAMPLE_DOCUMENT.chars().map(String::from).collect();
        let pieces: Vec<&str> = singles.iter().map(String::as_str).collect();
        assert_eq!(feed_all(&pieces), expected);
    }

    #[test]
    fn an_escaped_quote_before_a_newline_does_not_end_the_value() {
        let lines = feed_all(&["{\"commands\":\"text a\\\"\\nclick\"}"]);
        assert_eq!(lines, vec!["text a\"", "click"]);
        let mut stream = LineStream::default();
        stream.feed("{\"commands\":\"text a\\\"\\ncl");
        assert!(!stream.is_done());
    }

    #[test]
    fn an_escaped_backslash_before_a_quote_ends_the_value() {
        let mut stream = LineStream::default();
        assert_eq!(stream.feed("{\"commands\":\"text a\\\\\"}"), vec!["text a\\"]);
        assert!(stream.is_done());
    }

    #[test]
    fn commands_inside_another_key_or_value_is_not_the_field() {
        let cases = [
            "{\"my_commands\":\"evil\",\"commands\":\"real\"}",
            "{\"xcommands\":\"evil\",\"commands\":\"real\"}",
            "{\"commandsx\":\"evil\",\"commands\":\"real\"}",
            "{\"note\":\"commands\",\"commands\":\"real\"}",
            "{\"note\":\"\\\"commands\\\":\\\"evil\",\"commands\":\"real\"}",
            "{\"note\":\"the commands: \\\"evil\",\"commands\":\"real\"}",
            "{\"Commands\":\"evil\",\"commands\":\"real\"}",
        ];
        for document in cases {
            assert_eq!(feed_all(&[document]), vec!["real"], "{document}");
        }
    }

    #[test]
    fn a_nested_commands_key_is_not_the_top_level_field() {
        // Arguments are a flat object, but a nested key of the same name must not win over the
        // real one if the model ever nests.
        let lines = feed_all(&["{\"extra\":{\"commands\":\"evil\"},\"commands\":\"real\"}"]);
        assert_eq!(lines, vec!["real"]);
    }

    #[test]
    fn whitespace_around_the_colon_is_accepted() {
        assert_eq!(feed_all(&["{ \"commands\" \n :\t \"stop\" }"]), vec!["stop"]);
    }

    #[test]
    fn a_lone_high_surrogate_does_not_leak_into_a_later_escape() {
        // "\ud83d" is unpaired and followed by plain text; the low half later is also unpaired.
        let lines = feed_all(&["{\"commands\":\"text a\\ud83dX\\ude00 b\"}"]);
        assert!(lines[0].starts_with("text a"));
        assert!(!lines[0].contains('😀'), "unpaired surrogates must not be glued together: {lines:?}");
    }

    #[test]
    fn consecutive_high_surrogates_keep_the_second_for_a_following_low_surrogate() {
        assert_eq!(feed_all(&["{\"commands\":\"text \\ud83d\\ud83d\\ude00\"}"]), vec!["text \u{FFFD}😀"]);
        assert_eq!(
            feed_all(&["{\"commands\":\"text \\ud83d", "\\ud83d", "\\ude00\"}"]),
            vec!["text \u{FFFD}😀"]
        );
        assert_eq!(
            feed_all(&["{\"commands\":\"text \\ud83d\\ud83d\\ud83d\\ude00\"}"]),
            vec!["text \u{FFFD}\u{FFFD}😀"]
        );
        assert_eq!(feed_all(&["{\"commands\":\"text \\ud83d\\ud83dX\"}"]), vec!["text \u{FFFD}\u{FFFD}X"]);
    }

    #[test]
    fn empty_and_missing_values_yield_nothing() {
        assert!(feed_all(&["{\"commands\":\"\"}"]).is_empty());
        assert!(feed_all(&["{}"]).is_empty());
        assert!(feed_all(&["{\"commands\":null}"]).is_empty());
        assert!(feed_all(&[""]).is_empty());
    }

    #[test]
    fn pieces_after_done_are_ignored() {
        let mut stream = LineStream::default();
        assert_eq!(stream.feed("{\"commands\":\"a\"}"), vec!["a"]);
        assert!(stream.feed("{\"commands\":\"b\"}").is_empty());
        assert!(stream.is_done());
    }
}
