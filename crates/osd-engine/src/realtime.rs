//! The WebSocket connection to the OpenAI Realtime API.

use crate::protocol::SessionSettings;
use crate::session::Session;
use crate::{EngineError, EngineEvent, EngineInput};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;

/// The service endpoint. The model name is appended as a query parameter.
const ENDPOINT: &str = "wss://api.openai.com/v1/realtime";

/// An API key that never appears in logs or debug output.
#[derive(Clone)]
pub struct ApiKey(String);

impl ApiKey {
    /// Wraps a key. Surrounding whitespace, such as a trailing newline, is removed.
    pub fn new(key: &str) -> Self {
        Self(key.trim().to_owned())
    }

    /// True when the key is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ApiKey(redacted)")
    }
}

/// What a connection needs.
#[derive(Debug, Clone)]
pub struct RealtimeConfig {
    /// The API key.
    pub api_key: ApiKey,
    /// The model, such as `gpt-realtime-2.1`.
    pub model: String,
    /// Instructions and voice.
    pub settings: SessionSettings,
}

/// Runs one session until `inputs` closes or the connection ends.
///
/// # Errors
/// Returns an error when the connection cannot be opened or breaks.
pub async fn run(
    config: RealtimeConfig,
    mut inputs: UnboundedReceiver<EngineInput>,
    events: UnboundedSender<EngineEvent>,
) -> Result<(), EngineError> {
    if !config.model.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')) {
        return Err(EngineError::Connection("the model name has unexpected characters".to_owned()));
    }
    let mut request = format!("{ENDPOINT}?model={}", config.model)
        .into_client_request()
        .map_err(|error| EngineError::Connection(error.to_string()))?;
    let mut bearer = HeaderValue::from_str(&format!("Bearer {}", config.api_key.0))
        .map_err(|_| EngineError::InvalidKey)?;
    bearer.set_sensitive(true);
    request.headers_mut().insert(AUTHORIZATION, bearer);

    // TLS needs one process-wide crypto provider. Installing it twice is harmless: the second
    // attempt reports that one is already set.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let (socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(|error| EngineError::Connection(error.to_string()))?;
    let (mut writer, mut reader) = socket.split();
    let mut session = Session::new(config.settings);

    loop {
        let outgoing: Vec<Value> = tokio::select! {
            input = inputs.recv() => match input {
                Some(input) => session.outgoing(input),
                None => break,
            },
            message = reader.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    let (outgoing, new_events) = session.incoming(text.as_str());
                    for event in new_events {
                        if events.send(event).is_err() {
                            // The app stopped listening; nothing is left to do.
                            return Ok(());
                        }
                    }
                    outgoing
                }
                Some(Ok(Message::Close(_))) | None => break,
                Some(Ok(_)) => Vec::new(),
                Some(Err(error)) => return Err(EngineError::Connection(error.to_string())),
            },
        };
        for message in outgoing {
            writer
                .send(Message::Text(message.to_string().into()))
                .await
                .map_err(|error| EngineError::Connection(error.to_string()))?;
        }
    }
    // Closing is a courtesy; the session is over either way.
    let _ = writer.close().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_trimmed_and_never_printed() {
        let key = ApiKey::new(" sk-test-123456789\n");
        assert_eq!(key.0, "sk-test-123456789");
        assert_eq!(format!("{key:?}"), "ApiKey(redacted)");
        assert!(ApiKey::new("  ").is_empty());
    }
}
