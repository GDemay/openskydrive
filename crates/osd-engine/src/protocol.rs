//! Messages of the OpenAI Realtime API: the ones this app sends, and the ones it reads.

use crate::SAMPLE_RATE;
use crate::instructions::TOOL_NAME;
use crate::language::Language;
use crate::reply_mode::ReplyMode;
use crate::task_desk::{FINISH_TOOL, PLAN_TOOL, STEP_TOOL};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

/// The tokens one reply used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    /// Tokens read: instructions, conversation and pictures.
    pub input: u64,
    /// Tokens written.
    pub output: u64,
    /// How `input` and `output` split by kind, for pricing. Each input count includes its
    /// cached part; all are 0 when the service gave no details.
    pub details: UsageDetails,
}

/// The tokens of one reply by kind, as `response.done` reports them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UsageDetails {
    /// Text tokens read.
    pub text_in: u64,
    /// Of `text_in`, the tokens read from the cache.
    pub cached_text_in: u64,
    /// Audio tokens heard.
    pub audio_in: u64,
    /// Of `audio_in`, the tokens read from the cache.
    pub cached_audio_in: u64,
    /// Picture tokens seen.
    pub image_in: u64,
    /// Of `image_in`, the tokens read from the cache.
    pub cached_image_in: u64,
    /// Text tokens written.
    pub text_out: u64,
    /// Audio tokens spoken.
    pub audio_out: u64,
}

/// The tokens the transcription of one piece of speech used. It runs on its own model, so it
/// is priced apart from the replies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TranscriptionUsage {
    /// Audio tokens heard.
    pub audio_in: u64,
    /// Text tokens read.
    pub text_in: u64,
    /// Text tokens written.
    pub text_out: u64,
}

/// Settings for a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSettings {
    /// The model's instructions.
    pub instructions: String,
    /// The voice the model speaks with.
    pub voice: String,
    /// The spoken and transcribed language for the session.
    pub language: Language,
    /// The model answers in text instead of speech: for evaluations, never for a session.
    pub is_text_only: bool,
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

/// Most tokens one reply may write, tool calls and speech audio included. It only stops a
/// reply that rambles on; it must never cut a tool call short. The longest `act` batch in
/// the session logs is 265 characters (about 80 tokens), and the largest call the tools
/// allow, a `plan` of 20 steps of 160 characters, is about 900 tokens. Spoken audio costs
/// tens of tokens a second, and the longest spoken reply logged is about 20 seconds. 2048
/// leaves room for the largest plan with a spoken sentence, or for a few thousand characters
/// typed in one batch, while a reply that talks for more than a minute or so is stopped.
/// The service accepts 1 to 4096.
pub const MAX_OUTPUT_TOKENS: u32 = 2048;

