//! Unified engine dispatch over the configured [`Provider`].
//!
//! The app speaks only [`EngineConfig`], [`EngineInput`] and [`EngineEvent`]; provider-specific
//! wire protocols (OpenAI Realtime, Gemini Live) stay behind this boundary.

use crate::gemini::{self, GeminiConfig};
use crate::protocol::SessionSettings;
use crate::provider::Provider;
use crate::realtime::{self, ApiKey, RealtimeConfig, SessionEnd};
use crate::reply_mode::SharedReplyMode;
use crate::{EngineError, EngineEvent, EngineInput};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

/// Provider-agnostic configuration for one live session.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Which model provider to connect to.
    pub provider: Provider,
    /// The API key for `provider`.
    pub api_key: ApiKey,
    /// The realtime model name, such as `gpt-realtime-2.1` or `gemini-4-live`.
    pub model: String,
    /// Session instructions, voice, tools and modality.
    pub settings: SessionSettings,
    /// Optional planned session length before graceful renewal.
    pub max_session: Option<Duration>,
}

/// Runs one live session against the provider named in `config`.
///
/// # Errors
/// Returns an error when the connection cannot be opened, setup fails, or the socket breaks.
pub async fn run_session(
    config: EngineConfig,
    reply_mode: SharedReplyMode,
    inputs: &mut UnboundedReceiver<EngineInput>,
    on_event: &mut (dyn FnMut(EngineEvent) -> bool + Send),
) -> Result<SessionEnd, EngineError> {
    match config.provider {
        Provider::OpenAi => {
            realtime::run_session(
                RealtimeConfig {
                    api_key: config.api_key,
                    model: config.model,
                    settings: config.settings,
                    max_session: config.max_session,
                },
                reply_mode,
                inputs,
                on_event,
            )
            .await
        }
        Provider::Gemini => {
            gemini::run_session(
                GeminiConfig {
                    api_key: config.api_key,
                    model: config.model,
                    settings: config.settings,
                    max_session: config.max_session,
                    endpoint: None,
                },
                reply_mode,
                inputs,
                on_event,
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> SessionSettings {
        SessionSettings {
            instructions: "test".to_owned(),
            voice: "Puck".to_owned(),
            language: crate::language::Language::English,
            tools: Vec::new(),
            is_text_only: false,
        }
    }

    #[tokio::test]
    async fn invalid_model_is_rejected_before_connecting_for_both_providers() {
        for provider in Provider::ALL {
            let config = EngineConfig {
                provider,
                api_key: ApiKey::new("test-key"),
                model: "bad model!".to_owned(),
                settings: settings(),
                max_session: None,
            };
            let (_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let outcome = run_session(config, SharedReplyMode::default(), &mut rx, &mut |_| true).await;
            assert!(
                matches!(outcome, Err(EngineError::Connection(ref msg)) if msg.contains("model")),
                "{provider:?}: {outcome:?}"
            );
        }
    }
}
