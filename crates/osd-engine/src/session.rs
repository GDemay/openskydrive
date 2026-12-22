//! The session's protocol logic, with no I/O: what to send for each input, and what each
//! message from the service means for the app.

use crate::instructions::TOOL_NAME;
use crate::line_stream::LineStream;
use crate::protocol::{self, ServerEvent, SessionSettings};
use crate::reply_mode::{ReplyMode, SharedReplyMode};
use crate::task_desk::{self, MAX_ARGUMENTS};
use crate::{EngineEvent, EngineInput};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};

/// The service's error code for cancelling a reply that has already ended.
const CANCEL_TOO_LATE: &str = "response_cancel_not_active";
/// How many pictures stay in the conversation. Older ones are deleted so a long session does
/// not fill the model's context with outdated screens.
const PICTURES_KEPT: usize = 3;

/// Which tool a call is for.
#[derive(Debug, PartialEq, Eq)]
enum CallKind {
    /// `act`: its command lines run as they arrive.
    Act,
    /// `plan`, `step` or `finish`, answered by the app once its arguments are complete.
    Task(String),
    /// A tool an added app offers (`SessionSettings::tools`), handed to the app whole.
    Added(String),
    /// A tool this app does not have.
    Unknown,
}

/// A tool call whose arguments are still arriving.
#[derive(Debug)]
struct OpenCall {
    call_id: String,
    kind: CallKind,
    lines: LineStream,
    /// The arguments of a task call so far, up to [`MAX_ARGUMENTS`] bytes.
    arguments: String,
    /// The arguments went past [`MAX_ARGUMENTS`]; the rest was dropped.
    is_too_long: bool,
}

/// Longest arguments kept for an added tool's call; past this the call is refused.
const MAX_ADDED_ARGUMENTS: usize = 64 * 1024;

/// Protocol state for one connection.
#[derive(Debug)]
pub struct Session {
    settings: SessionSettings,
    /// Whether replies are spoken or written; read each time a reply is asked for.
    reply_mode: SharedReplyMode,
    open_calls: HashMap<String, OpenCall>,
    /// Calls whose commands were handed to the app and whose result has not come back.
    awaiting_results: HashSet<String>,
    pictures: VecDeque<String>,
    /// Intermediate `watch` frame items kept only until the next `ResponseDone`.
    ephemeral_watch_items: Vec<String>,
    next_picture: u64,
    is_response_active: bool,
    /// A reply was requested and the service has not yet confirmed that it started.
    is_reply_requested: bool,
    /// The person interrupted before a requested reply started; cancel it when it does.
    is_cancel_pending: bool,
    /// A reply was requested while another was still running; ask again when it ends.
    is_reply_owed: bool,
    /// The owed reply answers the person's own words, so it is also due when the running
    /// reply ends because it was cancelled.
    is_reply_owed_to_person: bool,
    /// A sound was heard and the app has not yet said whether it gets a reply.
    is_sound_unanswered: bool,
}

impl Session {
    /// True while the model is replying, a reply is on its way, or a batch of commands is
    /// being sent or carried out. A session should not be ended while this holds.
    pub fn is_busy(&self) -> bool {
        self.is_response_active
            || self.is_sound_unanswered
            || self.is_reply_requested
            || self.is_reply_owed
            || !self.open_calls.is_empty()
            || !self.awaiting_results.is_empty()
    }

    /// Creates the state for a new connection whose replies are spoken, unless the settings
    /// ask for text only.
    pub fn new(settings: SessionSettings) -> Self {
        Self::with_reply_mode(settings, SharedReplyMode::default())
    }

    /// Creates the state for a new connection whose replies are spoken or written as
    /// `reply_mode` says when each is asked for. Text-only settings always give text.
    pub fn with_reply_mode(settings: SessionSettings, reply_mode: SharedReplyMode) -> Self {
        Self {
            settings,
            reply_mode,
            open_calls: HashMap::new(),
            awaiting_results: HashSet::new(),
            pictures: VecDeque::new(),
            ephemeral_watch_items: Vec::new(),
            next_picture: 0,
            is_response_active: false,
            is_reply_requested: false,
            is_cancel_pending: false,
            is_reply_owed: false,
            is_reply_owed_to_person: false,
            is_sound_unanswered: false,
        }
    }

    /// The messages to send for one input from the app.
    pub fn outgoing(&mut self, input: EngineInput) -> Vec<Value> {
        match input {
            EngineInput::Audio(samples) => vec![protocol::audio_append(&samples)],
            EngineInput::Picture(jpeg) => self.picture(&jpeg),
            EngineInput::CallResult { call_id, report, watch_frames, picture, zoom, should_reply } => {
                // A result for a call this connection never made belongs to an earlier
                // session; the service would reject it.
                if !self.awaiting_results.remove(&call_id) {
                    return Vec::new();
                }
                let mut messages = vec![protocol::call_output(&call_id, &report)];
                // Intermediate low-detail watch frames precede the final full picture in
                // chronological order and are purged once the model's reply finishes.
                for frame in watch_frames {
                    messages.push(self.watch_frame(frame.elapsed_ms, &frame.jpeg));
                }
                // The full picture first, so the enlarged one is the last thing the model sees.
                for jpeg in [picture, zoom].into_iter().flatten() {
                    messages.extend(self.picture(&jpeg));
                }
                if should_reply {
                    messages.extend(self.request_reply());
                }
                messages
            }
            EngineInput::Context(text) => vec![protocol::context_item(&text)],
            EngineInput::Text(text) => {
                let mut messages = vec![protocol::text_item(&text)];
                messages.extend(self.request_reply());
                messages
            }
            EngineInput::Reply => {
                self.is_sound_unanswered = false;
                let messages = self.request_reply();
                self.is_reply_owed_to_person = self.is_reply_owed;
                messages
            }
            EngineInput::Discard(item_id) => {
                self.is_sound_unanswered = false;
                vec![protocol::delete_item(&item_id)]
            }
            EngineInput::Words(text) => vec![protocol::text_item(&text)],
            EngineInput::Remind(text) => {
                let mut messages = vec![protocol::context_item(&text)];
                messages.extend(self.request_reply());
                messages
            }
            EngineInput::Announce(text) => {
                let mut messages = vec![protocol::context_item(&text)];
                messages.extend(self.request_reply());
                // Owed to the person, so a reply cancelled for their command does not take
                // the answer to that command with it. It is the answer to what they said.
                self.is_reply_owed_to_person |= self.is_reply_owed;
                self.is_sound_unanswered = false;
                messages
            }
            EngineInput::ClearAudio => {
                // The speech that was cleared can never be answered.
                self.is_sound_unanswered = false;
                vec![protocol::audio_clear()]
            }
            EngineInput::Cancel => {
                self.is_reply_owed = false;
                self.is_reply_owed_to_person = false;
                // A reply that was requested but has not started cannot be cancelled yet.
                self.is_cancel_pending = self.is_reply_requested;
                if self.is_response_active { vec![protocol::response_cancel()] } else { Vec::new() }
            }
            EngineInput::Renew => Vec::new(),
        }
    }

