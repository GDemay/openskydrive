//! The spoken and transcribed language of a session, and the `language` tool that lets the
//! model switch it at the person's request.

use crate::protocol::ToolSpec;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

/// The name of the tool that changes the session language.
pub const TOOL_NAME: &str = "language";

/// The language OpenSkyDrive listens for and speaks in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    /// Detect the language the person speaks and match it.
    Auto,
    /// English (default).
    #[default]
    English,
    /// French.
    French,
    /// Spanish.
    Spanish,
    /// German.
    German,
    /// Italian.
    Italian,
    /// Portuguese.
    Portuguese,
    /// Dutch.
    Dutch,
    /// Japanese.
    Japanese,
    /// Korean.
    Korean,
    /// Chinese (Mandarin).
    Chinese,
}

impl Language {
    /// Every supported language, in menu order.
    pub const ALL: [Self; 11] = [
        Self::Auto,
        Self::English,
        Self::French,
        Self::Spanish,
        Self::German,
        Self::Italian,
        Self::Portuguese,
        Self::Dutch,
        Self::Japanese,
        Self::Korean,
        Self::Chinese,
    ];

    /// Short canonical identifier used on the CLI, in config/setting files, and in tool calls.
    pub fn word(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::English => "en",
            Self::French => "fr",
            Self::Spanish => "es",
            Self::German => "de",
            Self::Italian => "it",
            Self::Portuguese => "pt",
            Self::Dutch => "nl",
            Self::Japanese => "ja",
            Self::Korean => "ko",
            Self::Chinese => "zh",
        }
    }

    /// ISO-639-1 code for OpenAI Realtime transcription, or `None` for automatic detection.
    pub fn transcription_code(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            other => Some(other.word()),
        }
    }

    /// BCP-47 locale tag for Gemini speech synthesis and macOS Speech Recognition, or `None`
    /// when set to automatic detection.
    pub fn bcp47(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::English => Some("en-US"),
            Self::French => Some("fr-FR"),
            Self::Spanish => Some("es-ES"),
            Self::German => Some("de-DE"),
            Self::Italian => Some("it-IT"),
            Self::Portuguese => Some("pt-BR"),
            Self::Dutch => Some("nl-NL"),
            Self::Japanese => Some("ja-JP"),
            Self::Korean => Some("ko-KR"),
            Self::Chinese => Some("zh-CN"),
        }
    }

    /// Native display title for the menu bar.
    pub fn title(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::English => "English",
            Self::French => "Français",
            Self::Spanish => "Español",
            Self::German => "Deutsch",
            Self::Italian => "Italiano",
            Self::Portuguese => "Português",
            Self::Dutch => "Nederlands",
            Self::Japanese => "日本語",
            Self::Korean => "한국어",
            Self::Chinese => "中文",
        }
    }

    /// English name for logs and model instructions.
    pub fn english_name(self) -> &'static str {
        match self {
            Self::Auto => "auto-detect",
            Self::English => "English",
            Self::French => "French",
            Self::Spanish => "Spanish",
            Self::German => "German",
            Self::Italian => "Italian",
            Self::Portuguese => "Portuguese",
            Self::Dutch => "Dutch",
            Self::Japanese => "Japanese",
            Self::Korean => "Korean",
            Self::Chinese => "Chinese",
        }
    }

    /// The language rule included in the model's system instructions.
    pub fn instruction_sentence(self) -> &'static str {
        match self {
            Self::Auto => {
                "Match the language the person speaks. When the person asks to switch to a specific language, call `language`."
            }
            Self::English => "Speak English. When the person asks to switch languages, call `language`.",
            Self::French => "Speak French. When the person asks to switch languages, call `language`.",
            Self::Spanish => "Speak Spanish. When the person asks to switch languages, call `language`.",
            Self::German => "Speak German. When the person asks to switch languages, call `language`.",
            Self::Italian => "Speak Italian. When the person asks to switch languages, call `language`.",
            Self::Portuguese => {
                "Speak Portuguese. When the person asks to switch languages, call `language`."
            }
            Self::Dutch => "Speak Dutch. When the person asks to switch languages, call `language`.",
            Self::Japanese => "Speak Japanese. When the person asks to switch languages, call `language`.",
            Self::Korean => "Speak Korean. When the person asks to switch languages, call `language`.",
            Self::Chinese => "Speak Chinese. When the person asks to switch languages, call `language`.",
        }
    }

    /// Parses a language code, locale tag, or common name (ASCII case-insensitive).
    pub fn from_word(word: &str) -> Option<Self> {
        let trimmed = word.trim();
        if trimmed.is_empty() {
            return None;
        }
        match trimmed.to_lowercase().as_str() {
            "auto" | "automatic" | "detect" => Some(Self::Auto),
            "en" | "english" | "en-us" | "en-gb" | "en_us" | "en_gb" => Some(Self::English),
            "fr" | "french" | "français" | "francais" | "fr-fr" | "fr-ca" | "fr_fr" => Some(Self::French),
            "es" | "spanish" | "español" | "espanol" | "es-es" | "es-mx" | "es_es" => Some(Self::Spanish),
            "de" | "german" | "deutsch" | "de-de" | "de_de" => Some(Self::German),
            "it" | "italian" | "italiano" | "it-it" | "it_it" => Some(Self::Italian),
            "pt" | "portuguese" | "português" | "portugues" | "pt-br" | "pt-pt" | "pt_br" => {
                Some(Self::Portuguese)
            }
            "nl" | "dutch" | "nederlands" | "nl-nl" | "nl_nl" => Some(Self::Dutch),
            "ja" | "jp" | "japanese" | "日本語" | "ja-jp" | "ja_jp" => Some(Self::Japanese),
            "ko" | "kr" | "korean" | "한국어" | "ko-kr" | "ko_kr" => Some(Self::Korean),
            "zh" | "cn" | "chinese" | "mandarin" | "中文" | "zh-cn" | "zh-tw" | "zh_cn" => {
                Some(Self::Chinese)
            }
            _ => None,
        }
    }

    fn to_bits(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::English => 1,
            Self::French => 2,
            Self::Spanish => 3,
            Self::German => 4,
            Self::Italian => 5,
            Self::Portuguese => 6,
            Self::Dutch => 7,
            Self::Japanese => 8,
            Self::Korean => 9,
            Self::Chinese => 10,
        }
    }

    fn from_bits(bits: u8) -> Self {
        match bits {
            0 => Self::Auto,
            2 => Self::French,
            3 => Self::Spanish,
            4 => Self::German,
            5 => Self::Italian,
            6 => Self::Portuguese,
            7 => Self::Dutch,
            8 => Self::Japanese,
            9 => Self::Korean,
            10 => Self::Chinese,
            _ => Self::English,
        }
    }
}

