//! Messages of the OpenAI Realtime API: the ones this app sends, and the ones it reads.

use crate::SAMPLE_RATE;
use crate::instructions::TOOL_NAME;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

/// Settings for a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSettings {
    /// The model's instructions.
    pub instructions: String,
    /// The voice the model speaks with.
    pub voice: String,
    /// Tools besides `act`, from apps the person added; empty unless they chose some.
    pub tools: Vec<ToolSpec>,
}

/// A tool besides `act`, offered to the model by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSpec {
    /// The name the model calls it by.
    pub name: String,
    /// What it does.
    pub description: String,
    /// The JSON schema of its arguments.
    pub parameters: Value,
}

/// How sure speech detection must be before it reports speech, from 0 to 1.
const SPEECH_THRESHOLD: f64 = 0.65;

/// Configures the session: audio formats, turn detection and the one tool.
pub fn session_update(settings: &SessionSettings) -> Value {
    let format = json!({ "type": "audio/pcm", "rate": SAMPLE_RATE });
    let mut tools = vec![json!({
        "type": "function",
        "name": TOOL_NAME,
        "description": "Use the mouse and keyboard and draw on the user's screen. \
            One command per line; lines run in order as they arrive.",
        "parameters": {
            "type": "object",
            "properties": {
                "commands": { "type": "string", "description": "Command lines separated by newlines." },
            },
            "required": ["commands"],
            "additionalProperties": false,
        },
    })];
    tools.extend(settings.tools.iter().map(|tool| {
        json!({ "type": "function", "name": tool.name, "description": tool.description, "parameters": tool.parameters })
    }));
    json!({
        "type": "session.update",
        "session": {
            "type": "realtime",
            "instructions": settings.instructions,
            "output_modalities": ["audio"],
            "audio": {
                "input": {
                    "format": format,
                    "transcription": { "model": "gpt-4o-mini-transcribe", "language": "en" },
                    // Filters room noise before speech detection sees it; "far_field" is the
                    // setting for a laptop or room microphone.
                    "noise_reduction": { "type": "far_field" },
                    "turn_detection": {
                        "type": "server_vad",
                        // Above the default of 0.5, so a keyboard or a cough is less likely
                        // to count as the person speaking and cut the assistant off.
                        "threshold": SPEECH_THRESHOLD,
                        // The app decides both: a sound must not end a reply before it
                        // is known to be speech, and noise must not be answered.
                        "create_response": false,
                        "interrupt_response": false,
                    },
                },
                "output": { "format": format, "voice": settings.voice },
            },
            "tools": tools,
            "tool_choice": "auto",
            "parallel_tool_calls": false,
        },
    })
}

/// Appends microphone audio to the input buffer.
pub fn audio_append(samples: &[i16]) -> Value {
    let bytes: Vec<u8> = samples.iter().flat_map(|sample| sample.to_le_bytes()).collect();
    json!({ "type": "input_audio_buffer.append", "audio": STANDARD.encode(bytes) })
}

/// Drops the audio appended since the last piece of speech was taken into the conversation.
pub fn audio_clear() -> Value {
    json!({ "type": "input_audio_buffer.clear" })
}

/// Adds a picture of the screen to the conversation under the given item id.
pub fn picture_item(item_id: &str, jpeg: &[u8]) -> Value {
    let url = format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg));
    json!({
        "type": "conversation.item.create",
        "item": {
            "id": item_id,
            "type": "message",
            "role": "user",
            "content": [
                { "type": "input_text", "text": "Current screen:" },
                { "type": "input_image", "image_url": url, "detail": "high" },
            ],
        },
    })
}

