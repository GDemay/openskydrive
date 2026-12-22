//! The WebSocket connection to the OpenAI Realtime API.

use crate::protocol::SessionSettings;
use crate::reply_mode::SharedReplyMode;
use crate::session::Session;
use crate::{EngineError, EngineEvent, EngineInput};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde_json::Value;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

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
    /// The app asked for a fresh session with updated settings (such as a new language).
    Renewed,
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
    run_session(config, SharedReplyMode::default(), &mut inputs, &mut on_event).await.map(|_| ())
}

/// How long the service may take to answer the connection, and then to accept the session.
const SETUP_TIMEOUT: Duration = Duration::from_secs(15);
/// How long sending one message may wait before the connection is treated as stalled.
const SEND_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a courtesy close frame may wait before dropping the connection.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long past its planned length a busy session may run before it is renewed anyway.
const RENEWAL_GRACE: Duration = Duration::from_secs(4 * 60);

#[derive(Debug, Clone, Copy)]
struct Timeouts {
    ready: Duration,
    send: Duration,
    close: Duration,
}

/// Runs one session and says why it ended. `inputs` is borrowed, so the caller can start
/// another session on the same channel afterwards. Each event is passed to `on_event`, in
/// order, before this returns; `on_event` returns false when nobody listens any more.
///
/// A session that reaches `max_session` ends at the next moment the model is neither
/// replying nor acting, and at the latest four minutes later.
///
/// Each reply is spoken or written as `reply_mode` says when it is asked for.
///
/// # Errors
/// Returns an error when the connection cannot be opened, the service does not accept the
/// session in time, or the connection breaks.
pub async fn run_session(
    config: RealtimeConfig,
    reply_mode: SharedReplyMode,
    inputs: &mut UnboundedReceiver<EngineInput>,
    on_event: &mut (dyn FnMut(EngineEvent) -> bool + Send),
) -> Result<SessionEnd, EngineError> {
    if config.model.is_empty()
        || !config.model.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
    {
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
    drive_session(
        socket,
        Session::with_reply_mode(config.settings, reply_mode),
        config.max_session,
        Timeouts { ready: SETUP_TIMEOUT, send: SEND_TIMEOUT, close: CLOSE_TIMEOUT },
        inputs,
        on_event,
    )
    .await
}

async fn drive_session<S>(
    socket: S,
    mut session: Session,
    max_session: Option<Duration>,
    timeouts: Timeouts,
    inputs: &mut UnboundedReceiver<EngineInput>,
    on_event: &mut (dyn FnMut(EngineEvent) -> bool + Send),
) -> Result<SessionEnd, EngineError>
where
    S: Sink<Message, Error = WsError> + Stream<Item = Result<Message, WsError>> + Unpin,
{
    let (mut writer, mut reader) = socket.split();
    let time_limit = async {
        match max_session {
            Some(limit) => tokio::time::sleep(limit).await,
            None => std::future::pending().await,
        }
    };
    let hard_limit = async {
        match max_session {
            Some(limit) => tokio::time::sleep(limit.saturating_add(RENEWAL_GRACE)).await,
            None => std::future::pending().await,
        }
    };
    let ready_deadline = tokio::time::sleep(timeouts.ready);
    tokio::pin!(time_limit, hard_limit, ready_deadline);
    let mut is_ready = false;
    let mut is_renewal_due = false;
    let mut is_manual_renewal = false;

    let end = loop {
        let outgoing: Vec<Value> = tokio::select! {
            () = &mut time_limit, if !is_renewal_due => {
                is_renewal_due = true;
                Vec::new()
            }
            () = &mut hard_limit, if is_ready => break SessionEnd::TimeLimit,
            () = &mut ready_deadline, if !is_ready => {
                return Err(EngineError::Connection("the service did not accept the session in time".to_owned()));
            }
            input = inputs.recv() => match input {
                Some(EngineInput::Renew) => {
                    is_manual_renewal = true;
                    Vec::new()
                }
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
            tokio::time::timeout(timeouts.send, writer.send(Message::Text(message.to_string().into())))
                .await
                .map_err(|_| {
                    EngineError::Connection("the service did not accept a message in time".to_owned())
                })?
                .map_err(|error| EngineError::Connection(error.to_string()))?;
        }
        // Renewing in the middle of a reply or a batch would cut it off, and a session that never
        // became ready must hit the setup deadline instead of triggering a zero-delay reconnect.
        if is_manual_renewal && is_ready && !session.is_busy() {
            break SessionEnd::Renewed;
        }
        if is_renewal_due && is_ready && !session.is_busy() {
            break SessionEnd::TimeLimit;
        }
    };
    // Closing is a courtesy; the session is over either way.
    let _ = tokio::time::timeout(timeouts.close, writer.close()).await;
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

    use std::collections::VecDeque;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};

    struct FakeSocket {
        incoming: VecDeque<Result<Message, WsError>>,
        sent: Arc<Mutex<Vec<Message>>>,
        stall_ready: bool,
        stall_flush: bool,
        stall_close: bool,
    }

    impl FakeSocket {
        fn new(incoming: Vec<Message>) -> (Self, Arc<Mutex<Vec<Message>>>) {
            let sent = Arc::new(Mutex::new(Vec::new()));
            let socket = Self {
                incoming: incoming.into_iter().map(Ok).collect(),
                sent: Arc::clone(&sent),
                stall_ready: false,
                stall_flush: false,
                stall_close: false,
            };
            (socket, sent)
        }
    }

    impl Stream for FakeSocket {
        type Item = Result<Message, WsError>;

        fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            match self.incoming.pop_front() {
                Some(item) => Poll::Ready(Some(item)),
                None => Poll::Pending,
            }
        }
    }

    impl Sink<Message> for FakeSocket {
        type Error = WsError;

        fn poll_ready(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            if self.stall_ready { Poll::Pending } else { Poll::Ready(Ok(())) }
        }

        fn start_send(self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
            self.sent.lock().expect("sent lock").push(item);
            Ok(())
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            if self.stall_flush { Poll::Pending } else { Poll::Ready(Ok(())) }
        }

        fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            if self.stall_close { Poll::Pending } else { Poll::Ready(Ok(())) }
        }
    }

    fn settings() -> SessionSettings {
        SessionSettings {
            instructions: "test".to_owned(),
            voice: "marin".to_owned(),
            language: crate::language::Language::English,
            tools: Vec::new(),
            is_text_only: false,
        }
    }

    #[tokio::test]
    async fn manual_renew_ends_cleanly_once_ready_and_idle() {
        let (socket, _) = FakeSocket::new(vec![
            Message::Text(r#"{"type":"session.created"}"#.into()),
            Message::Text(r#"{"type":"session.updated"}"#.into()),
        ]);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = tx.send(EngineInput::Renew);
        let mut on_event = |_| true;
        let timeouts = Timeouts {
            ready: Duration::from_secs(5),
            send: Duration::from_secs(5),
            close: Duration::from_secs(5),
        };
        let end =
            drive_session(socket, Session::new(settings()), None, timeouts, &mut rx, &mut on_event).await;
        assert_eq!(end.ok(), Some(SessionEnd::Renewed));
    }

    #[tokio::test]
    async fn stalled_send_times_out_instead_of_hanging() {
        for (stall_ready, stall_flush) in [(true, false), (false, true)] {
            let (mut socket, _) =
                FakeSocket::new(vec![Message::Text(r#"{"type":"session.created"}"#.into())]);
            socket.stall_ready = stall_ready;
            socket.stall_flush = stall_flush;
            let (_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let mut on_event = |_| true;
            let timeouts = Timeouts {
                ready: Duration::from_secs(5),
                send: Duration::ZERO,
                close: Duration::from_secs(5),
            };
            let outcome =
                drive_session(socket, Session::new(settings()), None, timeouts, &mut rx, &mut on_event).await;
            match outcome {
                Err(EngineError::Connection(message)) => {
                    assert_eq!(message, "the service did not accept a message in time");
                }
                other => {
                    panic!("expected send timeout (ready={stall_ready}, flush={stall_flush}), got {other:?}")
                }
            }
        }
    }

    #[tokio::test]
    async fn stalled_close_returns_the_session_end_reason() {
        let timeouts =
            Timeouts { ready: Duration::from_secs(5), send: Duration::from_secs(5), close: Duration::ZERO };

        let (mut socket, _) = FakeSocket::new(vec![]);
        socket.stall_close = true;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        drop(tx);
        let mut on_event = |_| true;
        let end =
            drive_session(socket, Session::new(settings()), None, timeouts, &mut rx, &mut on_event).await;
        assert_eq!(end.ok(), Some(SessionEnd::InputsClosed));

        let (mut socket, _) = FakeSocket::new(vec![Message::Close(None)]);
        socket.stall_close = true;
        let (_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut on_event = |_| true;
        let end =
            drive_session(socket, Session::new(settings()), None, timeouts, &mut rx, &mut on_event).await;
        assert_eq!(end.ok(), Some(SessionEnd::ServerClosed));

        let (mut socket, _) = FakeSocket::new(vec![
            Message::Text(r#"{"type":"session.created"}"#.into()),
            Message::Text(r#"{"type":"session.updated"}"#.into()),
        ]);
        socket.stall_close = true;
        let (_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut on_event = |_| true;
        let end = drive_session(
            socket,
            Session::new(settings()),
            Some(Duration::ZERO),
            timeouts,
            &mut rx,
            &mut on_event,
        )
        .await;
        assert_eq!(end.ok(), Some(SessionEnd::TimeLimit));
    }

    #[tokio::test]
    async fn healthy_send_and_close_complete_handshake() {
        let (socket, sent) = FakeSocket::new(vec![
            Message::Text(r#"{"type":"session.created"}"#.into()),
            Message::Text(r#"{"type":"session.updated"}"#.into()),
            Message::Close(None),
        ]);
        let (_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut events = Vec::new();
        let mut on_event = |event| {
            events.push(event);
            true
        };
        let timeouts = Timeouts {
            ready: Duration::from_secs(5),
            send: Duration::from_secs(5),
            close: Duration::from_secs(5),
        };
        let end =
            drive_session(socket, Session::new(settings()), None, timeouts, &mut rx, &mut on_event).await;
        assert_eq!(end.ok(), Some(SessionEnd::ServerClosed));
        assert_eq!(events, vec![EngineEvent::Ready]);
        let sent = sent.lock().expect("sent lock");
        assert_eq!(sent.len(), 1);
        assert!(matches!(&sent[0], Message::Text(text) if text.contains("session.update")));
    }

    #[tokio::test]
    async fn max_session_near_duration_max_does_not_overflow_renewal_grace() {
        let (socket, _) = FakeSocket::new(vec![]);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut on_event = |_| true;
        let timeouts = Timeouts {
            ready: Duration::from_secs(5),
            send: Duration::from_secs(5),
            close: Duration::from_secs(5),
        };
        let drive = drive_session(
            socket,
            Session::new(settings()),
            Some(Duration::MAX),
            timeouts,
            &mut rx,
            &mut on_event,
        );
        let close_after_first_poll = async {
            // Yield once so `drive_session` polls every `select!` branch, including `hard_limit`.
            tokio::task::yield_now().await;
            drop(tx);
        };
        let (end, ()) = tokio::join!(drive, close_after_first_poll);
        assert_eq!(end.ok(), Some(SessionEnd::InputsClosed));
    }

    #[tokio::test]
    async fn empty_model_is_rejected_before_connecting() {
        let config = RealtimeConfig {
            api_key: ApiKey::new("sk-test"),
            model: String::new(),
            settings: settings(),
            max_session: None,
        };
        let (_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let outcome = run_session(config, SharedReplyMode::default(), &mut rx, &mut |_| true).await;
        assert!(matches!(outcome, Err(EngineError::Connection(ref msg)) if msg.contains("model")));
    }

    #[tokio::test]
    async fn time_limit_does_not_fire_before_session_is_ready() {
        let (socket, _) = FakeSocket::new(vec![Message::Text(r#"{"type":"session.created"}"#.into())]);
        let (_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut on_event = |_| true;
        let timeouts = Timeouts {
            ready: Duration::from_millis(40),
            send: Duration::from_secs(5),
            close: Duration::from_secs(5),
        };
        let outcome = drive_session(
            socket,
            Session::new(settings()),
            Some(Duration::ZERO),
            timeouts,
            &mut rx,
            &mut on_event,
        )
        .await;
        match outcome {
            Err(EngineError::Connection(message)) => {
                assert_eq!(message, "the service did not accept the session in time");
            }
            other => panic!("expected setup timeout before ready, got {other:?}"),
        }
    }
}