    /// Handles one message from the service: the messages to send back and the events for the app.
    pub fn incoming(&mut self, text: &str) -> (Vec<Value>, Vec<EngineEvent>) {
        let Some(event) = protocol::parse_server_event(text) else {
            return (Vec::new(), Vec::new());
        };
        match event {
            ServerEvent::SessionCreated => (vec![protocol::session_update(&self.settings)], Vec::new()),
            ServerEvent::SessionUpdated => (Vec::new(), vec![EngineEvent::Ready]),
            ServerEvent::SpeechStarted => {
                self.is_sound_unanswered = true;
                (Vec::new(), vec![EngineEvent::SpeechStarted])
            }
            ServerEvent::SpeechStopped { item_id } => {
                (Vec::new(), vec![EngineEvent::SpeechStopped { item_id }])
            }
            ServerEvent::InputTranscript { item_id, text, usage } => {
                let mut events = vec![EngineEvent::UserText { item_id, text }];
                events.extend(usage.map(EngineEvent::TranscriptionUsage));
                (Vec::new(), events)
            }
            ServerEvent::ResponseCreated => {
                self.is_response_active = true;
                let is_cancelled = self.is_reply_requested && std::mem::take(&mut self.is_cancel_pending);
                self.is_reply_requested = false;
                let messages = if is_cancelled { vec![protocol::response_cancel()] } else { Vec::new() };
                (messages, vec![EngineEvent::ResponseStarted { is_cancelled }])
            }
            ServerEvent::AudioDelta(samples) => (Vec::new(), vec![EngineEvent::Audio(samples)]),
            ServerEvent::TranscriptDelta(text) => (Vec::new(), vec![EngineEvent::AssistantText(text)]),
            ServerEvent::CallStarted { item_id, call_id, name } => {
                let kind = if name == TOOL_NAME {
                    CallKind::Act
                } else if task_desk::is_task_tool(&name) {
                    CallKind::Task(name)
                } else if self.settings.tools.iter().any(|tool| tool.name == name) {
                    CallKind::Added(name)
                } else {
                    CallKind::Unknown
                };
                let call = OpenCall {
                    call_id,
                    kind,
                    lines: LineStream::default(),
                    arguments: String::new(),
                    is_too_long: false,
                };
                self.open_calls.insert(item_id, call);
                (Vec::new(), Vec::new())
            }
            ServerEvent::CallArgumentsDelta { item_id, delta } => {
                let Some(call) =
                    self.open_calls.get_mut(&item_id).filter(|call| call.kind != CallKind::Unknown)
                else {
                    return (Vec::new(), Vec::new());
                };
                let most = match call.kind {
                    CallKind::Task(_) => Some(MAX_ARGUMENTS),
                    CallKind::Added(_) => Some(MAX_ADDED_ARGUMENTS),
                    CallKind::Act | CallKind::Unknown => None,
                };
                if let Some(most) = most {
                    if call.is_too_long || call.arguments.len() + delta.len() > most {
                        call.is_too_long = true;
                    } else {
                        call.arguments.push_str(&delta);
                    }
                    return (Vec::new(), Vec::new());
                }
                let call_id = call.call_id.clone();
                let events = call
                    .lines
                    .feed(&delta)
                    .into_iter()
                    .map(|line| EngineEvent::CommandLine { call_id: call_id.clone(), line })
                    .collect();
                (Vec::new(), events)
            }
            ServerEvent::CallArgumentsDone { item_id } => match self.open_calls.remove(&item_id) {
                Some(OpenCall { call_id, kind: CallKind::Act, lines, .. }) => {
                    let is_complete = lines.is_done();
                    self.awaiting_results.insert(call_id.clone());
                    (Vec::new(), vec![EngineEvent::CallFinished { call_id, is_complete }])
                }
                Some(OpenCall { call_id, kind: CallKind::Task(name), arguments, is_too_long, .. }) => {
                    self.awaiting_results.insert(call_id.clone());
                    // Arguments cut short could read as a different call, so none are given.
                    let arguments = (!is_too_long).then_some(arguments);
                    (Vec::new(), vec![EngineEvent::TaskCall { call_id, name, arguments }])
                }
                Some(OpenCall { call_id, kind: CallKind::Added(name), arguments, is_too_long, .. }) => {
                    if is_too_long {
                        let mut messages =
                            vec![protocol::call_output(&call_id, "The arguments were too long.")];
                        messages.extend(self.request_reply());
                        return (messages, Vec::new());
                    }
                    self.awaiting_results.insert(call_id.clone());
                    (Vec::new(), vec![EngineEvent::ToolCall { call_id, name, arguments }])
                }
                Some(call) => {
                    // An unknown tool still needs an answer, or the model waits forever.
                    let mut messages = vec![protocol::call_output(&call.call_id, "Unknown tool.")];
                    messages.extend(self.request_reply());
                    (messages, Vec::new())
                }
                None => (Vec::new(), Vec::new()),
            },
            ServerEvent::ResponseDone { status, usage } => {
                self.is_response_active = false;
                // Calls cut off by a cancelled reply will never complete; tell the app so it can
                // release anything their commands were holding.
                let mut events: Vec<EngineEvent> = self
                    .open_calls
                    .drain()
                    .filter(|(_, call)| call.kind == CallKind::Act)
                    .map(|(_, call)| EngineEvent::CallAborted { call_id: call.call_id })
                    .collect();
                // After an interruption the person's own words decide what happens next, so a
                // reply owed from before is dropped rather than started over their speech.
                let is_owed_to_person = std::mem::take(&mut self.is_reply_owed_to_person);
                let is_owed =
                    std::mem::take(&mut self.is_reply_owed) && (status != "cancelled" || is_owed_to_person);
                // Purge ephemeral intermediate watch frames once the reply that saw them ends.
                let mut messages: Vec<Value> = self
                    .ephemeral_watch_items
                    .drain(..)
                    .map(|item_id| protocol::delete_item(&item_id))
                    .collect();
                if is_owed {
                    messages.extend(self.request_reply());
                }
                if let Some(usage) = usage {
                    events.push(EngineEvent::Usage(usage));
                }
                events.push(EngineEvent::ResponseDone {
                    status,
                    is_followup_requested: self.is_reply_requested,
                });
                (messages, events)
            }
            // A cancel that arrives just after the reply ended on its own. Nothing went wrong
            // and nothing is waiting, so it is not reported and no state changes.
            ServerEvent::Error { code: Some(code), .. } if code == CANCEL_TOO_LATE => {
                (Vec::new(), Vec::new())
            }
            ServerEvent::Error { code, message } => {
                // The error may be the rejection of a reply request, which then never starts.
                // Stop waiting for it, and ask once more if a reply is still owed, so one
                // unrelated error (a rejected picture, say) cannot leave the model silent.
                self.is_reply_requested = false;
                self.is_cancel_pending = false;
                let is_owed = !self.is_response_active && std::mem::take(&mut self.is_reply_owed);
                let messages = if is_owed {
                    self.is_reply_owed_to_person = false;
                    self.request_reply()
                } else {
                    Vec::new()
                };
                let text = match code {
                    Some(code) => format!("{code}: {message}"),
                    None => message,
                };
                (messages, vec![EngineEvent::Error(text)])
            }
            ServerEvent::Other => (Vec::new(), Vec::new()),
        }
    }

    /// Adds a low-detail watch frame and tracks it for deletion on the next `ResponseDone`.
    fn watch_frame(&mut self, elapsed_ms: u64, jpeg: &[u8]) -> Value {
        self.next_picture += 1;
        let item_id = format!("osd_watch_{}", self.next_picture);
        self.ephemeral_watch_items.push(item_id.clone());
        protocol::watch_frame_item(&item_id, elapsed_ms, jpeg)
    }

    /// Adds a picture and deletes the oldest ones beyond [`PICTURES_KEPT`].
    fn picture(&mut self, jpeg: &[u8]) -> Vec<Value> {
        self.next_picture += 1;
        let item_id = format!("osd_picture_{}", self.next_picture);
        let mut messages = vec![protocol::picture_item(&item_id, jpeg)];
        self.pictures.push_back(item_id);
        while self.pictures.len() > PICTURES_KEPT {
            if let Some(oldest) = self.pictures.pop_front() {
                messages.push(protocol::delete_item(&oldest));
            }
        }
        messages
    }

