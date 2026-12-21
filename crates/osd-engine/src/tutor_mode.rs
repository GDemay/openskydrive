//! How readily the model teaches on the board, and the `tutor_mode` tool that lets the
//! model change it at the person's request.
//!
//! The mode is shared between the menu, the conductor and the worker. A change reaches a
//! running session as a short system note ([`TutorMode::note`]) rather than a new session
//! setup: the `explain` tool stays offered whatever the mode, and the app refuses it while
//! the mode is off.

use crate::protocol::ToolSpec;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

/// The name of the tool that changes the tutor mode.
pub const TOOL_NAME: &str = "tutor_mode";

/// How readily the model breaks things down on the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TutorMode {
    /// No lessons: `explain` is refused, and the board is used only when the person asks for it or a drawing.
    Off,
    /// For a technical question, one short offer to break it down on the board; `explain`
    /// only once the person agrees or asked for it.
    #[default]
    Offer,
    /// Any request to explain or break something down goes to `explain` at once.
    Always,
}

impl TutorMode {
    /// Every mode, in menu order.
    pub const ALL: [Self; 3] = [Self::Off, Self::Offer, Self::Always];

    /// The word for the mode, in the setting file and in the tool's arguments.
    pub fn word(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Offer => "offer",
            Self::Always => "always",
        }
    }

    /// The mode a word names, ignoring case and surrounding space.
    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.word().eq_ignore_ascii_case(word.trim()))
    }

    /// The menu item's title.
    pub fn title(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Offer => "Offer",
            Self::Always => "Always",
        }
    }

    /// What the model is told about the mode: in its instructions at the start of a session,
    /// and as a system note when the mode changes. Our own wording.
    pub fn note(self) -> &'static str {
        match self {
            Self::Off => {
                "Tutor mode is off: do not call `explain` and do not offer the board. Use `board` (`frame` \
                 too) only when the person asks for the board or a drawing; otherwise answer in words."
            }
            Self::Offer => {
                "Tutor mode is offer: when the person asks something technical, answer briefly and offer in \
                 one short sentence to break it down on the board. Call `explain` only if they agree, or if \
                 they asked for the board or an explanation outright."
            }
            Self::Always => {
                "Tutor mode is always: whenever the person asks you to explain, teach or break something \
                 down, call `explain` straight away, without offering first."
            }
        }
    }

    /// The result for an `explain` call while the mode is off.
    pub const OFF_RESULT: &str =
        "Not done: tutor mode is off. Answer in words; draw with `board` only if the person asks for it.";

    fn to_bits(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Offer => 1,
            Self::Always => 2,
        }
    }

    fn from_bits(bits: u8) -> Self {
        match bits {
            0 => Self::Off,
            2 => Self::Always,
            _ => Self::Offer,
        }
    }
}

/// The tutor mode, shared between the menu, the conductor and the worker, so a change
/// applies to the next call at once, also after the session is renewed.
#[derive(Debug, Clone)]
pub struct SharedTutorMode(Arc<AtomicU8>);

impl Default for SharedTutorMode {
    fn default() -> Self {
        Self::new(TutorMode::default())
    }
}

impl SharedTutorMode {
    /// A shared value that starts as `mode`.
    pub fn new(mode: TutorMode) -> Self {
        Self(Arc::new(AtomicU8::new(mode.to_bits())))
    }

    /// The mode now.
    pub fn get(&self) -> TutorMode {
        TutorMode::from_bits(self.0.load(Ordering::SeqCst))
    }

    /// Sets the mode. Returns true when it changed.
    pub fn set(&self, mode: TutorMode) -> bool {
        self.0.swap(mode.to_bits(), Ordering::SeqCst) != mode.to_bits()
    }
}

