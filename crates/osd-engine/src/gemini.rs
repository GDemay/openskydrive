//! The Gemini Live API (`BidiGenerateContent` v1beta) protocol, session state machine and
//! WebSocket driver.
//!
//! Pure protocol translation lives in [`GeminiSession`] and the message builders below with no
//! I/O, so every handshake, audio resample, screen frame, tool call, cancellation, usage report
//! and session-resumption path is tested hermetically.

use crate::instructions::TOOL_NAME;
use crate::protocol::{SessionSettings, ToolSpec, Usage, UsageDetails};
use crate::realtime::{ApiKey, SessionEnd};
use crate::reply_mode::{ReplyMode, SharedReplyMode};
use crate::task_desk::{self, FINISH_TOOL, MAX_ARGUMENTS, PLAN_TOOL, STEP_TOOL};
use crate::{EngineError, EngineEvent, EngineInput};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header::HeaderName;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

/// The Gemini Live WebSocket endpoint (`v1beta`).
pub const ENDPOINT: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

/// Header that carries the Gemini API key. Keeping it out of the URL prevents it from ever
/// appearing in proxy or connection error logs.
pub const API_KEY_HEADER: &str = "x-goog-api-key";

/// Native input audio rate for Gemini Live (`audio/pcm;rate=16000`). Output audio from Gemini
/// Live is already 24,000 Hz mono PCM16, matching [`crate::SAMPLE_RATE`].
pub const INPUT_SAMPLE_RATE: u32 = 16_000;

/// Longest arguments kept for an added tool's call; matches the OpenAI session limit.
const MAX_ADDED_ARGUMENTS: usize = 64 * 1024;

/// How long the service may take to connect and finish the setup handshake.
const SETUP_TIMEOUT: Duration = Duration::from_secs(15);
/// How long sending one message may wait before the connection is treated as stalled.
const SEND_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a courtesy close frame may wait before dropping the connection.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long past a planned time limit a busy session may run before renewing anyway.
const RENEWAL_GRACE: Duration = Duration::from_secs(4 * 60);

/// Exact 3:2 downsampler converting 24 kHz mono PCM16 into 16 kHz mono PCM16 with carry-over
/// across chunk boundaries.
#[derive(Debug, Default, Clone)]
pub struct PcmDownsampler {
    carry: [i16; 2],
    carry_len: usize,
}

impl PcmDownsampler {
    /// Downsamples `input` (24 kHz PCM16) into 16 kHz PCM16.
    pub fn process(&mut self, input: &[i16]) -> Vec<i16> {
        let total = self.carry_len + input.len();
        let groups = total / 3;
        let mut out = Vec::with_capacity(groups * 2);
        let sample_at = |index: usize| -> i16 {
            if index < self.carry_len { self.carry[index] } else { input[index - self.carry_len] }
        };
        for group in 0..groups {
            let base = group * 3;
            let s0 = sample_at(base);
            let s1 = i32::from(sample_at(base + 1));
            let s2 = i32::from(sample_at(base + 2));
            out.push(s0);
            // Exact midpoint between samples 1 and 2 (t = 1.5), rounded toward zero.
            out.push(((s1 + s2) / 2) as i16);
        }
        let consumed = groups * 3;
        let rem = total - consumed;
        let mut next_carry = [0_i16; 2];
        for (i, slot) in next_carry.iter_mut().enumerate().take(rem) {
            *slot = sample_at(consumed + i);
        }
        self.carry = next_carry;
        self.carry_len = rem;
        out
    }

    /// Drops buffered partial-group samples when an audio stream ends.
    pub fn reset(&mut self) {
        self.carry = [0; 2];
        self.carry_len = 0;
    }
}

/// Validates a Gemini model name (such as `gemini-4-live` or `models/gemini-4-live`) and
/// returns its canonical resource name `models/{model}`.
///
/// # Errors
/// Returns [`EngineError::Connection`] when the model name is empty or contains unexpected
/// characters.
pub fn normalize_model_name(model: &str) -> Result<String, EngineError> {
    let bare = model.strip_prefix("models/").unwrap_or(model);
    if bare.is_empty() || !bare.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')) {
        return Err(EngineError::Connection("the model name has unexpected characters".to_owned()));
    }
    Ok(format!("models/{bare}"))
}

/// Strips JSON Schema fields that Gemini `FunctionDeclaration` schemas do not accept
/// (`additionalProperties`) while keeping all types, properties, enums, items, bounds and
/// descriptions intact.
pub fn sanitize_schema(value: &Value) -> Value {
    match value {
        Value::Object(entries) => {
            let mut clean = Map::new();
            for (key, item) in entries {
                if key == "additionalProperties" {
                    continue;
                }
                clean.insert(key.clone(), sanitize_schema(item));
            }
            Value::Object(clean)
        }
        Value::Array(items) => Value::Array(items.iter().map(sanitize_schema).collect()),
        other => other.clone(),
    }
}