    /// Asks for a reply now, or as soon as the running reply ends.
    fn request_reply(&mut self) -> Vec<Value> {
        // A reply that is running, or requested and about to start, may not see what was just
        // added, so another one is owed when it ends.
        if self.is_response_active || self.is_reply_requested {
            self.is_reply_owed = true;
            return Vec::new();
        }
        self.is_reply_requested = true;
        let mode = if self.settings.is_text_only { ReplyMode::Text } else { self.reply_mode.get() };
        vec![protocol::response_create(mode)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session in which the model has already made the calls these tests answer.
    fn session() -> Session {
        let mut session = fresh_session();
        session.awaiting_results.extend(["c1", "c2", "stop"].map(str::to_owned));
        session
    }

    fn fresh_session() -> Session {
        Session::new(SessionSettings {
            instructions: "x".to_owned(),
            voice: "marin".to_owned(),
            language: crate::language::Language::English,
            tools: Vec::new(),
            is_text_only: false,
        })
    }

    fn types(messages: &[Value]) -> Vec<&str> {
        messages.iter().filter_map(|message| message["type"].as_str()).collect()
    }

    fn modality(messages: &[Value]) -> Option<&str> {
        let create = messages.iter().find(|message| message["type"] == "response.create")?;
        create["response"]["output_modalities"][0].as_str()
    }

    #[test]
    fn each_reply_follows_the_shared_mode_at_the_moment_it_is_asked_for() {
        let mode = SharedReplyMode::default();
        let mut session = Session::with_reply_mode(fresh_session().settings, mode.clone());
        assert_eq!(modality(&session.outgoing(EngineInput::Reply)), Some("audio"));
        session.incoming(r#"{"type":"response.created"}"#);
        session.incoming(r#"{"type":"response.done","response":{"status":"completed"}}"#);
        mode.set(ReplyMode::Text);
        assert_eq!(modality(&session.outgoing(EngineInput::Text("hi".to_owned()))), Some("text"));
    }

    #[test]
    fn text_only_settings_always_ask_for_text() {
        let settings = SessionSettings { is_text_only: true, ..fresh_session().settings };
        let mut session = Session::with_reply_mode(settings, SharedReplyMode::new(ReplyMode::Voice));
        assert_eq!(modality(&session.outgoing(EngineInput::Reply)), Some("text"));
    }

    const CALL_STARTED: &str = r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"i1","call_id":"c1","name":"act"}}"#;

    #[test]
    fn words_heard_before_a_wake_go_in_as_the_persons_text_without_a_reply() {
        let mut session = session();
        let messages = session.outgoing(EngineInput::Words("open the mail".to_owned()));
        assert_eq!(types(&messages), vec!["conversation.item.create"]);
        assert_eq!(messages[0]["item"]["role"], "user");
        assert_eq!(messages[0]["item"]["content"][0]["text"], "open the mail");
    }

    #[test]
    fn going_to_sleep_clears_the_audio_not_yet_taken_in() {
        let mut session = session();
        assert_eq!(types(&session.outgoing(EngineInput::ClearAudio)), vec!["input_audio_buffer.clear"]);
    }

    #[test]
    fn words_heard_before_a_wake_keep_their_text_exactly_and_leave_the_session_idle() {
        let mut session = fresh_session();
        let text = "say \"hi\"\nthen \u{e9}";
        let messages = session.outgoing(EngineInput::Words(text.to_owned()));
        assert_eq!(messages[0]["item"]["content"][0]["text"], text);
        assert!(!session.is_busy());
    }

    #[test]
    fn empty_words_still_make_one_item_and_no_reply() {
        let mut session = fresh_session();
        let messages = session.outgoing(EngineInput::Words(String::new()));
        assert_eq!(types(&messages), vec!["conversation.item.create"]);
    }

    #[test]
    fn clearing_audio_twice_sends_a_clear_each_time_and_nothing_else() {
        let mut session = fresh_session();
        for _ in 0..2 {
            assert_eq!(types(&session.outgoing(EngineInput::ClearAudio)), vec!["input_audio_buffer.clear"]);
        }
    }

    #[test]
    fn going_to_sleep_in_the_middle_of_speech_leaves_the_session_not_busy() {
        let mut session = fresh_session();
        session.incoming(r#"{"type":"input_audio_buffer.speech_started"}"#);
        assert!(session.is_busy());
        session.outgoing(EngineInput::ClearAudio);
        assert!(!session.is_busy(), "the cleared speech can never be answered");
    }

    #[test]
    fn configures_the_session_then_reports_ready() {
        let mut session = session();
        let (messages, events) = session.incoming(r#"{"type":"session.created"}"#);
        assert_eq!(types(&messages), vec!["session.update"]);
        assert!(events.is_empty());
        let (_, events) = session.incoming(r#"{"type":"session.updated"}"#);
        assert_eq!(events, vec![EngineEvent::Ready]);
    }

    #[test]
    fn streams_command_lines_then_finishes_the_call() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        session.incoming(CALL_STARTED);
        let delta = r#"{"type":"response.function_call_arguments.delta","item_id":"i1","delta":"{\"commands\":\"click 1,2\\nsto"}"#;
        let (_, events) = session.incoming(delta);
        assert_eq!(
            events,
            vec![EngineEvent::CommandLine { call_id: "c1".to_owned(), line: "click 1,2".to_owned() }]
        );
        let rest = r#"{"type":"response.function_call_arguments.delta","item_id":"i1","delta":"p\"}"}"#;
        let (_, events) = session.incoming(rest);
        assert_eq!(
            events,
            vec![EngineEvent::CommandLine { call_id: "c1".to_owned(), line: "stop".to_owned() }]
        );
        let (_, events) =
            session.incoming(r#"{"type":"response.function_call_arguments.done","item_id":"i1"}"#);
        assert_eq!(events, vec![EngineEvent::CallFinished { call_id: "c1".to_owned(), is_complete: true }]);
    }

    #[test]
    fn a_result_during_a_running_reply_waits_for_it_to_end() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        let result = EngineInput::CallResult {
            call_id: "c1".to_owned(),
            report: "ok".to_owned(),
            watch_frames: Vec::new(),
            picture: Some(vec![1]),
            zoom: None,
            should_reply: true,
        };
        let messages = session.outgoing(result);
        assert_eq!(types(&messages), vec!["conversation.item.create", "conversation.item.create"]);
        let (messages, events) =
            session.incoming(r#"{"type":"response.done","response":{"status":"completed"}}"#);
        assert_eq!(types(&messages), vec!["response.create"]);
        assert_eq!(
            events,
            vec![EngineEvent::ResponseDone { status: "completed".to_owned(), is_followup_requested: true }]
        );
    }

    #[test]
    fn a_result_after_the_reply_ended_asks_for_a_reply_at_once() {
        let mut session = session();
        let result = EngineInput::CallResult {
            call_id: "c1".to_owned(),
            report: "ok".to_owned(),
            watch_frames: Vec::new(),
            picture: None,
            zoom: None,
            should_reply: true,
        };
        assert_eq!(types(&session.outgoing(result)), vec!["conversation.item.create", "response.create"]);
        let quiet = EngineInput::CallResult {
            call_id: "c2".to_owned(),
            report: "interrupted".to_owned(),
            watch_frames: Vec::new(),
            picture: None,
            zoom: None,
            should_reply: false,
        };
        assert_eq!(types(&session.outgoing(quiet)), vec!["conversation.item.create"]);
        // A second request before the first reply starts must not overlap it.
        assert_eq!(
            types(&session.outgoing(EngineInput::Text("hi".to_owned()))),
            vec!["conversation.item.create"]
        );
    }

    #[test]
    fn old_pictures_are_deleted() {
        let mut session = session();
        for _ in 0..PICTURES_KEPT {
            assert_eq!(
                types(&session.outgoing(EngineInput::Picture(vec![1]))),
                vec!["conversation.item.create"]
            );
        }
        let messages = session.outgoing(EngineInput::Picture(vec![1]));
        assert_eq!(types(&messages), vec!["conversation.item.create", "conversation.item.delete"]);
        assert_eq!(messages[1]["item_id"], "osd_picture_1");
    }

    #[test]
    fn cancel_only_applies_to_a_running_reply() {
        let mut session = session();
        assert!(session.outgoing(EngineInput::Cancel).is_empty());
        session.incoming(r#"{"type":"response.created"}"#);
        assert_eq!(types(&session.outgoing(EngineInput::Cancel)), vec!["response.cancel"]);
    }

    #[test]
    fn a_cancelled_reply_drops_its_unfinished_call() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        session.incoming(CALL_STARTED);
        let (_, events) = session.incoming(r#"{"type":"response.done","response":{"status":"cancelled"}}"#);
        assert_eq!(
            events,
            vec![
                EngineEvent::CallAborted { call_id: "c1".to_owned() },
                EngineEvent::ResponseDone { status: "cancelled".to_owned(), is_followup_requested: false }
            ]
        );
        let (_, events) =
            session.incoming(r#"{"type":"response.function_call_arguments.done","item_id":"i1"}"#);
        assert!(events.is_empty());
    }

    #[test]
    fn unknown_tools_are_answered_and_never_executed() {
        let mut session = session();
        session.incoming(r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"i9","call_id":"c9","name":"shell"}}"#);
        let delta = r#"{"type":"response.function_call_arguments.delta","item_id":"i9","delta":"{\"commands\":\"click\"}"}"#;
        assert!(session.incoming(delta).1.is_empty());
        let (messages, events) =
            session.incoming(r#"{"type":"response.function_call_arguments.done","item_id":"i9"}"#);
        assert_eq!(types(&messages), vec!["conversation.item.create", "response.create"]);
        assert!(events.is_empty());
    }

    fn session_with_added_tool() -> Session {
        let tool = protocol::ToolSpec {
            name: "web__open".to_owned(),
            description: "Opens a page".to_owned(),
            parameters: serde_json::json!({"type": "object"}),
        };
        Session::new(SessionSettings {
            instructions: "x".to_owned(),
            voice: "marin".to_owned(),
            language: crate::language::Language::English,
            tools: vec![tool],
            is_text_only: false,
        })
    }

    #[test]
    fn an_added_tools_call_is_handed_to_the_app_whole_and_awaits_its_result() {
        let mut session = session_with_added_tool();
        session.incoming(r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"i7","call_id":"c7","name":"web__open"}}"#);
        for part in ["{\"url\":", "\"https://example.com\"}"] {
            assert!(session.incoming(&delta("i7", part)).1.is_empty());
        }
        let (messages, events) =
            session.incoming(r#"{"type":"response.function_call_arguments.done","item_id":"i7"}"#);
        assert!(messages.is_empty());
        assert_eq!(
            events,
            vec![EngineEvent::ToolCall {
                call_id: "c7".to_owned(),
                name: "web__open".to_owned(),
                arguments: r#"{"url":"https://example.com"}"#.to_owned(),
            }]
        );
        assert!(session.is_busy(), "the call awaits its result");
        let result = EngineInput::CallResult {
            call_id: "c7".to_owned(),
            report: "done".to_owned(),
            watch_frames: Vec::new(),
            picture: None,
            zoom: None,
            should_reply: true,
        };
        assert_eq!(types(&session.outgoing(result)), vec!["conversation.item.create", "response.create"]);
    }

    #[test]
    fn overlong_arguments_for_an_added_tool_are_refused_without_the_app() {
        let mut session = session_with_added_tool();
        session.incoming(r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"i7","call_id":"c7","name":"web__open"}}"#);
        session.incoming(&delta("i7", &"x".repeat(MAX_ADDED_ARGUMENTS + 10)));
        let (messages, events) =
            session.incoming(r#"{"type":"response.function_call_arguments.done","item_id":"i7"}"#);
        assert!(events.is_empty());
        assert_eq!(types(&messages), vec!["conversation.item.create", "response.create"]);
    }

    const ADDED_CALL_STARTED: &str = r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"i7","call_id":"c7","name":"web__open"}}"#;

    #[test]
    fn a_cancelled_reply_drops_an_added_tools_unfinished_call_without_aborting_it() {
        let mut session = session_with_added_tool();
        session.incoming(r#"{"type":"response.created"}"#);
        session.incoming(ADDED_CALL_STARTED);
        session.incoming(&delta("i7", "{\"url\":"));
        let (_, events) = session.incoming(r#"{"type":"response.done","response":{"status":"cancelled"}}"#);
        assert_eq!(
            events,
            vec![EngineEvent::ResponseDone { status: "cancelled".to_owned(), is_followup_requested: false }]
        );
        // The late end of its arguments must not start the tool.
        let (messages, events) = session.incoming(&done("i7"));
        assert!(messages.is_empty() && events.is_empty());
        assert!(!session.is_busy());
    }

    #[test]
    fn an_added_tool_call_with_no_arguments_is_handed_over_with_empty_text() {
        let mut session = session_with_added_tool();
        session.incoming(ADDED_CALL_STARTED);
        let (_, events) = session.incoming(&done("i7"));
        assert_eq!(
            events,
            vec![EngineEvent::ToolCall {
                call_id: "c7".to_owned(),
                name: "web__open".to_owned(),
                arguments: String::new()
            }]
        );
    }

    #[test]
    fn arguments_exactly_at_the_cap_are_accepted_and_one_more_is_refused() {
        let mut session = session_with_added_tool();
        session.incoming(ADDED_CALL_STARTED);
        session.incoming(&delta("i7", &"x".repeat(MAX_ADDED_ARGUMENTS)));
        let (_, events) = session.incoming(&done("i7"));
        assert!(
            matches!(&events[..], [EngineEvent::ToolCall { arguments, .. }] if arguments.len() == MAX_ADDED_ARGUMENTS)
        );
        session.incoming(r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"i8","call_id":"c8","name":"web__open"}}"#);
        session.incoming(&delta("i8", &"x".repeat(MAX_ADDED_ARGUMENTS + 1)));
        let (messages, events) = session.incoming(&done("i8"));
        assert!(events.is_empty());
        assert_eq!(types(&messages), vec!["conversation.item.create", "response.create"]);
    }

    #[test]
    fn the_cap_counts_characters_across_many_small_deltas() {
        let mut session = session_with_added_tool();
        session.incoming(ADDED_CALL_STARTED);
        for _ in 0..(MAX_ADDED_ARGUMENTS / 1024 + 5) {
            session.incoming(&delta("i7", &"y".repeat(1024)));
        }
        let (messages, events) = session.incoming(&done("i7"));
        assert!(events.is_empty());
        assert_eq!(types(&messages), vec!["conversation.item.create", "response.create"]);
    }

    #[test]
    fn a_tool_named_like_an_added_one_but_not_offered_is_never_handed_to_the_app() {
        let mut session = session_with_added_tool();
        session.incoming(r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"i5","call_id":"c5","name":"web__delete"}}"#);
        session.incoming(&delta("i5", "{}"));
        let (messages, events) = session.incoming(&done("i5"));
        assert!(events.is_empty());
        assert_eq!(types(&messages), vec!["conversation.item.create", "response.create"]);
    }

    #[test]
    fn an_added_call_and_an_act_call_cut_off_together_only_abort_the_act_call() {
        let mut session = session_with_added_tool();
        session.incoming(r#"{"type":"response.created"}"#);
        session.incoming(CALL_STARTED);
        session.incoming(ADDED_CALL_STARTED);
        let (_, events) = session.incoming(r#"{"type":"response.done","response":{"status":"cancelled"}}"#);
        assert_eq!(events.len(), 2);
        assert!(events.contains(&EngineEvent::CallAborted { call_id: "c1".to_owned() }));
    }

    #[test]
    fn errors_and_noise_do_not_break_the_session() {
        let mut session = session();
        let (_, events) = session.incoming(r#"{"type":"error","error":{"code":"c","message":"m"}}"#);
        assert_eq!(events, vec![EngineEvent::Error("c: m".to_owned())]);
        assert_eq!(session.incoming("garbage"), (Vec::new(), Vec::new()));
    }

    const SECOND_CALL_STARTED: &str = r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"i2","call_id":"c2","name":"act"}}"#;

    fn delta(item_id: &str, text: &str) -> String {
        serde_json::json!({
            "type": "response.function_call_arguments.delta",
            "item_id": item_id,
            "delta": text,
        })
        .to_string()
    }

    fn done(item_id: &str) -> String {
        serde_json::json!({"type": "response.function_call_arguments.done", "item_id": item_id}).to_string()
    }

    #[test]
    fn two_tool_calls_in_one_reply_stay_separate() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        session.incoming(CALL_STARTED);
        session.incoming(SECOND_CALL_STARTED);
        let (_, first) = session.incoming(&delta("i1", "{\"commands\":\"click 1,1\\n"));
        let (_, second) = session.incoming(&delta("i2", "{\"commands\":\"stop\\n"));
        let (_, first_rest) = session.incoming(&delta("i1", "move 2,2\"}"));
        assert_eq!(
            first,
            vec![EngineEvent::CommandLine { call_id: "c1".to_owned(), line: "click 1,1".to_owned() }]
        );
        assert_eq!(
            second,
            vec![EngineEvent::CommandLine { call_id: "c2".to_owned(), line: "stop".to_owned() }]
        );
        assert_eq!(
            first_rest,
            vec![EngineEvent::CommandLine { call_id: "c1".to_owned(), line: "move 2,2".to_owned() }]
        );
        let (_, finished_second) = session.incoming(&done("i2"));
        assert_eq!(
            finished_second,
            // The second call's text never reached its closing quote.
            vec![EngineEvent::CallFinished { call_id: "c2".to_owned(), is_complete: false }]
        );
        let (_, finished_first) = session.incoming(&done("i1"));
        assert_eq!(
            finished_first,
            vec![EngineEvent::CallFinished { call_id: "c1".to_owned(), is_complete: true }]
        );
        let (_, again) = session.incoming(&done("i1"));
        assert!(again.is_empty(), "a call finishes only once");
    }

    #[test]
    fn results_for_two_calls_ask_for_one_reply() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        let result = |call_id: &str| EngineInput::CallResult {
            call_id: call_id.to_owned(),
            report: "ok".to_owned(),
            watch_frames: Vec::new(),
            picture: None,
            zoom: None,
            should_reply: true,
        };
        assert_eq!(types(&session.outgoing(result("c1"))), vec!["conversation.item.create"]);
        assert_eq!(types(&session.outgoing(result("c2"))), vec!["conversation.item.create"]);
        let (messages, _) = session.incoming(r#"{"type":"response.done","response":{"status":"completed"}}"#);
        assert_eq!(types(&messages), vec!["response.create"], "exactly one reply is owed");
        let (messages, _) = session.incoming(r#"{"type":"response.created"}"#);
        assert!(messages.is_empty());
        let (messages, _) = session.incoming(r#"{"type":"response.done","response":{"status":"completed"}}"#);
        assert!(messages.is_empty(), "the owed reply is not requested twice");
    }

    #[test]
    fn a_reply_requested_while_one_is_pending_is_not_duplicated() {
        let mut session = session();
        // The first request marks a reply as pending even before `response.created` arrives.
        assert_eq!(
            types(&session.outgoing(EngineInput::Text("a".to_owned()))),
            vec!["conversation.item.create", "response.create"]
        );
        assert_eq!(
            types(&session.outgoing(EngineInput::Text("b".to_owned()))),
            vec!["conversation.item.create"]
        );
        assert_eq!(
            types(&session.outgoing(EngineInput::Text("c".to_owned()))),
            vec!["conversation.item.create"]
        );
        let (messages, _) = session.incoming(r#"{"type":"response.created"}"#);
        assert!(messages.is_empty());
        let (messages, _) = session.incoming(r#"{"type":"response.done","response":{"status":"completed"}}"#);
        assert_eq!(types(&messages), vec!["response.create"]);
        let (messages, _) = session.incoming(r#"{"type":"response.done","response":{"status":"completed"}}"#);
        assert!(messages.is_empty());
    }

    #[test]
    fn cancel_clears_an_owed_reply() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        session.outgoing(EngineInput::Text("later".to_owned()));
        assert_eq!(types(&session.outgoing(EngineInput::Cancel)), vec!["response.cancel"]);
        let (messages, _) = session.incoming(r#"{"type":"response.done","response":{"status":"cancelled"}}"#);
        assert!(messages.is_empty());
    }

    #[test]
    fn arguments_for_an_unknown_item_are_ignored() {
        let mut session = session();
        assert_eq!(session.incoming(&delta("nope", "{\"commands\":\"click\\n\"}")), (Vec::new(), Vec::new()));
        assert_eq!(session.incoming(&done("nope")), (Vec::new(), Vec::new()));
    }
}

#[cfg(test)]
mod reply_tests {
    use super::*;

    /// A session in which the model has already made the calls these tests answer.
    fn session() -> Session {
        let mut session = fresh_session();
        session.awaiting_results.extend(["c1", "c2", "stop"].map(str::to_owned));
        session
    }

    fn fresh_session() -> Session {
        Session::new(SessionSettings {
            instructions: "x".to_owned(),
            voice: "marin".to_owned(),
            language: crate::language::Language::English,
            tools: Vec::new(),
            is_text_only: false,
        })
    }

    fn types(messages: &[Value]) -> Vec<&str> {
        messages.iter().filter_map(|message| message["type"].as_str()).collect()
    }

    #[test]
    fn a_reply_to_the_person_survives_the_cancelled_reply_before_it() {
        let mut session = fresh_session();
        session.outgoing(EngineInput::Text("go".to_owned()));
        session.incoming(r#"{"type":"response.created"}"#);
        assert_eq!(types(&session.outgoing(EngineInput::Cancel)), vec!["response.cancel"]);
        assert!(session.outgoing(EngineInput::Reply).is_empty());
        let (messages, _) = session.incoming(r#"{"type":"response.done","response":{"status":"cancelled"}}"#);
        assert_eq!(types(&messages), vec!["response.create"]);
    }

    #[test]
    fn a_reply_is_asked_for_at_once_when_nothing_is_running() {
        let mut session = fresh_session();
        assert_eq!(types(&session.outgoing(EngineInput::Reply)), vec!["response.create"]);
    }

    #[test]
    fn a_session_is_busy_from_a_sound_until_the_app_has_decided() {
        let mut session = fresh_session();
        session.incoming(r#"{"type":"input_audio_buffer.speech_started"}"#);
        assert!(session.is_busy());
        session.incoming(r#"{"type":"input_audio_buffer.speech_stopped","item_id":"item_7"}"#);
        assert!(session.is_busy());
        session.outgoing(EngineInput::Discard("item_7".to_owned()));
        assert!(!session.is_busy());
    }

    #[test]
    fn discarding_noise_deletes_its_item() {
        let mut session = fresh_session();
        let messages = session.outgoing(EngineInput::Discard("item_7".to_owned()));
        assert_eq!(types(&messages), vec!["conversation.item.delete"]);
        assert_eq!(messages[0]["item_id"], "item_7");
    }

    #[test]
    fn speech_events_carry_their_item() {
        let mut session = fresh_session();
        let (_, events) =
            session.incoming(r#"{"type":"input_audio_buffer.speech_stopped","item_id":"item_7"}"#);
        assert_eq!(events, vec![EngineEvent::SpeechStopped { item_id: "item_7".to_owned() }]);
        let (_, events) = session.incoming(
            r#"{"type":"conversation.item.input_audio_transcription.completed","item_id":"item_7","transcript":"hi"}"#,
        );
        assert_eq!(
            events,
            vec![EngineEvent::UserText { item_id: "item_7".to_owned(), text: "hi".to_owned() }]
        );
    }

    #[test]
    fn a_result_for_a_call_of_an_earlier_session_is_dropped() {
        let mut session = fresh_session();
        let result = EngineInput::CallResult {
            call_id: "old".to_owned(),
            report: "ok".to_owned(),
            watch_frames: Vec::new(),
            picture: Some(vec![1]),
            zoom: None,
            should_reply: true,
        };
        assert!(session.outgoing(result).is_empty());
        assert!(!session.is_busy());
    }

    #[test]
    fn a_session_is_busy_from_the_request_until_the_result_is_answered() {
        let mut session = fresh_session();
        assert!(!session.is_busy());
        session.outgoing(EngineInput::Text("go".to_owned()));
        assert!(session.is_busy());
        session.incoming(r#"{"type":"response.created"}"#);
        session.incoming(r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"i1","call_id":"c9","name":"act"}}"#);
        session.incoming(r#"{"type":"response.function_call_arguments.done","item_id":"i1"}"#);
        session.incoming(r#"{"type":"response.done","response":{"status":"completed"}}"#);
        // The reply is over, but the app is still carrying out the batch.
        assert!(session.is_busy());
        let result = EngineInput::CallResult {
            call_id: "c9".to_owned(),
            report: "ok".to_owned(),
            watch_frames: Vec::new(),
            picture: None,
            zoom: None,
            should_reply: false,
        };
        assert_eq!(session.outgoing(result).len(), 1);
        assert!(!session.is_busy());
    }

    #[test]
    fn a_rejected_reply_request_does_not_block_later_ones() {
        let mut session = session();
        assert_eq!(session.outgoing(EngineInput::Text("one".to_owned())).len(), 2);
        session.incoming(r#"{"type":"error","error":{"code":"rate_limit","message":"slow down"}}"#);
        let messages = session.outgoing(EngineInput::Text("two".to_owned()));
        assert_eq!(messages.last().and_then(|message| message["type"].as_str()), Some("response.create"));
    }

    #[test]
    fn a_malformed_batch_is_reported_as_incomplete() {
        let mut session = session();
        session.incoming(r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"i1","call_id":"c1","name":"act"}}"#);
        let delta = r#"{"type":"response.function_call_arguments.delta","item_id":"i1","delta":"{\"commands\":\"click 1,1\\ntext C:\\qx\\nstop\"}"}"#;
        let (_, events) = session.incoming(delta);
        assert_eq!(
            events,
            vec![EngineEvent::CommandLine { call_id: "c1".to_owned(), line: "click 1,1".to_owned() }]
        );
        let (_, events) =
            session.incoming(r#"{"type":"response.function_call_arguments.done","item_id":"i1"}"#);
        assert_eq!(events, vec![EngineEvent::CallFinished { call_id: "c1".to_owned(), is_complete: false }]);
    }

    #[test]
    fn a_cancel_that_arrives_too_late_is_not_an_error() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        session.outgoing(EngineInput::Text("more".to_owned()));
        let late = r#"{"type":"error","error":{"code":"response_cancel_not_active","message":"no active response"}}"#;
        let (messages, events) = session.incoming(late);
        assert!(messages.is_empty() && events.is_empty());
        // The owed reply is still requested when the running one ends.
        let (messages, _) = session.incoming(r#"{"type":"response.done","response":{"status":"completed"}}"#);
        assert_eq!(messages[0]["type"], "response.create");
    }

    #[test]
    fn an_enlarged_picture_follows_the_full_one() {
        let mut session = session();
        let result = EngineInput::CallResult {
            call_id: "c1".to_owned(),
            report: "ok".to_owned(),
            watch_frames: Vec::new(),
            picture: Some(vec![1]),
            zoom: Some(vec![2]),
            should_reply: false,
        };
        let messages = session.outgoing(result);
        let kinds: Vec<&str> =
            messages.iter().filter_map(|message| message["item"]["type"].as_str()).collect();
        assert_eq!(kinds, vec!["function_call_output", "message", "message"]);
        assert_eq!(messages[1]["item"]["id"], "osd_picture_1");
        assert_eq!(messages[2]["item"]["id"], "osd_picture_2");
    }

    #[test]
    fn watch_frames_precede_full_picture_preserve_kept_pictures_and_delete_on_response_done() {
        let mut session = session();
        // Fill kept picture slots first.
        for i in 0..2 {
            session.outgoing(EngineInput::Picture(vec![i]));
        }
        let result = EngineInput::CallResult {
            call_id: "c1".to_owned(),
            report: "Watched the screen for 3.0 s.".to_owned(),
            watch_frames: vec![
                crate::WatchFrame { jpeg: vec![10], elapsed_ms: 0 },
                crate::WatchFrame { jpeg: vec![20], elapsed_ms: 1500 },
            ],
            picture: Some(vec![30]),
            zoom: None,
            should_reply: true,
        };
        let messages = session.outgoing(result);
        // call_output + 2 low-detail watch frames + 1 full picture + response.create;
        // the 2 earlier full pictures are NOT evicted because watch frames do not count toward PICTURES_KEPT.
        assert_eq!(
            types(&messages),
            vec![
                "conversation.item.create",
                "conversation.item.create",
                "conversation.item.create",
                "conversation.item.create",
                "response.create"
            ]
        );
        assert_eq!(messages[1]["item"]["content"][1]["detail"], "low");
        assert_eq!(messages[2]["item"]["content"][1]["detail"], "low");
        assert_eq!(messages[3]["item"]["content"][1]["detail"], "high");

        // When the model finishes answering, both ephemeral watch frames are deleted.
        session.incoming(r#"{"type":"response.created"}"#);
        let (done_messages, _) =
            session.incoming(r#"{"type":"response.done","response":{"status":"completed"}}"#);
        assert_eq!(types(&done_messages), vec!["conversation.item.delete", "conversation.item.delete"]);
        assert!(done_messages[0]["item_id"].as_str().is_some_and(|id| id.starts_with("osd_watch_")));
        assert!(done_messages[1]["item_id"].as_str().is_some_and(|id| id.starts_with("osd_watch_")));
    }

    #[test]
    fn context_is_added_without_asking_for_a_reply() {
        let mut session = session();
        let messages = session.outgoing(EngineInput::Context("earlier: hello".to_owned()));
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["item"]["role"], "system");
        assert_eq!(messages[0]["type"], "conversation.item.create");
    }

    #[test]
    fn a_reply_start_is_announced() {
        let mut session = session();
        let (_, events) = session.incoming(r#"{"type":"response.created"}"#);
        assert_eq!(events, vec![EngineEvent::ResponseStarted { is_cancelled: false }]);
    }

    #[test]
    fn an_interruption_before_a_requested_reply_starts_cancels_it_on_arrival() {
        let mut session = session();
        session.outgoing(EngineInput::Text("go".to_owned()));
        assert!(session.outgoing(EngineInput::Cancel).is_empty());
        let (messages, events) = session.incoming(r#"{"type":"response.created"}"#);
        assert_eq!(messages[0]["type"], "response.cancel");
        assert_eq!(events, vec![EngineEvent::ResponseStarted { is_cancelled: true }]);
        // The next reply is an ordinary one.
        session.incoming(r#"{"type":"response.done","response":{"status":"cancelled"}}"#);
        let (messages, events) = session.incoming(r#"{"type":"response.created"}"#);
        assert!(messages.is_empty());
        assert_eq!(events, vec![EngineEvent::ResponseStarted { is_cancelled: false }]);
    }

    #[test]
    fn an_owed_reply_is_dropped_when_the_running_one_is_cancelled() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        session.outgoing(EngineInput::Text("more".to_owned()));
        let (messages, _) = session.incoming(r#"{"type":"response.done","response":{"status":"cancelled"}}"#);
        assert!(messages.is_empty());
    }

    #[test]
    fn an_announcement_after_a_cancel_keeps_its_reply_owed_to_the_person_when_the_cancelled_reply_ends() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        assert_eq!(types(&session.outgoing(EngineInput::Cancel)), vec!["response.cancel"]);
        let messages = session.outgoing(EngineInput::Announce("The person stopped the task.".to_owned()));
        assert_eq!(types(&messages), vec!["conversation.item.create"]);
        assert!(session.is_reply_owed && session.is_reply_owed_to_person);
        assert!(!session.is_sound_unanswered, "the announcement answers the person's command");
        let (messages, _) = session.incoming(r#"{"type":"response.done","response":{"status":"cancelled"}}"#);
        assert_eq!(types(&messages), vec!["response.create"], "the announced reply survives the cancel");
    }

    #[test]
    fn an_unrelated_error_does_not_lose_an_owed_reply() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        session.outgoing(EngineInput::Text("more".to_owned()));
        session.incoming(r#"{"type":"error","error":{"message":"bad picture"}}"#);
        let (messages, _) = session.incoming(r#"{"type":"response.done","response":{"status":"completed"}}"#);
        assert_eq!(messages[0]["type"], "response.create");
    }

    fn result_with(picture: Option<Vec<u8>>, zoom: Option<Vec<u8>>, should_reply: bool) -> EngineInput {
        EngineInput::CallResult {
            call_id: "c1".to_owned(),
            report: "ok".to_owned(),
            watch_frames: Vec::new(),
            picture,
            zoom,
            should_reply,
        }
    }

    fn item_ids(messages: &[Value], kind: &str) -> Vec<String> {
        messages
            .iter()
            .filter(|message| message["type"] == kind)
            .filter_map(|message| {
                message["item_id"].as_str().or_else(|| message["item"]["id"].as_str()).map(str::to_owned)
            })
            .collect()
    }

    #[test]
    fn two_pictures_in_one_result_evict_the_oldest_two_in_order() {
        let mut session = session();
        for _ in 0..PICTURES_KEPT {
            session.outgoing(EngineInput::Picture(vec![1]));
        }
        let messages = session.outgoing(result_with(Some(vec![1]), Some(vec![2]), false));
        let kinds: Vec<&str> = messages.iter().filter_map(|message| message["type"].as_str()).collect();
        assert_eq!(
            kinds,
            vec![
                "conversation.item.create",
                "conversation.item.create",
                "conversation.item.delete",
                "conversation.item.create",
                "conversation.item.delete",
            ]
        );
        assert_eq!(item_ids(&messages, "conversation.item.delete"), vec!["osd_picture_1", "osd_picture_2"]);
        assert_eq!(messages[1]["item"]["id"], "osd_picture_4");
        assert_eq!(messages[3]["item"]["id"], "osd_picture_5");
    }

    #[test]
    fn the_enlarged_picture_is_never_evicted_by_its_own_result() {
        let mut session = session();
        for _ in 0..10 {
            session.awaiting_results.insert("c1".to_owned());
            let messages = session.outgoing(result_with(Some(vec![1]), Some(vec![2]), false));
            let created = item_ids(&messages, "conversation.item.create");
            let deleted = item_ids(&messages, "conversation.item.delete");
            let zoom_id = created.last().cloned().unwrap_or_default();
            assert!(!deleted.contains(&zoom_id));
        }
        assert_eq!(session.pictures.len(), PICTURES_KEPT);
    }

    #[test]
    fn a_result_with_only_an_enlarged_picture_still_sends_it() {
        let mut session = session();
        let messages = session.outgoing(result_with(None, Some(vec![9]), false));
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["item"]["id"], "osd_picture_1");
    }

    #[test]
    fn a_result_with_no_pictures_sends_only_the_report() {
        let mut session = session();
        let messages = session.outgoing(result_with(None, None, false));
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["item"]["type"], "function_call_output");
        assert!(session.pictures.is_empty());
    }

    #[test]
    fn the_reply_request_comes_after_both_pictures() {
        let mut session = session();
        let messages = session.outgoing(result_with(Some(vec![1]), Some(vec![2]), true));
        assert_eq!(
            messages.last().map(|message| message["type"].clone()),
            Some(serde_json::json!("response.create"))
        );
        assert_eq!(messages.len(), 4);
    }

    #[test]
    fn context_during_a_running_reply_does_not_owe_a_reply() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        let messages = session.outgoing(EngineInput::Context("background".to_owned()));
        assert_eq!(messages.len(), 1);
        let (messages, events) =
            session.incoming(r#"{"type":"response.done","response":{"status":"completed"}}"#);
        assert!(messages.is_empty());
        assert_eq!(
            events,
            vec![EngineEvent::ResponseDone { status: "completed".to_owned(), is_followup_requested: false }]
        );
    }

    #[test]
    fn context_carries_its_text_and_does_not_block_a_later_reply() {
        let mut session = session();
        let messages = session.outgoing(EngineInput::Context("earlier: hello".to_owned()));
        assert_eq!(messages[0]["item"]["content"][0]["text"], "earlier: hello");
        let after = session.outgoing(EngineInput::Text("hi".to_owned()));
        assert_eq!(
            after.last().map(|message| message["type"].clone()),
            Some(serde_json::json!("response.create"))
        );
    }

    #[test]
    fn context_does_not_touch_a_pending_cancel() {
        let mut session = session();
        session.outgoing(EngineInput::Text("go".to_owned()));
        session.outgoing(EngineInput::Cancel);
        session.outgoing(EngineInput::Context("note".to_owned()));
        let (messages, _) = session.incoming(r#"{"type":"response.created"}"#);
        assert_eq!(messages[0]["type"], "response.cancel");
    }

    #[test]
    fn a_late_cancel_error_keeps_a_pending_cancel() {
        let mut session = session();
        session.outgoing(EngineInput::Text("go".to_owned()));
        session.outgoing(EngineInput::Cancel);
        let late = r#"{"type":"error","error":{"code":"response_cancel_not_active","message":"none"}}"#;
        assert_eq!(session.incoming(late), (Vec::new(), Vec::new()));
        let (messages, events) = session.incoming(r#"{"type":"response.created"}"#);
        assert_eq!(messages[0]["type"], "response.cancel");
        assert_eq!(events, vec![EngineEvent::ResponseStarted { is_cancelled: true }]);
    }

    #[test]
    fn a_late_cancel_error_keeps_the_reply_that_is_still_requested() {
        let mut session = session();
        session.outgoing(EngineInput::Text("go".to_owned()));
        let late = r#"{"type":"error","error":{"code":"response_cancel_not_active","message":"none"}}"#;
        session.incoming(late);
        // The request is still in flight, so another request must not create a second reply.
        assert_eq!(session.outgoing(EngineInput::Text("again".to_owned())).len(), 1);
    }

    #[test]
    fn any_other_error_clears_a_pending_cancel() {
        let mut session = session();
        session.outgoing(EngineInput::Text("go".to_owned()));
        session.outgoing(EngineInput::Cancel);
        session.incoming(r#"{"type":"error","error":{"code":"rate_limit","message":"slow"}}"#);
        let (messages, events) = session.incoming(r#"{"type":"response.created"}"#);
        assert!(messages.is_empty());
        assert_eq!(events, vec![EngineEvent::ResponseStarted { is_cancelled: false }]);
    }

    #[test]
    fn a_cancel_with_nothing_requested_does_not_cancel_the_next_reply() {
        let mut session = session();
        assert!(session.outgoing(EngineInput::Cancel).is_empty());
        session.outgoing(EngineInput::Text("go".to_owned()));
        let (messages, events) = session.incoming(r#"{"type":"response.created"}"#);
        assert!(messages.is_empty());
        assert_eq!(events, vec![EngineEvent::ResponseStarted { is_cancelled: false }]);
    }

    #[test]
    fn a_second_cancel_keeps_the_pending_cancel() {
        let mut session = session();
        session.outgoing(EngineInput::Text("go".to_owned()));
        session.outgoing(EngineInput::Cancel);
        session.outgoing(EngineInput::Cancel);
        let (messages, _) = session.incoming(r#"{"type":"response.created"}"#);
        assert_eq!(messages[0]["type"], "response.cancel");
    }

    #[test]
    fn errors_without_a_code_report_only_the_message() {
        let mut session = session();
        let (_, events) = session.incoming(r#"{"type":"error","error":{"message":"bad picture"}}"#);
        assert_eq!(events, vec![EngineEvent::Error("bad picture".to_owned())]);
    }

    #[test]
    fn an_error_while_a_reply_runs_keeps_the_owed_reply_for_the_end() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        session.outgoing(EngineInput::Text("more".to_owned()));
        let (messages, _) = session.incoming(r#"{"type":"error","error":{"message":"x"}}"#);
        assert!(messages.is_empty(), "no second reply while one is running");
    }

    #[test]
    fn an_error_with_an_owed_reply_and_no_running_reply_asks_again_once() {
        let mut session = session();
        session.outgoing(EngineInput::Text("go".to_owned()));
        session.outgoing(EngineInput::Text("more".to_owned()));
        let (messages, _) = session.incoming(r#"{"type":"error","error":{"message":"x"}}"#);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["type"], "response.create");
        let (messages, _) = session.incoming(r#"{"type":"error","error":{"message":"y"}}"#);
        assert!(messages.is_empty());
    }

    #[test]
    fn an_error_that_sends_an_owed_person_reply_clears_its_person_flag() {
        let mut session = session();
        // Start a pending reply, then owe a reply to the person while it is still requested.
        session.outgoing(EngineInput::Text("go".to_owned()));
        assert!(session.outgoing(EngineInput::Reply).is_empty());
        // The error consumes the owed reply and requests it immediately while idle.
        let (messages, _) = session.incoming(r#"{"type":"error","error":{"message":"x"}}"#);
        assert_eq!(types(&messages), vec!["response.create"]);
        session.incoming(r#"{"type":"response.created"}"#);
        // A later tool result owes an ordinary reply (not a person reply).
        assert_eq!(types(&session.outgoing(result_with(None, None, true))), vec!["conversation.item.create"]);
        // Cancelling the running reply must drop that non-person owed reply.
        let (messages, events) =
            session.incoming(r#"{"type":"response.done","response":{"status":"cancelled"}}"#);
        assert!(messages.is_empty(), "stale person flag must not request a reply after cancel");
        assert_eq!(
            events,
            vec![EngineEvent::ResponseDone { status: "cancelled".to_owned(), is_followup_requested: false }]
        );
    }

    #[test]
    fn an_error_while_a_reply_runs_keeps_an_owed_person_reply_across_cancel() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        assert!(session.outgoing(EngineInput::Reply).is_empty());
        let (messages, _) = session.incoming(r#"{"type":"error","error":{"message":"bad picture"}}"#);
        assert!(messages.is_empty());
        let (messages, _) = session.incoming(r#"{"type":"response.done","response":{"status":"cancelled"}}"#);
        assert_eq!(types(&messages), vec!["response.create"]);
    }

    const CALL_STARTED: &str = r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"i1","call_id":"c1","name":"act"}}"#;

    fn task_call_started(item_id: &str, call_id: &str, name: &str) -> String {
        format!(
            r#"{{"type":"response.output_item.added","item":{{"type":"function_call","id":"{item_id}","call_id":"{call_id}","name":"{name}"}}}}"#
        )
    }

    fn arguments_delta(item_id: &str, delta: &str) -> String {
        serde_json::json!({
            "type": "response.function_call_arguments.delta",
            "item_id": item_id,
            "delta": delta,
        })
        .to_string()
    }

    fn arguments_done(item_id: &str) -> String {
        format!(r#"{{"type":"response.function_call_arguments.done","item_id":"{item_id}"}}"#)
    }

    #[test]
    fn a_plan_whose_arguments_come_in_pieces_gives_one_task_call_with_the_joined_json() {
        let mut session = fresh_session();
        session.incoming(r#"{"type":"response.created"}"#);
        session.incoming(&task_call_started("i1", "t1", "plan"));
        for piece in [r#"{"goal":"find"#, r#" a course","steps":["#, r#""search","open"]}"#] {
            let (messages, events) = session.incoming(&arguments_delta("i1", piece));
            assert!(messages.is_empty() && events.is_empty(), "nothing is said before the call is complete");
        }
        let (_, events) = session.incoming(&arguments_done("i1"));
        assert_eq!(
            events,
            vec![EngineEvent::TaskCall {
                call_id: "t1".to_owned(),
                name: "plan".to_owned(),
                arguments: Some(r#"{"goal":"find a course","steps":["search","open"]}"#.to_owned()),
            }]
        );
    }

    #[test]
    fn step_and_finish_calls_also_become_task_calls() {
        let mut session = fresh_session();
        for (item, call, name) in [("i1", "t1", "step"), ("i2", "t2", "finish")] {
            session.incoming(&task_call_started(item, call, name));
            session.incoming(&arguments_delta(item, "{}"));
            let (_, events) = session.incoming(&arguments_done(item));
            assert_eq!(
                events,
                vec![EngineEvent::TaskCall {
                    call_id: call.to_owned(),
                    name: name.to_owned(),
                    arguments: Some("{}".to_owned()),
                }]
            );
        }
    }

    #[test]
    fn a_task_call_without_any_arguments_gives_an_empty_string() {
        let mut session = fresh_session();
        session.incoming(&task_call_started("i1", "t1", "finish"));
        let (_, events) = session.incoming(&arguments_done("i1"));
        assert_eq!(
            events,
            vec![EngineEvent::TaskCall {
                call_id: "t1".to_owned(),
                name: "finish".to_owned(),
                arguments: Some(String::new()),
            }]
        );
    }

    #[test]
    fn task_arguments_over_the_limit_are_given_as_none() {
        let mut session = fresh_session();
        session.incoming(&task_call_started("i1", "t1", "plan"));
        session.incoming(&arguments_delta("i1", &"a".repeat(MAX_ARGUMENTS)));
        // One more byte goes past the limit; later small pieces must not bring it back.
        session.incoming(&arguments_delta("i1", "b"));
        session.incoming(&arguments_delta("i1", "c"));
        let (_, events) = session.incoming(&arguments_done("i1"));
        assert_eq!(
            events,
            vec![EngineEvent::TaskCall {
                call_id: "t1".to_owned(),
                name: "plan".to_owned(),
                arguments: None
            }]
        );
    }

    #[test]
    fn task_arguments_of_exactly_the_limit_are_kept() {
        let mut session = fresh_session();
        session.incoming(&task_call_started("i1", "t1", "plan"));
        session.incoming(&arguments_delta("i1", &"a".repeat(MAX_ARGUMENTS)));
        let (_, events) = session.incoming(&arguments_done("i1"));
        assert!(matches!(
            events.as_slice(),
            [EngineEvent::TaskCall { arguments: Some(text), .. }] if text.len() == MAX_ARGUMENTS
        ));
    }

    #[test]
    fn the_result_of_a_task_call_is_sent_because_its_call_id_was_awaited() {
        let mut session = fresh_session();
        session.incoming(&task_call_started("i1", "t1", "plan"));
        session.incoming(&arguments_done("i1"));
        assert!(session.is_busy(), "the app owes an answer");
        let result = EngineInput::CallResult {
            call_id: "t1".to_owned(),
            report: "Planned: do step 1 now.".to_owned(),
            watch_frames: Vec::new(),
            picture: None,
            zoom: None,
            should_reply: true,
        };
        let messages = session.outgoing(result);
        assert_eq!(types(&messages), vec!["conversation.item.create", "response.create"]);
        assert_eq!(messages[0]["item"]["type"], "function_call_output");
        assert_eq!(messages[0]["item"]["call_id"], "t1");
    }

    #[test]
    fn the_result_of_a_task_call_that_never_arrived_is_dropped() {
        let mut session = fresh_session();
        let result = EngineInput::CallResult {
            call_id: "t1".to_owned(),
            report: "ok".to_owned(),
            watch_frames: Vec::new(),
            picture: None,
            zoom: None,
            should_reply: true,
        };
        assert!(session.outgoing(result).is_empty());
    }

    #[test]
    fn a_task_call_cut_off_by_the_end_of_the_reply_gives_no_abort() {
        let mut session = fresh_session();
        session.incoming(r#"{"type":"response.created"}"#);
        session.incoming(&task_call_started("i1", "t1", "plan"));
        session.incoming(&arguments_delta("i1", r#"{"goal":"g""#));
        let (_, events) = session.incoming(r#"{"type":"response.done","response":{"status":"cancelled"}}"#);
        assert_eq!(
            events,
            vec![EngineEvent::ResponseDone { status: "cancelled".to_owned(), is_followup_requested: false }]
        );
        // Its late end is ignored: the call is gone.
        let (_, events) = session.incoming(&arguments_done("i1"));
        assert!(events.is_empty());
        assert!(!session.is_busy());
    }

    #[test]
    fn an_act_call_cut_off_still_aborts_beside_a_task_call() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        session.incoming(CALL_STARTED);
        session.incoming(&task_call_started("i2", "t1", "step"));
        let (_, events) = session.incoming(r#"{"type":"response.done","response":{"status":"cancelled"}}"#);
        assert_eq!(
            events,
            vec![
                EngineEvent::CallAborted { call_id: "c1".to_owned() },
                EngineEvent::ResponseDone { status: "cancelled".to_owned(), is_followup_requested: false }
            ]
        );
    }

    #[test]
    fn act_and_task_calls_work_side_by_side() {
        let mut session = session();
        session.incoming(r#"{"type":"response.created"}"#);
        session.incoming(&task_call_started("i2", "t1", "step"));
        session.incoming(CALL_STARTED);
        session.incoming(&arguments_delta("i2", r#"{"number":1,"state":"done"}"#));
        let delta = r#"{"type":"response.function_call_arguments.delta","item_id":"i1","delta":"{\"commands\":\"click 1,2\\nstop\"}"}"#;
        let (_, events) = session.incoming(delta);
        assert_eq!(
            events,
            vec![
                EngineEvent::CommandLine { call_id: "c1".to_owned(), line: "click 1,2".to_owned() },
                EngineEvent::CommandLine { call_id: "c1".to_owned(), line: "stop".to_owned() },
            ]
        );
        let (_, events) = session.incoming(&arguments_done("i1"));
        assert_eq!(events, vec![EngineEvent::CallFinished { call_id: "c1".to_owned(), is_complete: true }]);
        let (_, events) = session.incoming(&arguments_done("i2"));
        assert_eq!(
            events,
            vec![EngineEvent::TaskCall {
                call_id: "t1".to_owned(),
                name: "step".to_owned(),
                arguments: Some(r#"{"number":1,"state":"done"}"#.to_owned()),
            }]
        );
    }

    #[test]
    fn an_unknown_tool_is_still_answered_as_unknown() {
        let mut session = fresh_session();
        session.incoming(&task_call_started("i1", "u1", "plans"));
        session.incoming(&arguments_delta("i1", "{}"));
        let (messages, events) = session.incoming(&arguments_done("i1"));
        assert!(events.is_empty());
        assert_eq!(types(&messages), vec!["conversation.item.create", "response.create"]);
        assert_eq!(messages[0]["item"]["output"], "Unknown tool.");
    }

    #[test]
    fn a_reminder_is_a_system_message_that_asks_for_a_reply_and_leaves_the_sound_unanswered() {
        let mut session = fresh_session();
        session.incoming(r#"{"type":"input_audio_buffer.speech_started"}"#);
        let messages = session.outgoing(EngineInput::Remind("carry on".to_owned()));
        assert_eq!(types(&messages), vec!["conversation.item.create", "response.create"]);
        assert_eq!(messages[0]["item"]["role"], "system");
        assert_eq!(messages[0]["item"]["content"][0]["text"], "carry on");
        assert!(session.is_sound_unanswered, "a reminder answers no sound the person made");
        // While a reply runs, the reminder's reply is owed, but not to the person.
        session.incoming(r#"{"type":"response.created"}"#);
        let messages = session.outgoing(EngineInput::Remind("again".to_owned()));
        assert_eq!(types(&messages), vec!["conversation.item.create"]);
        assert!(session.is_reply_owed && !session.is_reply_owed_to_person);
    }

    #[test]
    fn token_usage_is_reported_just_before_the_reply_is_done() {
        let mut session = fresh_session();
        let done = r#"{"type":"response.done","response":{"status":"completed","usage":{"input_tokens":120,"output_tokens":30}}}"#;
        let (_, events) = session.incoming(done);
        assert_eq!(
            events,
            vec![
                EngineEvent::Usage(protocol::Usage { input: 120, output: 30, ..protocol::Usage::default() }),
                EngineEvent::ResponseDone { status: "completed".to_owned(), is_followup_requested: false },
            ]
        );
    }

    #[test]
    fn no_usage_event_is_sent_when_the_reply_carries_none_or_part_of_it() {
        for done in [
            r#"{"type":"response.done","response":{"status":"completed"}}"#,
            r#"{"type":"response.done","response":{"status":"completed","usage":{"input_tokens":5}}}"#,
        ] {
            let mut session = fresh_session();
            let (_, events) = session.incoming(done);
            assert_eq!(
                events,
                vec![EngineEvent::ResponseDone {
                    status: "completed".to_owned(),
                    is_followup_requested: false
                }]
            );
        }
    }
}