/// The `tutor_mode` tool, offered to the model with the `explain` tool.
pub fn tool_spec() -> ToolSpec {
    ToolSpec {
        name: TOOL_NAME.to_owned(),
        description: "Use when the person asks to change how you teach on the board: `always` explains on \
                      the board straight away, `offer` offers it first, `off` stops offering it."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "mode": { "type": "string", "enum": TutorMode::ALL.map(TutorMode::word) },
            },
            "required": ["mode"],
            "additionalProperties": false,
        }),
    }
}

/// The mode a `tutor_mode` call asks for, or `None` when its arguments do not name one.
pub fn requested_mode(arguments: &str) -> Option<TutorMode> {
    let value: Value = serde_json::from_str(arguments).ok()?;
    TutorMode::from_word(value.get("mode")?.as_str()?)
}

/// What the model is told after a `tutor_mode` call or a menu change.
pub fn changed_note(mode: TutorMode) -> String {
    format!("The person changed the tutor mode. {}", mode.note())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_round_trip_and_unknown_words_are_none() {
        for mode in TutorMode::ALL {
            assert_eq!(TutorMode::from_word(mode.word()), Some(mode));
            assert_eq!(TutorMode::from_bits(mode.to_bits()), mode);
        }
        assert_eq!(TutorMode::from_word(" ALWAYS\n"), Some(TutorMode::Always));
        assert_eq!(TutorMode::from_word("on"), None);
        assert_eq!(TutorMode::from_word(""), None);
        assert_eq!(TutorMode::default(), TutorMode::Offer);
    }

    #[test]
    fn the_shared_mode_says_when_it_changed() {
        let shared = SharedTutorMode::default();
        assert_eq!(shared.get(), TutorMode::Offer);
        let other = shared.clone();
        assert!(other.set(TutorMode::Off));
        assert_eq!(shared.get(), TutorMode::Off);
        assert!(!shared.set(TutorMode::Off));
        assert!(shared.set(TutorMode::Always));
        assert_eq!(SharedTutorMode::new(TutorMode::Always).get(), TutorMode::Always);
    }

    #[test]
    fn each_mode_tells_the_model_something_different() {
        let off = TutorMode::Off.note();
        assert!(off.contains("do not call `explain`") && off.contains("asks for the board or a drawing"));
        let offer = TutorMode::Offer.note();
        assert!(offer.contains("offer in one short sentence") && offer.contains("only if they agree"));
        let always = TutorMode::Always.note();
        assert!(always.contains("call `explain` straight away") && always.contains("without offering"));
        assert!(off != offer && offer != always && off != always);
        assert!(changed_note(TutorMode::Always).ends_with(always));
        assert!(TutorMode::OFF_RESULT.starts_with("Not done") && TutorMode::OFF_RESULT.contains("`board`"));
    }

    #[test]
    fn the_tool_takes_one_closed_mode() {
        let spec = tool_spec();
        assert_eq!(spec.name, TOOL_NAME);
        assert_eq!(spec.parameters["properties"]["mode"]["enum"], json!(["off", "offer", "always"]));
        assert_eq!(spec.parameters["required"], json!(["mode"]));
        assert_eq!(spec.parameters["additionalProperties"], false);
    }

    #[test]
    fn a_call_names_its_mode_or_nothing() {
        assert_eq!(requested_mode(r#"{"mode":"always"}"#), Some(TutorMode::Always));
        assert_eq!(requested_mode(r#"{"mode":"off"}"#), Some(TutorMode::Off));
        for bad in [r#"{"mode":"sometimes"}"#, r#"{"mode":2}"#, "{}", "not json", ""] {
            assert_eq!(requested_mode(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_call_with_odd_arguments_names_nothing_or_only_a_clean_mode() {
        for bad in [
            r#"{"mode":null}"#,
            r#"{"mode":["off"]}"#,
            r#"{"mode":true}"#,
            r#"{"mode":""}"#,
            r#"{"mode":"   "}"#,
            r#"{"mode":"off always"}"#,
            r#"{"Mode":"off"}"#,
            r#"{"modes":"off"}"#,
            r#"{"mode":"off"} {"mode":"always"}"#,
            r#"["off"]"#,
            r#""off""#,
            "null",
            "[",
        ] {
            assert_eq!(requested_mode(bad), None, "{bad}");
        }
        // Spacing and case are forgiven, like the setting file.
        assert_eq!(requested_mode(r#"{"mode":"  OFF "}"#), Some(TutorMode::Off));
        assert_eq!(requested_mode(r#"{"mode":"Offer\n"}"#), Some(TutorMode::Offer));
    }

    #[test]
    fn extra_keys_in_a_call_do_not_change_the_mode_asked_for() {
        // The schema forbids them, but a call that names its mode is still honoured.
        assert_eq!(requested_mode(r#"{"mode":"always","reason":"asked"}"#), Some(TutorMode::Always));
        // A repeated key takes the last value, as JSON parsers do.
        assert_eq!(requested_mode(r#"{"mode":"off","mode":"always"}"#), Some(TutorMode::Always));
    }

    #[test]
    fn only_ascii_case_is_folded_in_a_mode_word() {
        for word in ["\u{ff2f}\u{ff26}\u{ff26}", "of\u{ff46}", "off\u{0}", "\u{feff}off", "o ff"] {
            assert_eq!(TutorMode::from_word(word), None, "{word:?}");
        }
        assert_eq!(TutorMode::from_word("\u{a0}off\u{a0}"), Some(TutorMode::Off));
    }

    #[test]
    fn unknown_stored_bits_fall_back_to_offer() {
        for bits in [3_u8, 4, 127, 255] {
            assert_eq!(TutorMode::from_bits(bits), TutorMode::Offer, "{bits}");
        }
    }

    #[test]
    fn every_mode_has_a_distinct_complete_note_and_title() {
        let notes: Vec<&str> = TutorMode::ALL.iter().map(|mode| mode.note()).collect();
        let titles: Vec<&str> = TutorMode::ALL.iter().map(|mode| mode.title()).collect();
        for (mode, note) in TutorMode::ALL.iter().zip(&notes) {
            assert!(note.starts_with(&format!("Tutor mode is {}:", mode.word())), "{note}");
            assert!(note.ends_with('.') && !note.contains('\n'), "{note}");
            assert!(note.contains("`explain`"), "{note}");
            assert_eq!(mode.title().to_lowercase(), mode.word());
        }
        let unique =
            |items: &[&str]| items.iter().enumerate().all(|(i, a)| items[i + 1..].iter().all(|b| a != b));
        assert!(unique(&notes) && unique(&titles));
        // Only the off note forbids `explain`, and only the always note skips the offer.
        assert_eq!(notes.iter().filter(|note| note.contains("do not call `explain`")).count(), 1);
        assert_eq!(notes.iter().filter(|note| note.contains("without offering")).count(), 1);
        // The change note wraps each of them without altering it.
        for note in notes {
            assert!(
                changed_note(TutorMode::ALL.into_iter().find(|m| m.note() == note).expect("mode"))
                    .contains(note)
            );
        }
    }

    #[test]
    fn the_off_refusal_is_a_plain_instruction_without_a_lesson() {
        let text = TutorMode::OFF_RESULT;
        assert!(text.starts_with("Not done: tutor mode is off."));
        assert!(text.contains("Answer in words") && text.contains("only if the person asks"));
        assert!(!text.contains('\n') && !text.contains("Lesson content"));
    }

    #[test]
    fn the_tool_spec_has_a_description_and_one_property() {
        let spec = tool_spec();
        assert!(spec.description.contains("always") && spec.description.contains("offer"));
        assert!(spec.description.contains("off"));
        assert_eq!(spec.parameters["type"], "object");
        assert_eq!(spec.parameters["properties"].as_object().map(|o| o.len()), Some(1));
        assert_eq!(spec.parameters["properties"]["mode"]["type"], "string");
    }
}