/// Adds typed text from the person to the conversation.
pub fn text_item(text: &str) -> Value {
    json!({
        "type": "conversation.item.create",
        "item": { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": text }] },
    })
}

/// Adds background the model should know but that nobody said to it just now. It is sent
/// as a system message so it never carries the user's authority.
pub fn context_item(text: &str) -> Value {
    json!({
        "type": "conversation.item.create",
        "item": { "type": "message", "role": "system", "content": [{ "type": "input_text", "text": text }] },
    })
}

/// Returns the result of a tool call.
pub fn call_output(call_id: &str, report: &str) -> Value {
    json!({
        "type": "conversation.item.create",
        "item": { "type": "function_call_output", "call_id": call_id, "output": report },
    })
}

/// Removes an item, such as an outdated picture, from the conversation.
pub fn delete_item(item_id: &str) -> Value {
    json!({ "type": "conversation.item.delete", "item_id": item_id })
}

/// Asks the model to reply.
pub fn response_create() -> Value {
    json!({ "type": "response.create" })
}

/// Stops the reply in progress.
pub fn response_cancel() -> Value {
    json!({ "type": "response.cancel" })
}

/// A message from the service, reduced to what this app uses.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerEvent {
    /// The connection is open.
    SessionCreated,
    /// The configuration was applied.
    SessionUpdated,
    /// The person started speaking.
    SpeechStarted,
    /// The person stopped speaking.
    SpeechStopped {
        /// The conversation item the speech was stored as.
        item_id: String,
    },
    /// What the person said.
    InputTranscript {
        /// The conversation item the words belong to.
        item_id: String,
        /// The words.
        text: String,
    },
    /// A reply started.
    ResponseCreated,
    /// Speech audio.
    AudioDelta(Vec<i16>),
    /// Text of the speech.
    TranscriptDelta(String),
    /// A tool call started.
    CallStarted {
        /// The item that carries the call.
        item_id: String,
        /// The id to answer with.
        call_id: String,
        /// The tool's name.
        name: String,
    },
    /// More of a tool call's arguments.
    CallArgumentsDelta {
        /// The item that carries the call.
        item_id: String,
        /// The next piece of the JSON arguments.
        delta: String,
    },
    /// A tool call's arguments are complete.
    CallArgumentsDone {
        /// The item that carries the call.
        item_id: String,
    },
    /// A reply ended.
    ResponseDone {
        /// `completed`, `cancelled`, `failed` or `incomplete`.
        status: String,
    },
    /// The service reported an error.
    Error {
        /// The machine-readable code, when given.
        code: Option<String>,
        /// The explanation.
        message: String,
    },
    /// Anything else.
    Other,
}

/// Reads one message from the service. Returns `None` when it is not valid JSON.
pub fn parse_server_event(text: &str) -> Option<ServerEvent> {
    let value: Value = serde_json::from_str(text).ok()?;
    let str_at = |pointer: &str| value.pointer(pointer).and_then(Value::as_str);
    let string = |pointer: &str| str_at(pointer).map(str::to_owned);
    let event = match value.get("type").and_then(Value::as_str)? {
        "session.created" => ServerEvent::SessionCreated,
        "session.updated" => ServerEvent::SessionUpdated,
        "input_audio_buffer.speech_started" => ServerEvent::SpeechStarted,
        "input_audio_buffer.speech_stopped" => {
            ServerEvent::SpeechStopped { item_id: string("/item_id").unwrap_or_default() }
        }
        "conversation.item.input_audio_transcription.completed" => ServerEvent::InputTranscript {
            item_id: string("/item_id").unwrap_or_default(),
            text: string("/transcript").unwrap_or_default(),
        },
        "response.created" => ServerEvent::ResponseCreated,
        "response.output_audio.delta" => match str_at("/delta").and_then(decode_audio) {
            Some(samples) => ServerEvent::AudioDelta(samples),
            None => ServerEvent::Other,
        },
        "response.output_audio_transcript.delta" => {
            ServerEvent::TranscriptDelta(string("/delta").unwrap_or_default())
        }
        "response.output_item.added" if str_at("/item/type") == Some("function_call") => {
            match (string("/item/id"), string("/item/call_id")) {
                (Some(item_id), Some(call_id)) => ServerEvent::CallStarted {
                    item_id,
                    call_id,
                    name: string("/item/name").unwrap_or_default(),
                },
                _ => ServerEvent::Other,
            }
        }
        "response.function_call_arguments.delta" => match (string("/item_id"), string("/delta")) {
            (Some(item_id), Some(delta)) => ServerEvent::CallArgumentsDelta { item_id, delta },
            _ => ServerEvent::Other,
        },
        "response.function_call_arguments.done" => match string("/item_id") {
            Some(item_id) => ServerEvent::CallArgumentsDone { item_id },
            None => ServerEvent::Other,
        },
        "response.done" => ServerEvent::ResponseDone {
            status: string("/response/status").unwrap_or_else(|| "unknown".to_owned()),
        },
        "error" => ServerEvent::Error {
            code: string("/error/code"),
            message: string("/error/message").unwrap_or_else(|| "unknown error".to_owned()),
        },
        _ => ServerEvent::Other,
    };
    Some(event)
}