/// The active language, shared between the menu, the conductor, and the network thread.
#[derive(Debug, Clone)]
pub struct SharedLanguage(Arc<AtomicU8>);

impl Default for SharedLanguage {
    fn default() -> Self {
        Self::new(Language::default())
    }
}

impl SharedLanguage {
    /// A shared value starting at `language`.
    pub fn new(language: Language) -> Self {
        Self(Arc::new(AtomicU8::new(language.to_bits())))
    }

    /// The current language.
    pub fn get(&self) -> Language {
        Language::from_bits(self.0.load(Ordering::SeqCst))
    }

    /// Sets the language. Returns `true` when it changed.
    pub fn set(&self, language: Language) -> bool {
        self.0.swap(language.to_bits(), Ordering::SeqCst) != language.to_bits()
    }
}

/// The `language` tool offered to the realtime model.
pub fn tool_spec() -> ToolSpec {
    ToolSpec {
        name: TOOL_NAME.to_owned(),
        description: "Use when the person asks to speak or switch to another language, or back to automatic \
                      language detection."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {
                "language": {
                    "type": "string",
                    "enum": Language::ALL.map(Language::word),
                    "description": "Language code (`auto`, `en`, `fr`, `es`, `de`, `it`, `pt`, `nl`, `ja`, `ko`, `zh`).",
                },
            },
            "required": ["language"],
            "additionalProperties": false,
        }),
    }
}

/// The language requested by a `language` tool call, or `None` when invalid.
pub fn requested_language(arguments: &str) -> Option<Language> {
    let value: Value = serde_json::from_str(arguments).ok()?;
    Language::from_word(value.get("language")?.as_str()?)
}

/// System note telling the model that the session language changed.
pub fn changed_note(language: Language) -> String {
    match language {
        Language::Auto => {
            "Language set to automatic detection. Match the language the person speaks.".to_owned()
        }
        other => {
            format!("Language set to {}. Speak {} from now on.", other.english_name(), other.english_name())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_round_trips_through_word_title_and_bits() {
        for language in Language::ALL {
            assert_eq!(Language::from_word(language.word()), Some(language), "{language:?}");
            assert_eq!(Language::from_word(language.title()), Some(language), "{language:?}");
            assert_eq!(Language::from_bits(language.to_bits()), language, "{language:?}");
        }
        assert_eq!(Language::default(), Language::English);
        assert_eq!(Language::from_word("French"), Some(Language::French));
        assert_eq!(Language::from_word("  fr-FR\n"), Some(Language::French));
        assert_eq!(Language::from_word("español"), Some(Language::Spanish));
        assert_eq!(Language::from_word("日本語"), Some(Language::Japanese));
        assert_eq!(Language::from_word("klingon"), None);
        assert_eq!(Language::from_word(""), None);
    }

    #[test]
    fn auto_omits_transcription_and_bcp47_while_specific_languages_provide_both() {
        assert_eq!(Language::Auto.transcription_code(), None);
        assert_eq!(Language::Auto.bcp47(), None);
        for language in Language::ALL.into_iter().filter(|lang| *lang != Language::Auto) {
            assert!(language.transcription_code().is_some(), "{language:?}");
            assert!(language.bcp47().is_some_and(|tag| tag.contains('-')), "{language:?}");
        }
    }

    #[test]
    fn shared_language_reports_changes() {
        let shared = SharedLanguage::default();
        assert_eq!(shared.get(), Language::English);
        assert!(shared.set(Language::French));
        assert_eq!(shared.get(), Language::French);
        assert!(!shared.set(Language::French));
        assert!(shared.set(Language::Auto));
        assert_eq!(shared.get(), Language::Auto);
    }

    #[test]
    fn tool_spec_and_argument_parsing_work() {
        let spec = tool_spec();
        assert_eq!(spec.name, TOOL_NAME);
        assert_eq!(spec.parameters["required"], json!(["language"]));
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert_eq!(requested_language(r#"{"language":"fr"}"#), Some(Language::French));
        assert_eq!(requested_language(r#"{"language":"Japanese"}"#), Some(Language::Japanese));
        assert_eq!(requested_language(r#"{"language":"auto"}"#), Some(Language::Auto));
        assert_eq!(requested_language(r#"{"language":"xx"}"#), None);
        assert_eq!(requested_language("not json"), None);
        assert!(changed_note(Language::French).contains("French"));
        assert!(changed_note(Language::Auto).contains("automatic"));
    }
}
