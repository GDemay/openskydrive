//! The engine: a realtime voice model that listens, looks at pictures of the screen, speaks,
//! and issues command-language lines.
//!
//! [`session::Session`] holds the protocol logic with no I/O, so it is tested directly.
//! [`realtime::run`] connects it to the OpenAI Realtime API over a WebSocket.

pub mod control_mode;
pub mod cost;
pub mod engine;
pub mod gemini;
pub mod instructions;
pub mod key_check;
pub mod language;
pub mod line_stream;
pub mod locate;
pub mod protocol;
pub mod provider;
pub mod realtime;
pub mod reply_mode;
pub mod session;
pub mod task;
pub mod task_desk;
pub mod task_hud;
pub mod tutor_mode;
pub mod update;
pub mod wake;
pub mod wake_cache;
pub mod wake_gate;

/// Samples per second of all audio exchanged with the engine: mono, signed 16-bit.
pub const SAMPLE_RATE: u32 = 24_000;

/// One low-detail intermediate picture captured during a `watch SECONDS` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchFrame {
    /// Encoded JPEG bytes.
    pub jpeg: Vec<u8>,
    /// Elapsed time since the watch started, in milliseconds.
    pub elapsed_ms: u64,
}

/// Something the app sends to the engine.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineInput {
    /// Microphone audio at [`SAMPLE_RATE`].
    Audio(Vec<i16>),
    /// A fresh picture of the screen, as JPEG bytes.
    Picture(Vec<u8>),
    /// The outcome of one batch of commands, with a picture taken afterwards.
    CallResult {
        /// The call this answers.
        call_id: String,
        /// What happened, in plain text for the model.
        report: String,
        /// Intermediate low-detail frames from a `watch` command, sent chronologically before
        /// `picture` and purged once the reply completes.
        watch_frames: Vec<WatchFrame>,
        /// The screen after the commands ran.
        picture: Option<Vec<u8>>,
        /// An enlarged picture of one area, when the batch asked for one.
        zoom: Option<Vec<u8>>,
        /// Whether the model should reply now. False when the person interrupted and is
        /// already speaking, so their words decide what happens next.
        should_reply: bool,
    },
    /// Typed text from the person, used instead of speech.
    Text(String),
    /// Background for the model, such as what was said before a reconnect. No reply is
    /// requested.
    Context(String),
    /// Stop whatever the model is currently saying or doing.
    Cancel,
    /// The person said something: ask the model to reply, also right after a
    /// [`EngineInput::Cancel`].
    Reply,
    /// Remove a piece of microphone audio from the conversation, because it was only noise.
    Discard(String),
    /// A reminder from the app about the running task, sent as a system message, with a
    /// reply asked for. Unlike [`EngineInput::Reply`] it does not answer any sound heard.
    Remind(String),
    /// News for the person about their task (stopped, paused), sent as a system message,
    /// with a reply asked for that survives the cancel of the reply it stopped: the
    /// person's own command is what it answers.
    Announce(String),
    /// Words the person said, given as text because they were heard before the microphone
    /// went to the model. No reply is requested: that comes when they stop speaking.
    Words(String),
    /// Forget microphone audio sent but not yet taken into the conversation, because the
    /// assistant went to sleep in the middle of it.
    ClearAudio,
    /// Gracefully end this session once idle so a fresh connection starts with updated
    /// settings (such as a new language).
    Renew,
}

/// Something the engine tells the app.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineEvent {
    /// The session is configured and ready for audio.
    Ready,
    /// Speech detection heard a sound. It may be the person speaking or just noise.
    SpeechStarted,
    /// The sound ended. No reply is started for it: the app asks with
    /// [`EngineInput::Reply`] or drops it with [`EngineInput::Discard`].
    SpeechStopped {
        /// The conversation item the sound was stored as.
        item_id: String,
    },
    /// Speech from the model at [`SAMPLE_RATE`].
    Audio(Vec<i16>),
    /// A piece of what the model is saying, as text.
    AssistantText(String),
    /// What the person said, as text.
    UserText {
        /// The conversation item the words belong to.
        item_id: String,
        /// The words; empty when nothing could be made out.
        text: String,
    },
    /// One complete command-language line, to execute now.
    CommandLine {
        /// The call the line belongs to.
        call_id: String,
        /// The line, without its line ending.
        line: String,
    },
    /// The model called `plan`, `step` or `finish`; answer with
    /// [`EngineInput::CallResult`].
    TaskCall {
        /// The call to answer.
        call_id: String,
        /// Which of the task functions.
        name: String,
        /// The call's JSON arguments, or `None` when they were longer than
        /// [`task_desk::MAX_ARGUMENTS`] bytes.
        arguments: Option<String>,
    },
    /// The model finished sending a batch of commands and is waiting for its result.
    CallFinished {
        /// The call that finished.
        call_id: String,
        /// False when the batch's text was cut off or malformed, so lines after the last
        /// [`EngineEvent::CommandLine`] were lost.
        is_complete: bool,
    },
    /// A batch was cut off before it was complete, because its reply was cancelled. No result
    /// is expected; held input should be released.
    CallAborted {
        /// The call that was cut off.
        call_id: String,
    },
    /// The model started a reply.
    ResponseStarted {
        /// True when the reply was requested before the person interrupted and is being
        /// cancelled straight away; whatever it still sends must be ignored.
        is_cancelled: bool,
    },
    /// The model finished a reply. `status` is `completed`, `cancelled`, `failed` or `incomplete`.
    ResponseDone {
        /// How the reply ended.
        status: String,
        /// True when another reply has already been requested, so the model is not idle.
        is_followup_requested: bool,
    },
    /// The service reported a problem. The session continues.
    Error(String),
    /// The model called a tool an added app offers (see `SessionSettings::tools`). Answer
    /// with [`EngineInput::CallResult`] for `call_id`.
    ToolCall {
        /// The call's id.
        call_id: String,
        /// The tool's name, as offered.
        name: String,
        /// Its arguments, a JSON text as the model wrote it.
        arguments: String,
    },
    /// The tokens a reply used, just before its [`EngineEvent::ResponseDone`].
    Usage(protocol::Usage),
    /// The tokens the transcription of the person's words used, just after their
    /// [`EngineEvent::UserText`].
    TranscriptionUsage(protocol::TranscriptionUsage),
}

/// Why a session ended abnormally.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// The API key contains characters that cannot be sent in a header.
    #[error("The API key is not valid for an HTTP header.")]
    InvalidKey,
    /// The connection could not be opened or broke.
    #[error("Connection to the realtime service failed: {0}")]
    Connection(String),
}