/// Decodes base64 little-endian 16-bit samples. A trailing odd byte is dropped.
fn decode_audio(encoded: &str) -> Option<Vec<i16>> {
    let bytes = STANDARD.decode(encoded).ok()?;
    Some(bytes.as_chunks::<2>().0.iter().map(|pair| i16::from_le_bytes(*pair)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_the_audio_names_only_the_clear_event() {
        assert_eq!(audio_clear(), json!({ "type": "input_audio_buffer.clear" }));
    }

    #[test]
    fn audio_round_trips_through_base64() {
        let samples = [0_i16, 1, -1, i16::MAX, i16::MIN];
        let event = audio_append(&samples);
        let encoded = event["audio"].as_str().expect("audio");
        assert_eq!(decode_audio(encoded), Some(samples.to_vec()));
    }

    #[test]
    fn session_update_filters_noise_before_speech_detection() {
        let settings =
            SessionSettings { instructions: "x".to_owned(), voice: "marin".to_owned(), tools: Vec::new() };
        let input = &session_update(&settings)["session"]["audio"]["input"];
        assert_eq!(input["noise_reduction"]["type"], "far_field");
        let threshold = input["turn_detection"]["threshold"].as_f64().unwrap_or_default();
        assert!(threshold > 0.5 && threshold < 0.9);
    }

    #[test]
    fn session_update_declares_the_tool_and_formats() {
        let settings =
            SessionSettings { instructions: "hi".to_owned(), voice: "marin".to_owned(), tools: Vec::new() };
        let event = session_update(&settings);
        assert_eq!(event["session"]["type"], "realtime");
        assert_eq!(event["session"]["tools"][0]["name"], TOOL_NAME);
        assert_eq!(event["session"]["audio"]["input"]["format"]["rate"], 24_000);
        assert_eq!(event["session"]["audio"]["output"]["voice"], "marin");
    }

    #[test]
    fn picture_item_is_a_jpeg_data_url() {
        let event = picture_item("pic_1", &[0xFF, 0xD8]);
        assert_eq!(event["item"]["id"], "pic_1");
        assert_eq!(event["item"]["content"][1]["image_url"], "data:image/jpeg;base64,/9g=");
    }

    #[test]
    fn parses_the_function_call_events() {
        let started = r#"{"type":"response.output_item.added","item":{"type":"function_call","id":"item_1","call_id":"call_1","name":"act"}}"#;
        assert_eq!(
            parse_server_event(started),
            Some(ServerEvent::CallStarted {
                item_id: "item_1".to_owned(),
                call_id: "call_1".to_owned(),
                name: "act".to_owned()
            })
        );
        let delta = r#"{"type":"response.function_call_arguments.delta","item_id":"item_1","delta":"{\"c"}"#;
        assert_eq!(
            parse_server_event(delta),
            Some(ServerEvent::CallArgumentsDelta { item_id: "item_1".to_owned(), delta: "{\"c".to_owned() })
        );
    }

    #[test]
    fn parses_audio_errors_and_unknown_events() {
        let audio = r#"{"type":"response.output_audio.delta","delta":"AQD//w=="}"#;
        assert_eq!(parse_server_event(audio), Some(ServerEvent::AudioDelta(vec![1, -1])));
        let error = r#"{"type":"error","error":{"code":"invalid_value","message":"bad"}}"#;
        assert_eq!(
            parse_server_event(error),
            Some(ServerEvent::Error { code: Some("invalid_value".to_owned()), message: "bad".to_owned() })
        );
        assert_eq!(parse_server_event(r#"{"type":"rate_limits.updated"}"#), Some(ServerEvent::Other));
        assert_eq!(
            parse_server_event(r#"{"type":"response.output_audio.delta","delta":"***"}"#),
            Some(ServerEvent::Other)
        );
        assert_eq!(parse_server_event("not json"), None);
        assert_eq!(parse_server_event(r#"{"no_type":1}"#), None);
    }

    #[test]
    fn response_done_carries_its_status() {
        let done = r#"{"type":"response.done","response":{"status":"cancelled"}}"#;
        assert_eq!(
            parse_server_event(done),
            Some(ServerEvent::ResponseDone { status: "cancelled".to_owned() })
        );
    }

    #[test]
    fn non_function_output_items_and_missing_audio_deltas_are_other() {
        let item = r#"{"type":"response.output_item.added","item":{"type":"message","id":"i1"}}"#;
        assert_eq!(parse_server_event(item), Some(ServerEvent::Other));
        let delta = r#"{"type":"response.output_audio.delta","delta":null}"#;
        assert_eq!(parse_server_event(delta), Some(ServerEvent::Other));
    }

    #[test]
    fn added_tools_follow_act_in_the_tool_list() {
        let tool = ToolSpec {
            name: "playwright__browser_navigate".to_owned(),
            description: "Opens a page".to_owned(),
            parameters: json!({"type": "object", "properties": {"url": {"type": "string"}}}),
        };
        let settings =
            SessionSettings { instructions: "x".to_owned(), voice: "marin".to_owned(), tools: vec![tool] };
        let event = session_update(&settings);
        let tools = event["session"]["tools"].as_array().expect("a tool list");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["name"], TOOL_NAME);
        assert_eq!(tools[1]["name"], "playwright__browser_navigate");
        assert_eq!(tools[1]["parameters"]["properties"]["url"]["type"], "string");
    }
}