/// Configures the session: audio formats, turn detection, the `act` tool and the task
/// functions.
pub fn session_update(settings: &SessionSettings) -> Value {
    let format = json!({ "type": "audio/pcm", "rate": SAMPLE_RATE });
    let mut tools = vec![
        json!({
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
                },}),
        task_tool(
            PLAN_TOOL,
            "Start a task of more than one step: the goal and the steps in order. Replaces any \
                    task already running. For a task that repeats, give `until`, and optionally \
                    `every_seconds` and `rounds`.",
            json!({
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
            }),
            &["goal", "steps"],
        ),
        task_tool(
            STEP_TOOL,
            "Record how a step of the task went, after checking the result.",
            json!({
                "number": { "type": "integer", "minimum": 1, "description": "The step's number, from 1." },
                "state": { "type": "string", "enum": ["doing", "done", "failed", "skipped"] },
                "note": { "type": "string", "description": "Optional: what was found or what went wrong, briefly." },
            }),
            &["number", "state"],
        ),
        task_tool(
            FINISH_TOOL,
            "End the task once its goal is reached, or when it cannot be reached.",
            json!({
                "summary": { "type": "string", "description": "The result, in a few words." },
            }),
            &["summary"],
        ),
    ];
    tools.extend(settings.tools.iter().map(|tool| {
        json!({ "type": "function", "name": tool.name, "description": tool.description, "parameters": tool.parameters })
    }));
    let transcription = match settings.language.transcription_code() {
        Some(code) => json!({ "model": "gpt-4o-mini-transcribe", "language": code }),
        None => json!({ "model": "gpt-4o-mini-transcribe" }),
    };
    json!({
        "type": "session.update",
        "session": {
            "type": "realtime",
            "instructions": settings.instructions,
            "output_modalities": [if settings.is_text_only { "text" } else { "audio" }],
            "max_output_tokens": MAX_OUTPUT_TOKENS,
            "audio": {
                "input": {
                    "format": format,
                    "transcription": transcription,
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

/// The definition of one task function.
fn task_tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "name": name,
        "description": description,
        "parameters": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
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

/// Adds one low-detail intermediate `watch` snapshot to the conversation with its elapsed
/// timestamp so the model can see motion or progress before the final full picture.
pub fn watch_frame_item(item_id: &str, elapsed_ms: u64, jpeg: &[u8]) -> Value {
    let url = format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg));
    let label = format!("Watch frame at {:.1}s:", elapsed_ms as f64 / 1000.0);
    json!({
        "type": "conversation.item.create",
        "item": {
            "id": item_id,
            "type": "message",
            "role": "user",
            "content": [
                { "type": "input_text", "text": label },
                { "type": "input_image", "image_url": url, "detail": "low" },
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

/// Asks the model to reply, spoken or written as `mode` says. The service cannot do both in
/// one reply; a spoken reply still comes with its text.
pub fn response_create(mode: ReplyMode) -> Value {
    json!({ "type": "response.create", "response": { "output_modalities": [mode.modality()] } })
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
        /// The tokens the transcription used, when the service counted them in tokens.
        usage: Option<TranscriptionUsage>,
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
        /// The tokens the reply used, when the service said.
        usage: Option<Usage>,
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
    let count = |pointer: &str| value.pointer(pointer).and_then(Value::as_u64).unwrap_or(0);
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
            // A usage given in seconds instead of tokens is left out.
            usage: (str_at("/usage/type") == Some("tokens")).then(|| TranscriptionUsage {
                audio_in: count("/usage/input_token_details/audio_tokens"),
                text_in: count("/usage/input_token_details/text_tokens"),
                text_out: count("/usage/output_tokens"),
            }),
        },
        "response.created" => ServerEvent::ResponseCreated,
        "response.output_audio.delta" => match str_at("/delta").and_then(decode_audio) {
            Some(samples) => ServerEvent::AudioDelta(samples),
            None => ServerEvent::Other,
        },
        // A text-only session (evaluations) sends its words as text, not as speech.
        "response.output_audio_transcript.delta" | "response.output_text.delta" => {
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
            usage: match (
                value.pointer("/response/usage/input_tokens").and_then(Value::as_u64),
                value.pointer("/response/usage/output_tokens").and_then(Value::as_u64),
            ) {
                (Some(input), Some(output)) => Some(Usage {
                    input,
                    output,
                    details: UsageDetails {
                        text_in: count("/response/usage/input_token_details/text_tokens"),
                        cached_text_in: count(
                            "/response/usage/input_token_details/cached_tokens_details/text_tokens",
                        ),
                        audio_in: count("/response/usage/input_token_details/audio_tokens"),
                        cached_audio_in: count(
                            "/response/usage/input_token_details/cached_tokens_details/audio_tokens",
                        ),
                        image_in: count("/response/usage/input_token_details/image_tokens"),
                        cached_image_in: count(
                            "/response/usage/input_token_details/cached_tokens_details/image_tokens",
                        ),
                        text_out: count("/response/usage/output_token_details/text_tokens"),
                        audio_out: count("/response/usage/output_token_details/audio_tokens"),
                    },
                }),
                _ => None,
            },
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
        let settings = SessionSettings {
            instructions: "x".to_owned(),
            voice: "marin".to_owned(),
            language: Language::English,
            tools: Vec::new(),
            is_text_only: false,
        };
        let input = &session_update(&settings)["session"]["audio"]["input"];
        assert_eq!(input["noise_reduction"]["type"], "far_field");
        let threshold = input["turn_detection"]["threshold"].as_f64().unwrap_or_default();
        assert!(threshold > 0.5 && threshold < 0.9);
    }

    #[test]
    fn session_update_sets_or_omits_transcription_language() {
        let french = SessionSettings {
            instructions: "x".to_owned(),
            voice: "marin".to_owned(),
            language: Language::French,
            tools: Vec::new(),
            is_text_only: false,
        };
        assert_eq!(session_update(&french)["session"]["audio"]["input"]["transcription"]["language"], "fr");
        let auto = SessionSettings { language: Language::Auto, ..french };
        assert!(
            session_update(&auto)["session"]["audio"]["input"]["transcription"].get("language").is_none()
        );
    }

    #[test]
    fn session_update_declares_the_tool_and_formats() {
        let settings = SessionSettings {
            instructions: "hi".to_owned(),
            voice: "marin".to_owned(),
            language: Language::English,
            tools: Vec::new(),
            is_text_only: false,
        };
        let event = session_update(&settings);
        assert_eq!(event["session"]["type"], "realtime");
        assert_eq!(event["session"]["tools"][0]["name"], TOOL_NAME);
        assert_eq!(event["session"]["audio"]["input"]["format"]["rate"], 24_000);
        assert_eq!(event["session"]["audio"]["output"]["voice"], "marin");
    }

    #[test]
    fn session_update_lists_act_and_the_three_task_functions_with_closed_parameters() {
        let settings = SessionSettings {
            instructions: "hi".to_owned(),
            voice: "marin".to_owned(),
            language: Language::English,
            tools: Vec::new(),
            is_text_only: false,
        };
        let event = session_update(&settings);
        let tools = event["session"]["tools"].as_array().expect("tools");
        let names: Vec<&str> = tools.iter().filter_map(|tool| tool["name"].as_str()).collect();
        assert_eq!(names, vec!["act", "plan", "step", "finish"]);
        for tool in tools {
            assert_eq!(tool["type"], "function");
            assert_eq!(tool["parameters"]["additionalProperties"], false, "{}", tool["name"]);
            let properties = tool["parameters"]["properties"].as_object().expect("properties");
            for required in tool["parameters"]["required"].as_array().expect("required") {
                let name = required.as_str().expect("a name");
                assert!(properties.contains_key(name), "{} requires unknown field {name}", tool["name"]);
            }
        }
    }

    #[test]
    fn picture_item_is_a_jpeg_data_url() {
        let event = picture_item("pic_1", &[0xFF, 0xD8]);
        assert_eq!(event["item"]["id"], "pic_1");
        assert_eq!(event["item"]["content"][1]["image_url"], "data:image/jpeg;base64,/9g=");
        let watch = watch_frame_item("osd_watch_1", 1500, &[0xFF, 0xD8]);
        assert_eq!(watch["item"]["id"], "osd_watch_1");
        assert_eq!(watch["item"]["content"][0]["text"], "Watch frame at 1.5s:");
        assert_eq!(watch["item"]["content"][1]["detail"], "low");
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
            Some(ServerEvent::ResponseDone { status: "cancelled".to_owned(), usage: None })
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
        let settings = SessionSettings {
            instructions: "x".to_owned(),
            voice: "marin".to_owned(),
            language: Language::English,
            tools: vec![tool],
            is_text_only: false,
        };
        let event = session_update(&settings);
        let tools = event["session"]["tools"].as_array().expect("a tool list");
        assert_eq!(tools.len(), 5, "act, the three task tools, then the added one");
        assert_eq!(tools[0]["name"], TOOL_NAME);
        assert_eq!(tools[4]["name"], "playwright__browser_navigate");
        assert_eq!(tools[4]["parameters"]["properties"]["url"]["type"], "string");
    }

    #[test]
    fn a_text_only_session_asks_for_text() {
        let settings = SessionSettings {
            instructions: "x".to_owned(),
            voice: "marin".to_owned(),
            language: Language::English,
            tools: Vec::new(),
            is_text_only: true,
        };
        assert_eq!(session_update(&settings)["session"]["output_modalities"], serde_json::json!(["text"]));
        let spoken = SessionSettings { is_text_only: false, ..settings };
        assert_eq!(session_update(&spoken)["session"]["output_modalities"], serde_json::json!(["audio"]));
    }

    #[test]
    fn each_reply_asks_for_its_own_modality() {
        assert_eq!(
            response_create(ReplyMode::Voice),
            json!({ "type": "response.create", "response": { "output_modalities": ["audio"] } })
        );
        assert_eq!(
            response_create(ReplyMode::Text),
            json!({ "type": "response.create", "response": { "output_modalities": ["text"] } })
        );
    }

    #[test]
    fn session_update_caps_a_reply_within_what_the_service_accepts() {
        let settings = SessionSettings {
            instructions: "x".to_owned(),
            voice: "marin".to_owned(),
            language: Language::English,
            tools: Vec::new(),
            is_text_only: false,
        };
        let cap = session_update(&settings)["session"]["max_output_tokens"].as_u64();
        assert_eq!(cap, Some(u64::from(MAX_OUTPUT_TOKENS)));
        // Far above the largest tool call (about 900 tokens), and within the service's 1..=4096.
        assert!((1024..=4096).contains(&MAX_OUTPUT_TOKENS));
    }

    #[test]
    fn text_replies_and_token_usage_are_read() {
        assert_eq!(
            parse_server_event(r#"{"type":"response.output_text.delta","delta":"hi"}"#),
            Some(ServerEvent::TranscriptDelta("hi".to_owned()))
        );
        let done = r#"{"type":"response.done","response":{"status":"completed","usage":{"input_tokens":120,"output_tokens":30}}}"#;
        assert_eq!(
            parse_server_event(done),
            Some(ServerEvent::ResponseDone {
                status: "completed".to_owned(),
                usage: Some(Usage { input: 120, output: 30, ..Usage::default() })
            })
        );
        let detailed = r#"{"type":"response.done","response":{"status":"completed","usage":{"input_tokens":300,"output_tokens":40,
            "input_token_details":{"text_tokens":100,"audio_tokens":150,"image_tokens":50,
                "cached_tokens_details":{"text_tokens":60,"audio_tokens":10,"image_tokens":0}},
            "output_token_details":{"text_tokens":15,"audio_tokens":25}}}}"#;
        let Some(ServerEvent::ResponseDone { usage: Some(usage), .. }) = parse_server_event(detailed) else {
            panic!("no usage read");
        };
        assert_eq!(
            usage.details,
            UsageDetails {
                text_in: 100,
                cached_text_in: 60,
                audio_in: 150,
                cached_audio_in: 10,
                image_in: 50,
                cached_image_in: 0,
                text_out: 15,
                audio_out: 25,
            }
        );
        let bare = r#"{"type":"response.done","response":{"status":"completed"}}"#;
        assert_eq!(
            parse_server_event(bare),
            Some(ServerEvent::ResponseDone { status: "completed".to_owned(), usage: None })
        );
    }

    #[test]
    fn a_partial_usage_object_gives_no_usage() {
        for usage in [
            r#"{"input_tokens":120}"#,
            r#"{"output_tokens":30}"#,
            "{}",
            "null",
            r#"{"input_tokens":"1","output_tokens":2}"#,
        ] {
            let done =
                format!(r#"{{"type":"response.done","response":{{"status":"completed","usage":{usage}}}}}"#);
            assert_eq!(
                parse_server_event(&done),
                Some(ServerEvent::ResponseDone { status: "completed".to_owned(), usage: None }),
                "{usage}"
            );
        }
    }
}
