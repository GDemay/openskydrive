//! Model providers supported by OpenSkyDrive.
//!
//! Each provider supplies its own realtime voice session, default models, API key conventions
//! and pricing while speaking the same [`crate::EngineInput`] and [`crate::EngineEvent`]
//! boundary.

/// The AI service that powers a live session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Provider {
    /// OpenAI Realtime API (`gpt-realtime-2.1`) and Responses API.
    #[default]
    OpenAi,
    /// Google Gemini Live API (`gemini-4-live`) and Gemini `generateContent`.
    Gemini,
}

impl Provider {
    /// Every supported provider, in display order.
    pub const ALL: [Self; 2] = [Self::OpenAi, Self::Gemini];

    /// Parses a provider name from CLI flags, config files or settings (case-insensitive).
    pub fn from_word(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "openai" | "open-ai" | "open_ai" => Some(Self::OpenAi),
            "gemini" | "google" | "gemini-live" | "gemini_live" => Some(Self::Gemini),
            _ => None,
        }
    }

    /// Canonical identifier used in CLI flags, config files and logs.
    pub fn word(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Gemini => "gemini",
        }
    }

    /// Human-readable provider name for dialogs and menus.
    pub fn title(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Gemini => "Gemini",
        }
    }

    /// Default realtime voice model for this provider.
    pub fn default_realtime_model(self) -> &'static str {
        match self {
            Self::OpenAi => "gpt-realtime-2.1",
            Self::Gemini => "gemini-4-live",
        }
    }

    /// Default vision locator model (`find`, `click on`, `move on`, `drag on`).
    pub fn default_locator_model(self) -> &'static str {
        match self {
            Self::OpenAi => "gpt-6-luna",
            Self::Gemini => "gemini-3-flash-preview",
        }
    }

    /// Default text planner model (`explain` lessons on the board).
    pub fn default_lesson_model(self) -> &'static str {
        match self {
            Self::OpenAi => "gpt-6-luna",
            Self::Gemini => "gemini-3-flash-preview",
        }
    }

    /// Default voice name for this provider.
    pub fn default_voice(self) -> &'static str {
        match self {
            Self::OpenAi => "marin",
            Self::Gemini => "Puck",
        }
    }

    /// Primary environment variable holding the API key.
    pub fn api_key_env(self) -> &'static str {
        match self {
            Self::OpenAi => "OPENAI_API_KEY",
            Self::Gemini => "GEMINI_API_KEY",
        }
    }

    /// Secondary environment variable accepted when the primary one is unset.
    pub fn fallback_api_key_env(self) -> Option<&'static str> {
        match self {
            Self::OpenAi => None,
            Self::Gemini => Some("GOOGLE_API_KEY"),
        }
    }

    /// Default keychain service read by `security find-generic-password`.
    pub fn default_keychain_service(self) -> &'static str {
        match self {
            Self::OpenAi => "openskydrive.openai",
            Self::Gemini => "openskydrive.gemini",
        }
    }

    /// Keychain account inside the app's own keychain service (`dev.openskydrive.app`).
    pub fn key_store_account(self) -> &'static str {
        match self {
            Self::OpenAi => "openai-api-key",
            Self::Gemini => "gemini-api-key",
        }
    }

    /// Expected API key prefix used for basic sanity checks in setup dialogs.
    pub fn key_prefix(self) -> &'static str {
        match self {
            Self::OpenAi => "sk-",
            Self::Gemini => "AIza",
        }
    }

    /// Web page where a person can create an API key for this provider.
    pub fn keys_page(self) -> &'static str {
        match self {
            Self::OpenAi => "https://platform.openai.com/api-keys",
            Self::Gemini => "https://aistudio.google.com/apikey",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_words_round_trip_and_accept_aliases() {
        for provider in Provider::ALL {
            assert_eq!(Provider::from_word(provider.word()), Some(provider));
            assert_eq!(Provider::from_word(&provider.word().to_uppercase()), Some(provider));
        }
        assert_eq!(Provider::from_word("google"), Some(Provider::Gemini));
        assert_eq!(Provider::from_word("gemini-live"), Some(Provider::Gemini));
        assert_eq!(Provider::from_word("open-ai"), Some(Provider::OpenAi));
        assert_eq!(Provider::from_word("anthropic"), None);
        assert_eq!(Provider::from_word(""), None);
    }

    #[test]
    fn each_provider_has_distinct_defaults_and_key_metadata() {
        assert_eq!(Provider::default(), Provider::OpenAi);
        assert_ne!(Provider::OpenAi.default_realtime_model(), Provider::Gemini.default_realtime_model());
        assert_ne!(Provider::OpenAi.default_locator_model(), Provider::Gemini.default_locator_model());
        assert_ne!(Provider::OpenAi.default_voice(), Provider::Gemini.default_voice());
        assert_ne!(Provider::OpenAi.api_key_env(), Provider::Gemini.api_key_env());
        assert_ne!(Provider::OpenAi.default_keychain_service(), Provider::Gemini.default_keychain_service());
        assert_ne!(Provider::OpenAi.key_store_account(), Provider::Gemini.key_store_account());
        assert_eq!(Provider::Gemini.fallback_api_key_env(), Some("GOOGLE_API_KEY"));
        assert_eq!(Provider::OpenAi.fallback_api_key_env(), None);
    }
}
