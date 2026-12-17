//! The WebSocket connection to the OpenAI Realtime API.

use crate::protocol::SessionSettings;
use crate::session::Session;
use crate::{EngineError, EngineEvent, EngineInput};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::time::Duration;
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

    /// The key itself, for an authorization header. Never log it.
    pub(crate) fn expose(&self) -> &str {
        &self.0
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
    /// End the session after this long, so the caller can start a fresh one before the
    /// service's own limit cuts it off mid-sentence. `None` means no limit.
    pub max_session: Option<std::time::Duration>,
}

/// Why a session ended without an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEnd {
    /// The app closed its side: nothing more will be sent.
    InputsClosed,
    /// The service closed the connection.
    ServerClosed,
    /// The configured session length was reached.
    TimeLimit,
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
    let mut on_event = |event| events.send(event).is_ok();
    run_session(config, &mut inputs, &mut on_event).await.map(|_| ())
}

/// How long the service may take to answer the connection, and then to accept the session.
const SETUP_TIMEOUT: Duration = Duration::from_secs(15);
/// How long past its planned length a busy session may run before it is renewed anyway.
const RENEWAL_GRACE: Duration = Duration::from_secs(4 * 60);

/// Runs one session and says why it ended. `inputs` is borrowed, so the caller can start
/// another session on the same channel afterwards. Each event is passed to `on_event`, in
/// order, before this returns; `on_event` returns false when nobody listens any more.
///
/// A session that reaches `max_session` ends at the next moment the model is neither
/// replying nor acting, and at the latest four minutes later.
///
/// # Errors
/// Returns an error when the connection cannot be opened, the service does not accept the
/// session in time, or the connection breaks.
pub async fn run_session(
    config: RealtimeConfig,
    inputs: &mut UnboundedReceiver<EngineInput>,
    on_event: &mut (dyn FnMut(EngineEvent) -> bool + Send),
) -> Result<SessionEnd, EngineError> {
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
    let (socket, _) = tokio::time::timeout(SETUP_TIMEOUT, tokio_tungstenite::connect_async(request))
        .await
        .map_err(|_| EngineError::Connection("the service did not answer in time".to_owned()))?
        .map_err(|error| EngineError::Connection(error.to_string()))?;
    let (mut writer, mut reader) = socket.split();
    let mut session = Session::new(config.settings);
    let time_limit = async {
        match config.max_session {
            Some(limit) => tokio::time::sleep(limit).await,
            None => std::future::pending().await,
        }
    };
    let hard_limit = async {
        match config.max_session {
            Some(limit) => tokio::time::sleep(limit + RENEWAL_GRACE).await,
            None => std::future::pending().await,
        }
    };
    let ready_deadline = tokio::time::sleep(SETUP_TIMEOUT);
    tokio::pin!(time_limit, hard_limit, ready_deadline);
    let mut is_ready = false;
    let mut is_renewal_due = false;

    let end = loop {
        let outgoing: Vec<Value> = tokio::select! {
            () = &mut time_limit, if !is_renewal_due => {
                is_renewal_due = true;
                Vec::new()
            }
            () = &mut hard_limit => break SessionEnd::TimeLimit,
            () = &mut ready_deadline, if !is_ready => {
                return Err(EngineError::Connection("the service did not accept the session in time".to_owned()));
            }
            input = inputs.recv() => match input {
                Some(input) => session.outgoing(input),
                None => break SessionEnd::InputsClosed,
            },
            message = reader.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    let (outgoing, new_events) = session.incoming(text.as_str());
                    for event in new_events {
                        is_ready |= matches!(event, EngineEvent::Ready);
                        if !on_event(event) {
                            // The app stopped listening; nothing is left to do.
                            return Ok(SessionEnd::InputsClosed);
                        }
                    }
                    outgoing
                }
                Some(Ok(Message::Close(_))) | None => break SessionEnd::ServerClosed,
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
        // Renewing in the middle of a reply or a batch would cut it off.
        if is_renewal_due && !session.is_busy() {
            break SessionEnd::TimeLimit;
        }
    };
    // Closing is a courtesy; the session is over either way.
    let _ = writer.close().await;
    Ok(end)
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