/// Builds the initial `setup` message (`BidiGenerateContentSetup`) for a Gemini Live session.
pub fn setup_message(
    model_resource: &str,
    settings: &SessionSettings,
    reply_mode: ReplyMode,
    resumption_handle: Option<&str>,
) -> Value {
    let mut declarations = vec![
        function_declaration(
            TOOL_NAME,
            "Use the mouse and keyboard and draw on the user's screen. \
             One command per line; lines run in order as they arrive.",
            json!({
                "type": "object",
                "properties": {
                    "commands": { "type": "string", "description": "Command lines separated by newlines." },
                },
                "required": ["commands"],
            }),
        ),
        function_declaration(
            PLAN_TOOL,
            "Start a task of more than one step: the goal and the steps in order. Replaces any \
             task already running. For a task that repeats, give `until`, and optionally \
             `every_seconds` and `rounds`.",
            json!({
                "type": "object",
                "properties": {
                    "goal": { "type": "string", "description": "What the person asked for, in a few words." },
                    "steps": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "maxItems": crate::task::MAX_STEPS,
                        "description": "Short steps, in order.",
                    },
                    "until": { "type": "string", "description": "For a repeating task: the condition that ends it." },
                    "every_seconds": { "type": "integer", "minimum": 1, "description": "For a repeating task: the wait between rounds." },
                    "rounds": { "type": "integer", "minimum": 1, "description": "For a repeating task: the most rounds." },
                },
                "required": ["goal", "steps"],
            }),
        ),
        function_declaration(
            STEP_TOOL,
            "Record how a step of the task went, after checking the result.",
            json!({
                "type": "object",
                "properties": {
                    "number": { "type": "integer", "minimum": 1, "description": "The step's number, from 1." },
                    "state": { "type": "string", "enum": ["doing", "done", "failed", "skipped"] },
                    "note": { "type": "string", "description": "Optional: what was found or what went wrong, briefly." },
                },
                "required": ["number", "state"],
            }),
        ),
        function_declaration(
            FINISH_TOOL,
            "End the task once its goal is reached, or when it cannot be reached.",
            json!({
                "type": "object",
                "properties": {
                    "summary": { "type": "string", "description": "The result, in a few words." },
                },
                "required": ["summary"],
            }),
        ),
    ];
    declarations.extend(settings.tools.iter().map(|tool: &ToolSpec| {
        function_declaration(&tool.name, &tool.description, sanitize_schema(&tool.parameters))
    }));

    let is_text = settings.is_text_only || reply_mode == ReplyMode::Text;
    let mut generation_config = Map::new();
    generation_config
        .insert("responseModalities".to_owned(), json!([if is_text { "TEXT" } else { "AUDIO" }]));
    generation_config.insert("maxOutputTokens".to_owned(), json!(crate::protocol::MAX_OUTPUT_TOKENS));
    generation_config.insert("thinkingConfig".to_owned(), json!({ "thinkingLevel": "MINIMAL" }));
    if !is_text && !settings.voice.trim().is_empty() {
        let mut speech = Map::new();
        speech.insert(
            "voiceConfig".to_owned(),
            json!({
                "prebuiltVoiceConfig": {
                    "voiceName": settings.voice.trim(),
                }
            }),
        );
        if let Some(code) = settings.language.bcp47() {
            speech.insert("languageCode".to_owned(), json!(code));
        }
        generation_config.insert("speechConfig".to_owned(), Value::Object(speech));
    }

    let session_resumption = match resumption_handle {
        Some(handle) if !handle.is_empty() => json!({ "handle": handle }),
        _ => json!({}),
    };

    json!({
        "setup": {
            "model": model_resource,
            "generationConfig": Value::Object(generation_config),
            "systemInstruction": {
                "parts": [{ "text": settings.instructions }],
            },
            "tools": [{ "functionDeclarations": declarations }],
            "inputAudioTranscription": {},
            "outputAudioTranscription": {},
            "contextWindowCompression": { "slidingWindow": {} },
            "sessionResumption": session_resumption,
        }
    })
}

fn function_declaration(name: &str, description: &str, parameters: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "parameters": parameters,
    })
}

/// Encodes 16 kHz mono PCM16 audio as a `realtimeInput.audio` message.
pub fn audio_input(samples_16k: &[i16]) -> Value {
    let bytes: Vec<u8> = samples_16k.iter().flat_map(|sample| sample.to_le_bytes()).collect();
    json!({
        "realtimeInput": {
            "audio": {
                "mimeType": format!("audio/pcm;rate={INPUT_SAMPLE_RATE}"),
                "data": STANDARD.encode(bytes),
            }
        }
    })
}

/// Signals that the microphone stream paused or ended.
pub fn audio_stream_end() -> Value {
    json!({ "realtimeInput": { "audioStreamEnd": true } })
}

/// Encodes a JPEG picture of the screen as a `realtimeInput.video` message.
pub fn video_input(jpeg: &[u8]) -> Value {
    json!({
        "realtimeInput": {
            "video": {
                "mimeType": "image/jpeg",
                "data": STANDARD.encode(jpeg),
            }
        }
    })
}

/// Encodes a low-resolution JPEG watch frame as a `realtimeInput.video` message.
pub fn low_res_video_input(jpeg: &[u8]) -> Value {
    json!({
        "realtimeInput": {
            "video": {
                "mimeType": "image/jpeg",
                "data": STANDARD.encode(jpeg),
            },
            "mediaResolution": "MEDIA_RESOLUTION_LOW",
        }
    })
}

/// Sends a user text turn (`turn_complete = true` starts a response; `false` injects context).
pub fn client_text(text: &str, turn_complete: bool) -> Value {
    json!({
        "clientContent": {
            "turns": [{
                "role": "user",
                "parts": [{ "text": text }],
            }],
            "turnComplete": turn_complete,
        }
    })
}

/// Sends a function response matching a prior Gemini `toolCall`.
pub fn tool_response(call_id: &str, name: &str, report: &str) -> Value {
    json!({
        "toolResponse": {
            "functionResponses": [{
                "id": call_id,
                "name": name,
                "response": { "result": report },
            }]
        }
    })
}

