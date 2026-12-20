//! Whether the model's replies are spoken or written, and the `reply_mode` tool that lets the
//! model switch at the person's request.

use crate::protocol::ToolSpec;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The name of the tool that switches between spoken and written replies.
pub const TOOL_NAME: &str = "reply_mode";

/// How the model's replies come out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplyMode {
    /// Spoken aloud.
    #[default]
    Voice,
    /// Written on the screen, with no sound.
    Text,
}

impl ReplyMode {
    /// The word for the mode, in the setting file and in the tool's arguments.
    pub fn word(self) -> &'static str {
        match self {
            Self::Voice => "voice",
            Self::Text => "text",
        }
    }

    /// The mode a word names, ignoring case and surrounding space.
    pub fn from_word(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "voice" => Some(Self::Voice),
            "text" => Some(Self::Text),
            _ => None,
        }
    }

    /// The Realtime output modality for a reply in this mode.
    pub fn modality(self) -> &'static str {
        match self {
            Self::Voice => "audio",
            Self::Text => "text",
        }
    }

    /// What the model is told once the mode is in force.
    pub fn note(self) -> &'static str {
        match self {
            Self::Voice => "Replies are now spoken.",
            Self::Text => "Replies are now written on the screen, not spoken: use a few words.",
        }
    }
}

/// The reply mode, shared between the menu, the conductor and the connection, so a change
/// applies to the next reply, also after the session is renewed.
#[derive(Debug, Clone, Default)]
pub struct SharedReplyMode(Arc<AtomicBool>);

impl SharedReplyMode {
    /// A shared value that starts as `mode`.
    pub fn new(mode: ReplyMode) -> Self {
        Self(Arc::new(AtomicBool::new(mode == ReplyMode::Text)))
    }

    /// The mode now.
    pub fn get(&self) -> ReplyMode {
        if self.0.load(Ordering::SeqCst) { ReplyMode::Text } else { ReplyMode::Voice }
    }

    /// Sets the mode. Returns true when it changed.
    pub fn set(&self, mode: ReplyMode) -> bool {
        self.0.swap(mode == ReplyMode::Text, Ordering::SeqCst) != (mode == ReplyMode::Text)
    }
}

/// The `reply_mode` tool, offered to the model like an added app's tool.
pub fn tool_spec() -> ToolSpec {
    ToolSpec {
        name: TOOL_NAME.to_owned(),
        description: "Use when the person asks to reply in text or in voice: text writes replies on \
                      the screen, voice speaks them."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "mode": { "type": "string", "enum": [ReplyMode::Voice.word(), ReplyMode::Text.word()] },
            },
            "required": ["mode"],
            "additionalProperties": false,
        }),
    }
}

/// The mode a `reply_mode` call asks for, or `None` when its arguments do not name one.
pub fn requested_mode(arguments: &str) -> Option<ReplyMode> {
    let value: Value = serde_json::from_str(arguments).ok()?;
    ReplyMode::from_word(value.get("mode")?.as_str()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_round_trip_and_unknown_words_are_none() {
        for mode in [ReplyMode::Voice, ReplyMode::Text] {
            assert_eq!(ReplyMode::from_word(mode.word()), Some(mode));
        }
        assert_eq!(ReplyMode::from_word(" TEXT\n"), Some(ReplyMode::Text));
        assert_eq!(ReplyMode::from_word("audio"), None);
        assert_eq!(ReplyMode::from_word(""), None);
    }

    #[test]
    fn the_shared_mode_says_when_it_changed() {
        let shared = SharedReplyMode::default();
        assert_eq!(shared.get(), ReplyMode::Voice);
        let other = shared.clone();
        assert!(other.set(ReplyMode::Text));
        assert_eq!(shared.get(), ReplyMode::Text);
        assert!(!shared.set(ReplyMode::Text));
        assert!(shared.set(ReplyMode::Voice));
        assert_eq!(SharedReplyMode::new(ReplyMode::Text).get(), ReplyMode::Text);
    }

    #[test]
    fn the_tool_takes_one_closed_mode() {
        let spec = tool_spec();
        assert_eq!(spec.name, TOOL_NAME);
        assert!(spec.description.contains("text or in voice"));
        assert_eq!(spec.parameters["properties"]["mode"]["enum"], json!(["voice", "text"]));
        assert_eq!(spec.parameters["required"], json!(["mode"]));
        assert_eq!(spec.parameters["additionalProperties"], false);
    }

    #[test]
    fn a_call_names_its_mode_or_nothing() {
        assert_eq!(requested_mode(r#"{"mode":"text"}"#), Some(ReplyMode::Text));
        assert_eq!(requested_mode(r#"{"mode":"voice"}"#), Some(ReplyMode::Voice));
        for bad in [r#"{"mode":"loud"}"#, r#"{"mode":1}"#, "{}", "not json", ""] {
            assert_eq!(requested_mode(bad), None, "{bad}");
        }
    }
}