/// Protocol state machine for one Gemini Live WebSocket connection.
#[derive(Debug)]
pub struct GeminiSession {
    model_resource: String,
    settings: SessionSettings,
    reply_mode: SharedReplyMode,
    downsampler: PcmDownsampler,
    /// Pending tool calls: `call_id -> tool_name` (Gemini requires both in `toolResponse`).
    awaiting_results: HashMap<String, String>,
    is_response_active: bool,
    is_speech_active: bool,
    input_transcript: String,
    speech_seq: u64,
    resumption_handle: Option<String>,
    go_away_received: bool,
}

impl GeminiSession {
    /// Creates state for one Gemini Live connection.
    pub fn new(
        model_resource: String,
        settings: SessionSettings,
        reply_mode: SharedReplyMode,
        resumption_handle: Option<String>,
    ) -> Self {
        Self {
            model_resource,
            settings,
            reply_mode,
            downsampler: PcmDownsampler::default(),
            awaiting_results: HashMap::new(),
            is_response_active: false,
            is_speech_active: false,
            input_transcript: String::new(),
            speech_seq: 0,
            resumption_handle,
            go_away_received: false,
        }
    }

    /// The setup message that must be sent immediately after the WebSocket opens.
    pub fn setup(&self) -> Value {
        setup_message(
            &self.model_resource,
            &self.settings,
            self.reply_mode.get(),
            self.resumption_handle.as_deref(),
        )
    }

    /// True while the model is replying, the user is speaking, or tool results are pending.
    pub fn is_busy(&self) -> bool {
        self.is_response_active || self.is_speech_active || !self.awaiting_results.is_empty()
    }

    /// True once the server sent `goAway`, asking the client to reconnect soon.
    pub fn is_go_away(&self) -> bool {
        self.go_away_received
    }

    /// Latest session resumption handle reported by the server, if any.
    pub fn resumption_handle(&self) -> Option<&str> {
        self.resumption_handle.as_deref()
    }

    /// Translates one [`EngineInput`] from the app into zero or more Gemini Live messages.
    pub fn outgoing(&mut self, input: EngineInput) -> Vec<Value> {
        match input {
            EngineInput::Audio(samples) => {
                let resampled = self.downsampler.process(&samples);
                if resampled.is_empty() { Vec::new() } else { vec![audio_input(&resampled)] }
            }
            EngineInput::Picture(jpeg) => vec![video_input(&jpeg)],
            EngineInput::CallResult { call_id, report, watch_frames, picture, zoom, should_reply: _ } => {
                let Some(tool_name) = self.awaiting_results.remove(&call_id) else {
                    return Vec::new();
                };
                let mut messages = Vec::new();
                for frame in watch_frames {
                    messages.push(client_text(
                        &format!("Watch frame at {:.1}s:", frame.elapsed_ms as f64 / 1000.0),
                        false,
                    ));
                    messages.push(low_res_video_input(&frame.jpeg));
                }
                for jpeg in [picture, zoom].into_iter().flatten() {
                    messages.push(video_input(&jpeg));
                }
                messages.push(tool_response(&call_id, &tool_name, &report));
                messages
            }
            EngineInput::Text(text) | EngineInput::Remind(text) | EngineInput::Announce(text) => {
                vec![client_text(&text, true)]
            }
            EngineInput::Context(text) | EngineInput::Words(text) => {
                vec![client_text(&text, false)]
            }
            EngineInput::ClearAudio => {
                self.downsampler.reset();
                self.is_speech_active = false;
                self.input_transcript.clear();
                vec![audio_stream_end()]
            }
            EngineInput::Cancel => {
                self.is_response_active = false;
                Vec::new()
            }
            // Gemini Live uses native VAD and automatic turn completion for voice.
            EngineInput::Reply | EngineInput::Discard(_) | EngineInput::Renew => Vec::new(),
        }
    }

    /// Translates one JSON message from Gemini Live into outgoing replies (for unknown/oversized
    /// tools) and [`EngineEvent`]s for the app.
    pub fn incoming(&mut self, text: &str) -> (Vec<Value>, Vec<EngineEvent>) {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return (Vec::new(), Vec::new());
        };
        let mut outgoing = Vec::new();
        let mut events = Vec::new();

        if value.get("setupComplete").is_some() {
            events.push(EngineEvent::Ready);
        }

        if let Some(update) = value.get("sessionResumptionUpdate") {
            let is_resumable = update.get("resumable").and_then(Value::as_bool).unwrap_or(true);
            if is_resumable
                && let Some(handle) = update.get("newHandle").and_then(Value::as_str)
                && !handle.is_empty()
            {
                self.resumption_handle = Some(handle.to_owned());
            }
        }

        if value.get("goAway").is_some() {
            self.go_away_received = true;
        }

        if let Some(activity) = value.pointer("/voiceActivity/voiceActivityType").and_then(Value::as_str) {
            match activity {
                "ACTIVITY_START" => {
                    self.is_speech_active = true;
                    self.input_transcript.clear();
                    events.push(EngineEvent::SpeechStarted);
                }
                "ACTIVITY_END" => {
                    self.is_speech_active = false;
                    let item_id = self.next_speech_item_id();
                    events.push(EngineEvent::SpeechStopped { item_id: item_id.clone() });
                    self.flush_input_transcript(&item_id, &mut events);
                }
                _ => {}
            }
        }

        if let Some(usage) = value.get("usageMetadata").and_then(parse_usage_metadata) {
            events.push(EngineEvent::Usage(usage));
        }

        if let Some(server_content) = value.get("serverContent") {
            self.handle_server_content(server_content, &mut events);
        }

        if let Some(tool_call) = value.get("toolCall") {
            self.handle_tool_call(tool_call, &mut outgoing, &mut events);
        }

        if let Some(ids) = value.pointer("/toolCallCancellation/ids").and_then(Value::as_array) {
            for id in ids.iter().filter_map(Value::as_str) {
                self.awaiting_results.remove(id);
                events.push(EngineEvent::CallAborted { call_id: id.to_owned() });
            }
        }

        if let Some(error) = value.get("error") {
            let message = error.get("message").and_then(Value::as_str).unwrap_or("unknown error").to_owned();
            let text = match error.get("status").and_then(Value::as_str) {
                Some(status) => format!("{status}: {message}"),
                None => message,
            };
            events.push(EngineEvent::Error(text));
        }

        (outgoing, events)
    }

    fn handle_server_content(&mut self, content: &Value, events: &mut Vec<EngineEvent>) {
        if let Some(text) = content.pointer("/inputTranscription/text").and_then(Value::as_str)
            && !text.is_empty()
        {
            self.input_transcript.push_str(text);
        }

        if let Some(parts) = content.pointer("/modelTurn/parts").and_then(Value::as_array) {
            for part in parts {
                if let Some(inline) = part.get("inlineData") {
                    let mime = inline.get("mimeType").and_then(Value::as_str).unwrap_or_default();
                    if mime.starts_with("audio/pcm")
                        && let Some(data) = inline.get("data").and_then(Value::as_str)
                        && let Some(samples) = decode_audio(data)
                    {
                        self.ensure_response_started(events);
                        events.push(EngineEvent::Audio(samples));
                    }
                }
                let is_thought = part.get("thought").and_then(Value::as_bool).unwrap_or(false);
                if !is_thought
                    && let Some(text) = part.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    self.ensure_response_started(events);
                    events.push(EngineEvent::AssistantText(text.to_owned()));
                }
            }
        }

        if let Some(text) = content.pointer("/outputTranscription/text").and_then(Value::as_str)
            && !text.is_empty()
        {
            self.ensure_response_started(events);
            events.push(EngineEvent::AssistantText(text.to_owned()));
        }

        let is_interrupted = content.get("interrupted").and_then(Value::as_bool).unwrap_or(false);
        let is_turn_complete = content.get("turnComplete").and_then(Value::as_bool).unwrap_or(false);

        if is_interrupted {
            self.is_response_active = false;
            events.push(EngineEvent::ResponseDone {
                status: "cancelled".to_owned(),
                is_followup_requested: false,
            });
        } else if is_turn_complete {
            if !self.input_transcript.trim().is_empty() {
                let item_id = self.next_speech_item_id();
                self.flush_input_transcript(&item_id, events);
            }
            if self.is_response_active {
                self.is_response_active = false;
                events.push(EngineEvent::ResponseDone {
                    status: "completed".to_owned(),
                    is_followup_requested: false,
                });
            }
        }
    }

    fn handle_tool_call(
        &mut self,
        tool_call: &Value,
        outgoing: &mut Vec<Value>,
        events: &mut Vec<EngineEvent>,
    ) {
        let Some(calls) = tool_call.get("functionCalls").and_then(Value::as_array) else {
            return;
        };
        self.ensure_response_started(events);
        for call in calls {
            let Some(call_id) = call.get("id").and_then(Value::as_str) else { continue };
            let Some(name) = call.get("name").and_then(Value::as_str) else { continue };
            let args = call.get("args").cloned().unwrap_or_else(|| json!({}));

            if name == TOOL_NAME {
                let commands = args.get("commands").and_then(Value::as_str).unwrap_or_default();
                self.awaiting_results.insert(call_id.to_owned(), name.to_owned());
                for line in commands.lines() {
                    let trimmed = line.trim_end_matches('\r');
                    if !trimmed.is_empty() {
                        events.push(EngineEvent::CommandLine {
                            call_id: call_id.to_owned(),
                            line: trimmed.to_owned(),
                        });
                    }
                }
                events.push(EngineEvent::CallFinished { call_id: call_id.to_owned(), is_complete: true });
            } else if task_desk::is_task_tool(name) {
                let serialized = args.to_string();
                let arguments = (serialized.len() <= MAX_ARGUMENTS).then_some(serialized);
                self.awaiting_results.insert(call_id.to_owned(), name.to_owned());
                events.push(EngineEvent::TaskCall {
                    call_id: call_id.to_owned(),
                    name: name.to_owned(),
                    arguments,
                });
            } else if self.settings.tools.iter().any(|tool| tool.name == name) {
                let serialized = args.to_string();
                if serialized.len() > MAX_ADDED_ARGUMENTS {
                    outgoing.push(tool_response(call_id, name, "The arguments were too long."));
                } else {
                    self.awaiting_results.insert(call_id.to_owned(), name.to_owned());
                    events.push(EngineEvent::ToolCall {
                        call_id: call_id.to_owned(),
                        name: name.to_owned(),
                        arguments: serialized,
                    });
                }
            } else {
                outgoing.push(tool_response(call_id, name, "Unknown tool."));
            }
        }
    }

    fn ensure_response_started(&mut self, events: &mut Vec<EngineEvent>) {
        if !self.is_response_active {
            self.is_response_active = true;
            events.push(EngineEvent::ResponseStarted { is_cancelled: false });
        }
    }

    fn next_speech_item_id(&mut self) -> String {
        self.speech_seq += 1;
        format!("gemini_speech_{}", self.speech_seq)
    }

    fn flush_input_transcript(&mut self, item_id: &str, events: &mut Vec<EngineEvent>) {
        let text = std::mem::take(&mut self.input_transcript);
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            events.push(EngineEvent::UserText { item_id: item_id.to_owned(), text: trimmed.to_owned() });
        }
    }
}

/// Parses Gemini `usageMetadata` into OpenSkyDrive's provider-agnostic [`Usage`].
pub fn parse_usage_metadata(metadata: &Value) -> Option<Usage> {
    let input = metadata.get("promptTokenCount").and_then(Value::as_u64)?;
    let output = metadata
        .get("responseTokenCount")
        .or_else(|| metadata.get("candidatesTokenCount"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut details = UsageDetails::default();
    let count_modality = |array: Option<&Vec<Value>>, target: &str| -> u64 {
        array
            .into_iter()
            .flatten()
            .filter(|entry| entry.get("modality").and_then(Value::as_str) == Some(target))
            .filter_map(|entry| entry.get("tokenCount").and_then(Value::as_u64))
            .sum()
    };
    let prompt_details = metadata.get("promptTokensDetails").and_then(Value::as_array);
    let cache_details = metadata.get("cacheTokensDetails").and_then(Value::as_array);
    let response_details = metadata.get("responseTokensDetails").and_then(Value::as_array);
    details.text_in = count_modality(prompt_details, "TEXT");
    details.audio_in = count_modality(prompt_details, "AUDIO");
    details.image_in = count_modality(prompt_details, "IMAGE");
    details.cached_text_in = count_modality(cache_details, "TEXT");
    details.cached_audio_in = count_modality(cache_details, "AUDIO");
    details.cached_image_in = count_modality(cache_details, "IMAGE");
    details.text_out = count_modality(response_details, "TEXT");
    details.audio_out = count_modality(response_details, "AUDIO");
    // When modality details are omitted, attribute input/output tokens to text so the meter
    // can still price the turn consistently.
    if details == UsageDetails::default() && (input > 0 || output > 0) {
        details.text_in = input;
        details.cached_text_in = metadata.get("cachedContentTokenCount").and_then(Value::as_u64).unwrap_or(0);
        details.text_out = output;
    }
    Some(Usage { input, output, details })
}

fn decode_audio(encoded: &str) -> Option<Vec<i16>> {
    let bytes = STANDARD.decode(encoded).ok()?;
    Some(bytes.as_chunks::<2>().0.iter().map(|pair| i16::from_le_bytes(*pair)).collect())
}

/// Configuration for a Gemini Live session.
#[derive(Debug, Clone)]
pub struct GeminiConfig {
    /// The Gemini API key.
    pub api_key: ApiKey,
    /// Model name, such as `gemini-4-live`.
    pub model: String,
    /// Instructions, voice, tools and modality.
    pub settings: SessionSettings,
    /// Optional planned session length before graceful renewal.
    pub max_session: Option<Duration>,
    /// Optional endpoint override (defaults to [`ENDPOINT`]; used in hermetic loopback tests).
    pub endpoint: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct Timeouts {
    ready: Duration,
    send: Duration,
    close: Duration,
}

/// Opens a WebSocket to the Gemini Live API and drives one session to completion.
///
/// # Errors
/// Returns an error when the model name or API key is invalid, the connection cannot be opened,
/// setup does not complete in time, or the socket fails.
pub async fn run_session(
    config: GeminiConfig,
    reply_mode: SharedReplyMode,
    inputs: &mut UnboundedReceiver<EngineInput>,
    on_event: &mut (dyn FnMut(EngineEvent) -> bool + Send),
) -> Result<SessionEnd, EngineError> {
    let model_resource = normalize_model_name(&config.model)?;
    let endpoint = config.endpoint.as_deref().unwrap_or(ENDPOINT);
    let mut request =
        endpoint.into_client_request().map_err(|error| EngineError::Connection(error.to_string()))?;
    let mut key_header =
        HeaderValue::from_str(config.api_key.expose()).map_err(|_| EngineError::InvalidKey)?;
    key_header.set_sensitive(true);
    request.headers_mut().insert(HeaderName::from_static(API_KEY_HEADER), key_header);

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let (socket, _) = tokio::time::timeout(SETUP_TIMEOUT, tokio_tungstenite::connect_async(request))
        .await
        .map_err(|_| EngineError::Connection("the service did not answer in time".to_owned()))?
        .map_err(|error| EngineError::Connection(error.to_string()))?;

    let session = GeminiSession::new(model_resource, config.settings, reply_mode, None);
    drive_session(
        socket,
        session,
        config.max_session,
        Timeouts { ready: SETUP_TIMEOUT, send: SEND_TIMEOUT, close: CLOSE_TIMEOUT },
        inputs,
        on_event,
    )
    .await
}

async fn drive_session<S>(
    socket: S,
    mut session: GeminiSession,
    max_session: Option<Duration>,
    timeouts: Timeouts,
    inputs: &mut UnboundedReceiver<EngineInput>,
    on_event: &mut (dyn FnMut(EngineEvent) -> bool + Send),
) -> Result<SessionEnd, EngineError>
where
    S: Sink<Message, Error = WsError> + Stream<Item = Result<Message, WsError>> + Unpin,
{
    let (mut writer, mut reader) = socket.split();
    // Gemini Live requires the client to send `setup` as the very first message.
    let setup = session.setup();
    tokio::time::timeout(timeouts.send, writer.send(Message::Text(setup.to_string().into())))
        .await
        .map_err(|_| EngineError::Connection("the service did not accept a message in time".to_owned()))?
        .map_err(|error| EngineError::Connection(error.to_string()))?;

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
                            return Ok(SessionEnd::InputsClosed);
                        }
                    }
                    outgoing
                }
                // Gemini Live servers may send UTF-8 JSON payloads inside binary WebSocket frames.
                Some(Ok(Message::Binary(bytes))) => {
                    let Ok(text) = std::str::from_utf8(&bytes) else {
                        continue;
                    };
                    let (outgoing, new_events) = session.incoming(text);
                    for event in new_events {
                        is_ready |= matches!(event, EngineEvent::Ready);
                        if !on_event(event) {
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
        if is_manual_renewal && is_ready && !session.is_busy() {
            break SessionEnd::Renewed;
        }
        if (is_renewal_due || session.is_go_away()) && is_ready && !session.is_busy() {
            break SessionEnd::TimeLimit;
        }
    };
    let _ = tokio::time::timeout(timeouts.close, writer.close()).await;
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};

    fn settings() -> SessionSettings {
        SessionSettings {
            instructions: "You are OpenSkyDrive.".to_owned(),
            voice: "Puck".to_owned(),
            language: crate::language::Language::English,
            tools: vec![ToolSpec {
                name: "reply_mode".to_owned(),
                description: "Switch reply mode.".to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": { "mode": { "type": "string", "enum": ["voice", "text"] } },
                    "required": ["mode"],
                    "additionalProperties": false,
                }),
            }],
            is_text_only: false,
        }
    }

    #[test]
    fn setup_message_includes_language_code_when_specified_and_omits_for_auto() {
        let mut french = settings();
        french.language = crate::language::Language::French;
        let msg = setup_message("gemini-4-live", &french, ReplyMode::Voice, None);
        assert_eq!(msg["setup"]["generationConfig"]["speechConfig"]["languageCode"], "fr-FR");

        let mut auto = settings();
        auto.language = crate::language::Language::Auto;
        let msg = setup_message("gemini-4-live", &auto, ReplyMode::Voice, None);
        assert!(msg["setup"]["generationConfig"]["speechConfig"].get("languageCode").is_none());
    }

    #[test]
    fn downsampler_converts_24khz_to_16khz_across_chunk_boundaries() {
        let mut ds = PcmDownsampler::default();
        // 6 samples at 24 kHz -> 4 samples at 16 kHz.
        assert_eq!(ds.process(&[100, 200, 400, 500, 600, 800]), vec![100, 300, 500, 700]);

        // Same 6 samples split awkwardly as 2 + 2 + 2 must yield the exact same output.
        let mut split = PcmDownsampler::default();
        let mut out = Vec::new();
        out.extend(split.process(&[100, 200]));
        out.extend(split.process(&[400, 500]));
        out.extend(split.process(&[600, 800]));
        assert_eq!(out, vec![100, 300, 500, 700]);

        // Constant DC signal survives unchanged at exact 2:3 sample count.
        let mut dc = PcmDownsampler::default();
        let out_dc = dc.process(&vec![12_345; 24_000]);
        assert_eq!(out_dc.len(), 16_000);
        assert!(out_dc.iter().all(|&s| s == 12_345));
    }

    #[test]
    fn normalize_model_name_adds_prefix_and_rejects_bad_characters() {
        assert_eq!(normalize_model_name("gemini-4-live").ok(), Some("models/gemini-4-live".to_owned()));
        assert_eq!(
            normalize_model_name("models/gemini-4-live").ok(),
            Some("models/gemini-4-live".to_owned())
        );
        for bad in ["", "models/", "gemini live", "gemini?key=1", "gemini/../../x"] {
            assert!(normalize_model_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn setup_message_declares_tools_without_additional_properties() {
        let msg = setup_message("models/gemini-4-live", &settings(), ReplyMode::Voice, Some("h-123"));
        assert_eq!(msg["setup"]["model"], "models/gemini-4-live");
        assert_eq!(msg["setup"]["generationConfig"]["responseModalities"], json!(["AUDIO"]));
        assert_eq!(
            msg["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"],
            "Puck"
        );
        assert_eq!(msg["setup"]["sessionResumption"]["handle"], "h-123");
        let decls = msg["setup"]["tools"][0]["functionDeclarations"].as_array().expect("declarations");
        let names: Vec<&str> = decls.iter().filter_map(|d| d["name"].as_str()).collect();
        assert_eq!(names, vec!["act", "plan", "step", "finish", "reply_mode"]);
        for decl in decls {
            assert!(
                decl["parameters"].get("additionalProperties").is_none(),
                "{} still had additionalProperties",
                decl["name"]
            );
        }
    }

    #[test]
    fn session_handles_setup_audio_tool_calls_and_cancellations() {
        let mut session = GeminiSession::new(
            "models/gemini-4-live".to_owned(),
            settings(),
            SharedReplyMode::default(),
            None,
        );
        let (_, events) = session.incoming(r#"{"setupComplete":{}}"#);
        assert_eq!(events, vec![EngineEvent::Ready]);

        // Audio out + transcript + tool call for `act`.
        let audio_b64 =
            STANDARD.encode([1_i16, -2_i16].iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>());
        let server_msg = json!({
            "serverContent": {
                "modelTurn": {
                    "parts": [{
                        "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": audio_b64 }
                    }]
                },
                "outputTranscription": { "text": "Opening Safari." }
            },
            "toolCall": {
                "functionCalls": [{
                    "id": "call-1",
                    "name": "act",
                    "args": { "commands": "open Safari\nsleep 200" }
                }]
            }
        });
        let (out, events) = session.incoming(&server_msg.to_string());
        assert!(out.is_empty());
        assert_eq!(
            events,
            vec![
                EngineEvent::ResponseStarted { is_cancelled: false },
                EngineEvent::Audio(vec![1, -2]),
                EngineEvent::AssistantText("Opening Safari.".to_owned()),
                EngineEvent::CommandLine { call_id: "call-1".to_owned(), line: "open Safari".to_owned() },
                EngineEvent::CommandLine { call_id: "call-1".to_owned(), line: "sleep 200".to_owned() },
                EngineEvent::CallFinished { call_id: "call-1".to_owned(), is_complete: true },
            ]
        );
        assert!(session.is_busy());

        // Returning the call result sends watch frames (low res), full picture, and toolResponse.
        let sent = session.outgoing(EngineInput::CallResult {
            call_id: "call-1".to_owned(),
            report: "Opened Safari.".to_owned(),
            watch_frames: vec![crate::WatchFrame { jpeg: vec![0xFF, 0xD9], elapsed_ms: 1000 }],
            picture: Some(vec![0xFF, 0xD8]),
            zoom: None,
            should_reply: true,
        });
        assert_eq!(sent.len(), 4);
        assert_eq!(sent[0]["clientContent"]["turns"][0]["parts"][0]["text"], "Watch frame at 1.0s:");
        assert_eq!(sent[1]["realtimeInput"]["mediaResolution"], "MEDIA_RESOLUTION_LOW");
        assert_eq!(sent[2]["realtimeInput"]["video"]["mimeType"], "image/jpeg");
        assert_eq!(sent[3]["toolResponse"]["functionResponses"][0]["id"], "call-1");
        assert_eq!(sent[3]["toolResponse"]["functionResponses"][0]["name"], "act");
        assert_eq!(sent[3]["toolResponse"]["functionResponses"][0]["response"]["result"], "Opened Safari.");

        // Stale call results are ignored cleanly.
        assert!(
            session
                .outgoing(EngineInput::CallResult {
                    call_id: "call-1".to_owned(),
                    report: "dup".to_owned(),
                    watch_frames: Vec::new(),
                    picture: None,
                    zoom: None,
                    should_reply: true,
                })
                .is_empty()
        );

        // Turn completes and session is idle.
        let (_, events) = session.incoming(r#"{"serverContent":{"turnComplete":true}}"#);
        assert_eq!(
            events,
            vec![EngineEvent::ResponseDone { status: "completed".to_owned(), is_followup_requested: false }]
        );
        assert!(!session.is_busy());
    }

    #[test]
    fn unknown_tool_is_answered_immediately_and_cancellations_abort() {
        let mut session = GeminiSession::new(
            "models/gemini-4-live".to_owned(),
            settings(),
            SharedReplyMode::default(),
            None,
        );
        let msg = json!({
            "toolCall": {
                "functionCalls": [
                    { "id": "u1", "name": "nonexistent", "args": {} },
                    { "id": "t1", "name": "reply_mode", "args": { "mode": "text" } }
                ]
            }
        });
        let (out, events) = session.incoming(&msg.to_string());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["toolResponse"]["functionResponses"][0]["response"]["result"], "Unknown tool.");
        assert!(events.iter().any(|e| matches!(e, EngineEvent::ToolCall { call_id, name, .. } if call_id == "t1" && name == "reply_mode")));

        let (_, cancel_events) = session.incoming(r#"{"toolCallCancellation":{"ids":["t1"]}}"#);
        assert_eq!(cancel_events, vec![EngineEvent::CallAborted { call_id: "t1".to_owned() }]);
        assert!(!session.awaiting_results.contains_key("t1"));
    }

    #[test]
    fn usage_metadata_splits_by_modality_and_handles_go_away_resumption() {
        let mut session = GeminiSession::new(
            "models/gemini-4-live".to_owned(),
            settings(),
            SharedReplyMode::default(),
            None,
        );
        let msg = json!({
            "sessionResumptionUpdate": { "newHandle": "resume-tok-42", "resumable": true },
            "goAway": { "timeLeft": "30s" },
            "usageMetadata": {
                "promptTokenCount": 500,
                "responseTokenCount": 120,
                "promptTokensDetails": [
                    { "modality": "TEXT", "tokenCount": 200 },
                    { "modality": "AUDIO", "tokenCount": 100 },
                    { "modality": "IMAGE", "tokenCount": 200 }
                ],
                "cacheTokensDetails": [
                    { "modality": "TEXT", "tokenCount": 150 }
                ],
                "responseTokensDetails": [
                    { "modality": "TEXT", "tokenCount": 20 },
                    { "modality": "AUDIO", "tokenCount": 100 }
                ]
            }
        });
        let (_, events) = session.incoming(&msg.to_string());
        assert_eq!(session.resumption_handle(), Some("resume-tok-42"));
        assert!(session.is_go_away());
        assert_eq!(
            events,
            vec![EngineEvent::Usage(Usage {
                input: 500,
                output: 120,
                details: UsageDetails {
                    text_in: 200,
                    cached_text_in: 150,
                    audio_in: 100,
                    cached_audio_in: 0,
                    image_in: 200,
                    cached_image_in: 0,
                    text_out: 20,
                    audio_out: 100,
                },
            })]
        );
    }

    struct FakeSocket {
        incoming: VecDeque<Result<Message, WsError>>,
        sent: Arc<Mutex<Vec<Message>>>,
    }

    impl FakeSocket {
        fn new(incoming: Vec<Message>) -> (Self, Arc<Mutex<Vec<Message>>>) {
            let sent = Arc::new(Mutex::new(Vec::new()));
            (Self { incoming: incoming.into_iter().map(Ok).collect(), sent: Arc::clone(&sent) }, sent)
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
            Poll::Ready(Ok(()))
        }
        fn start_send(self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
            self.sent.lock().expect("sent lock").push(item);
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
        fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn drive_session_sends_setup_accepts_binary_json_and_renews_on_go_away() {
        let (socket, sent) = FakeSocket::new(vec![
            Message::Binary(br#"{"setupComplete":{}}"#.to_vec().into()),
            Message::Text(r#"{"goAway":{"timeLeft":"10s"}}"#.into()),
        ]);
        let (_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut events = Vec::new();
        let session = GeminiSession::new(
            "models/gemini-4-live".to_owned(),
            settings(),
            SharedReplyMode::default(),
            None,
        );
        let timeouts = Timeouts {
            ready: Duration::from_secs(5),
            send: Duration::from_secs(5),
            close: Duration::from_secs(5),
        };
        let end = drive_session(socket, session, None, timeouts, &mut rx, &mut |e| {
            events.push(e);
            true
        })
        .await;
        assert_eq!(end.ok(), Some(SessionEnd::TimeLimit));
        assert_eq!(events, vec![EngineEvent::Ready]);
        let sent = sent.lock().expect("sent lock");
        assert_eq!(sent.len(), 1);
        assert!(matches!(&sent[0], Message::Text(text) if text.contains("models/gemini-4-live")));
    }

    #[tokio::test]
    async fn end_to_end_loopback_websocket_session_with_gemini_protocol() {
        // Real TCP + WebSocket server on loopback verifying headers, setup handshake, audio,
        // picture, toolCall, toolResponse and clean close end-to-end.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut got_key = String::new();
            let ws = tokio_tungstenite::accept_hdr_async(
                stream,
                |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                 resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                    if let Some(val) = req.headers().get(API_KEY_HEADER) {
                        got_key = val.to_str().unwrap_or_default().to_owned();
                    }
                    Ok(resp)
                },
            )
            .await
            .expect("ws accept");
            assert_eq!(got_key, "AIza-test-loopback-key");
            let (mut tx, mut rx) = ws.split();

            // 1. Expect client `setup` message first.
            let first = rx.next().await.expect("setup frame").expect("ok");
            let setup_json: Value = serde_json::from_str(first.to_text().expect("text")).expect("json");
            assert_eq!(setup_json["setup"]["model"], "models/gemini-4-live");
            tx.send(Message::Text(r#"{"setupComplete":{}}"#.into())).await.expect("send ready");

            // 2. Expect picture + typed text from client, then issue an `act` toolCall.
            let pic_msg = rx.next().await.expect("picture").expect("ok");
            assert!(pic_msg.to_text().expect("text").contains("image/jpeg"));
            let txt_msg = rx.next().await.expect("text").expect("ok");
            assert!(txt_msg.to_text().expect("text").contains("open Safari"));

            tx.send(Message::Text(
                json!({
                    "toolCall": {
                        "functionCalls": [{
                            "id": "g-call-1",
                            "name": "act",
                            "args": { "commands": "open Safari" }
                        }]
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send toolCall");

            // 3. Expect toolResponse from client, then finish turn and close cleanly.
            let resp_msg = rx.next().await.expect("toolResponse").expect("ok");
            let resp_json: Value = serde_json::from_str(resp_msg.to_text().expect("text")).expect("json");
            assert_eq!(resp_json["toolResponse"]["functionResponses"][0]["id"], "g-call-1");
            assert_eq!(
                resp_json["toolResponse"]["functionResponses"][0]["response"]["result"],
                "Opened Safari."
            );
            tx.send(Message::Text(
                json!({
                    "serverContent": {
                        "outputTranscription": { "text": "Safari is open." },
                        "turnComplete": true
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .expect("send turnComplete");
            tx.close().await.expect("close");
        });

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let config = GeminiConfig {
            api_key: ApiKey::new("AIza-test-loopback-key"),
            model: "gemini-4-live".to_owned(),
            settings: settings(),
            max_session: None,
            endpoint: Some(format!("ws://{addr}")),
        };
        let tx_events = tx.clone();
        let mut seen = Vec::new();
        let end = run_session(config, SharedReplyMode::default(), &mut rx, &mut |event| {
            match &event {
                EngineEvent::Ready => {
                    let _ = tx_events.send(EngineInput::Picture(vec![0xFF, 0xD8]));
                    let _ = tx_events.send(EngineInput::Text("open Safari".to_owned()));
                }
                EngineEvent::CallFinished { call_id, .. } => {
                    let _ = tx_events.send(EngineInput::CallResult {
                        call_id: call_id.clone(),
                        report: "Opened Safari.".to_owned(),
                        watch_frames: Vec::new(),
                        picture: None,
                        zoom: None,
                        should_reply: true,
                    });
                }
                _ => {}
            }
            seen.push(event);
            true
        })
        .await
        .expect("session ok");
        server.await.expect("server ok");
        assert_eq!(end, SessionEnd::ServerClosed);
        assert!(seen.contains(&EngineEvent::Ready));
        assert!(seen.contains(&EngineEvent::CommandLine {
            call_id: "g-call-1".to_owned(),
            line: "open Safari".to_owned()
        }));
        assert!(seen.contains(&EngineEvent::AssistantText("Safari is open.".to_owned())));
    }
}
