//! The JSON-RPC messages of the Model Context Protocol this client uses: initialize, the
//! tool list and tool calls. One message per line. Nothing here does I/O.

use serde_json::{Value, json};

/// The protocol version this client speaks.
pub const PROTOCOL_VERSION: &str = "2025-06-18";
/// Most characters of a tool's result handed on; the rest is cut.
pub const MAX_RESULT_CHARS: usize = 6000;
/// Most characters of a tool's description passed to the model.
pub const MAX_DESCRIPTION_CHARS: usize = 400;

/// The first request.
pub fn initialize(id: u64) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "openskydrive", "version": env!("CARGO_PKG_VERSION") },
        },
    })
    .to_string()
}

/// The notification that follows a successful initialize.
pub fn initialized() -> String {
    json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string()
}

/// Asks for the server's tools.
pub fn list_tools(id: u64) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/list" }).to_string()
}

/// Calls a tool with its arguments (a JSON object).
pub fn call_tool(id: u64, name: &str, arguments: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": arguments } })
        .to_string()
}

/// The answer to a request this client never serves (sampling, roots ...).
pub fn method_not_found(id: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "not supported by this client" } })
        .to_string()
}

/// The answer to a server's `ping`: an empty result, as the protocol asks.
pub fn pong(id: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": {} }).to_string()
}

/// Tells the server to stop working on request `id`.
pub fn cancelled(id: u64) -> String {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": id, "reason": "the person stopped it" },
    })
    .to_string()
}

/// One line from the server.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// The answer to request `id`: its result, or the server's error message.
    Response {
        /// The request it answers.
        id: u64,
        /// The result, or the error's message.
        outcome: Result<Value, String>,
    },
    /// A request from the server: a ping is answered, anything else refused.
    Request {
        /// Its id, as the server sent it.
        id: Value,
        /// Its method.
        method: String,
    },
    /// A notification, or anything else: ignored.
    Other,
}

/// Reads one line from the server.
pub fn parse_line(line: &str) -> Incoming {
    let Ok(value) = serde_json::from_str::<Value>(line) else { return Incoming::Other };
    let id = value.get("id");
    if value.get("method").is_some() {
        return match id {
            Some(id) if !id.is_null() => Incoming::Request {
                id: id.clone(),
                method: value.get("method").and_then(Value::as_str).unwrap_or_default().to_owned(),
            },
            _ => Incoming::Other,
        };
    }
    let Some(id) = id.and_then(Value::as_u64) else { return Incoming::Other };
    let outcome = match (value.get("result"), value.get("error")) {
        (Some(result), _) => Ok(result.clone()),
        (None, Some(error)) => Err(error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("an error with no message")
            .chars()
            .take(300)
            .collect()),
        (None, None) => Err("an answer with neither a result nor an error".to_owned()),
    };
    Incoming::Response { id, outcome }
}

/// A tool as the server describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolInfo {
    /// Its name.
    pub name: String,
    /// What it does, cut short.
    pub description: String,
    /// The JSON schema of its arguments.
    pub input_schema: Value,
}

/// The tools in a `tools/list` result.
pub fn tools_from(result: &Value) -> Vec<ToolInfo> {
    let Some(tools) = result.get("tools").and_then(Value::as_array) else { return Vec::new() };
    tools
        .iter()
        .filter_map(|tool| {
            let name = tool.get("name")?.as_str()?.to_owned();
            let description: String = tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .chars()
                .filter(|character| !character.is_control() || *character == '\n')
                .take(MAX_DESCRIPTION_CHARS)
                .collect();
            let input_schema = tool
                .get("inputSchema")
                .filter(|schema| schema.is_object())
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            Some(ToolInfo { name, description, input_schema })
        })
        .collect()
}

/// What a tool call returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallOutput {
    /// Its text, with other kinds of content named, cut to [`MAX_RESULT_CHARS`].
    pub text: String,
    /// The tool said the call failed.
    pub is_error: bool,
}

/// The text of a `tools/call` result.
pub fn call_output(result: &Value) -> CallOutput {
    let mut parts: Vec<String> = Vec::new();
    for item in result.get("content").and_then(Value::as_array).into_iter().flatten() {
        match item.get("type").and_then(Value::as_str) {
            Some("text") => {
                parts.push(item.get("text").and_then(Value::as_str).unwrap_or_default().to_owned())
            }
            Some("image") => parts.push("[an image, not shown]".to_owned()),
            Some("audio") => parts.push("[audio, not played]".to_owned()),
            Some(_) | None => parts.push("[other content, not shown]".to_owned()),
        }
    }
    let joined = parts.join("\n");
    let mut text: String = joined.chars().take(MAX_RESULT_CHARS).collect();
    if joined.chars().count() > MAX_RESULT_CHARS {
        text.push_str("\n[cut short]");
    }
    let is_error = result.get("isError").and_then(Value::as_bool).unwrap_or(false);
    CallOutput { text, is_error }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_single_lines_of_json_rpc() {
        for line in [initialize(1), initialized(), list_tools(2), call_tool(3, "t", &json!({"a": 1}))] {
            assert!(!line.contains('\n'), "{line}");
            let value: Value = serde_json::from_str(&line).expect("json");
            assert_eq!(value["jsonrpc"], "2.0");
        }
        let call: Value =
            serde_json::from_str(&call_tool(3, "browser_click", &json!({"ref": "e1"}))).expect("json");
        assert_eq!(call["params"]["name"], "browser_click");
        assert_eq!(call["params"]["arguments"]["ref"], "e1");
    }

    #[test]
    fn answers_requests_and_notifications_are_told_apart() {
        assert_eq!(
            parse_line(r#"{"jsonrpc":"2.0","id":4,"result":{"ok":true}}"#),
            Incoming::Response { id: 4, outcome: Ok(json!({"ok": true})) }
        );
        assert_eq!(
            parse_line(r#"{"jsonrpc":"2.0","id":5,"error":{"code":-1,"message":"nope"}}"#),
            Incoming::Response { id: 5, outcome: Err("nope".to_owned()) }
        );
        assert_eq!(
            parse_line(r#"{"jsonrpc":"2.0","id":"s1","method":"roots/list"}"#),
            Incoming::Request { id: json!("s1"), method: "roots/list".to_owned() }
        );
        assert_eq!(parse_line(r#"{"jsonrpc":"2.0","method":"notifications/progress"}"#), Incoming::Other);
        assert_eq!(parse_line("garbage"), Incoming::Other);
    }

    #[test]
    fn tools_keep_their_schema_and_a_short_description() {
        let result = json!({"tools": [
            {"name": "browser_click", "description": "x".repeat(1000), "inputSchema": {"type": "object"}},
            {"name": "bare"},
            {"description": "no name"},
        ]});
        let tools = tools_from(&result);
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].description.chars().count(), MAX_DESCRIPTION_CHARS);
        assert_eq!(tools[1].input_schema, json!({"type": "object", "properties": {}}));
    }

    #[test]
    fn call_output_joins_text_names_other_content_and_is_capped() {
        let result = json!({"content": [
            {"type": "text", "text": "Page title: Example"},
            {"type": "image", "data": "..."},
        ], "isError": true});
        let output = call_output(&result);
        assert_eq!(output.text, "Page title: Example\n[an image, not shown]");
        assert!(output.is_error);
        let long =
            call_output(&json!({"content": [{"type": "text", "text": "y".repeat(MAX_RESULT_CHARS + 5)}]}));
        assert!(long.text.ends_with("[cut short]") && !long.is_error);
    }

    #[test]
    fn ids_that_are_not_whole_non_negative_numbers_are_not_responses() {
        for id in ["1.5", "-1", "\"3\"", "null", "true", "[1]", "18446744073709551616"] {
            let line = format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{}}}}"#);
            assert_eq!(parse_line(&line), Incoming::Other, "{id}");
        }
        assert_eq!(parse_line(r#"{"jsonrpc":"2.0","result":{}}"#), Incoming::Other, "no id");
    }

    #[test]
    fn the_largest_id_is_still_a_response() {
        let line = format!(r#"{{"id":{},"result":1}}"#, u64::MAX);
        assert_eq!(parse_line(&line), Incoming::Response { id: u64::MAX, outcome: Ok(json!(1)) });
    }

    #[test]
    fn a_request_with_a_null_or_missing_id_is_a_notification() {
        assert_eq!(parse_line(r#"{"id":null,"method":"ping"}"#), Incoming::Other);
        assert_eq!(parse_line(r#"{"method":"ping"}"#), Incoming::Other);
    }

    #[test]
    fn requests_keep_numeric_ids_as_the_server_sent_them() {
        assert_eq!(
            parse_line(r#"{"id":7,"method":"sampling/createMessage"}"#),
            Incoming::Request { id: json!(7), method: "sampling/createMessage".to_owned() }
        );
        assert_eq!(
            parse_line(r#"{"id":1.5,"method":"ping"}"#),
            Incoming::Request { id: json!(1.5), method: "ping".to_owned() }
        );
    }

    #[test]
    fn a_message_with_a_method_is_never_a_response_even_with_a_result() {
        assert_eq!(
            parse_line(r#"{"id":1,"method":"x","result":{}}"#),
            Incoming::Request { id: json!(1), method: "x".to_owned() }
        );
    }

    #[test]
    fn an_error_without_a_usable_message_gets_a_stand_in() {
        let stand_in = Err("an error with no message".to_owned());
        for error in [r"{}", r#"{"code":-1}"#, r#"{"message":5}"#, r#"{"message":null}"#, "\"text\"", "null"]
        {
            let line = format!(r#"{{"id":2,"error":{error}}}"#);
            assert_eq!(parse_line(&line), Incoming::Response { id: 2, outcome: stand_in.clone() }, "{error}");
        }
    }

    #[test]
    fn a_long_error_message_is_cut_to_three_hundred_characters() {
        let line = json!({"id": 2, "error": {"message": "\u{e9}".repeat(1000)}}).to_string();
        let Incoming::Response { outcome: Err(message), .. } = parse_line(&line) else {
            panic!("an error response");
        };
        assert_eq!(message.chars().count(), 300);
    }

    #[test]
    fn a_response_with_neither_result_nor_error_is_an_error() {
        assert_eq!(
            parse_line(r#"{"id":3}"#),
            Incoming::Response {
                id: 3,
                outcome: Err("an answer with neither a result nor an error".to_owned())
            }
        );
    }

    #[test]
    fn a_result_wins_over_an_error_and_a_null_result_is_still_a_result() {
        assert_eq!(
            parse_line(r#"{"id":3,"result":{"a":1},"error":{"message":"x"}}"#),
            Incoming::Response { id: 3, outcome: Ok(json!({"a": 1})) }
        );
        assert_eq!(
            parse_line(r#"{"id":3,"result":null}"#),
            Incoming::Response { id: 3, outcome: Ok(Value::Null) }
        );
    }

    #[test]
    fn lines_that_are_json_but_not_objects_are_ignored() {
        for line in ["", "   ", "[]", "42", "null", "\"id\"", "{", "\u{feff}"] {
            assert_eq!(parse_line(line), Incoming::Other, "{line:?}");
        }
    }

    #[test]
    fn a_request_to_refuse_answers_with_the_servers_own_id() {
        for id in [json!(5), json!("abc"), json!(1.5)] {
            let answer: Value = serde_json::from_str(&method_not_found(&id)).expect("json");
            assert_eq!(answer["id"], id);
            assert_eq!(answer["error"]["code"], -32601);
            assert!(answer.get("result").is_none());
        }
    }

    #[test]
    fn a_tool_list_of_the_wrong_shape_gives_no_tools() {
        for result in
            [json!({}), json!({"tools": null}), json!({"tools": {}}), json!({"tools": "x"}), json!(null)]
        {
            assert!(tools_from(&result).is_empty(), "{result}");
        }
        assert!(tools_from(&json!({"tools": []})).is_empty());
    }

    #[test]
    fn tool_entries_that_are_not_objects_or_have_a_non_text_name_are_skipped() {
        let result = json!({"tools": [1, null, "x", {"name": 5}, {"name": null}, {"name": "ok"}]});
        let names: Vec<String> = tools_from(&result).into_iter().map(|tool| tool.name).collect();
        assert_eq!(names, ["ok"]);
    }

    #[test]
    fn control_characters_are_removed_from_descriptions_but_new_lines_stay() {
        let result = json!({"tools": [{"name": "t", "description": "a\u{7}b\tc\rd\ne\u{1b}[31mf\u{0}"}]});
        assert_eq!(tools_from(&result)[0].description, "abcd\ne[31mf");
    }

    #[test]
    fn a_description_that_is_not_text_is_empty_and_the_cap_counts_characters() {
        let result = json!({"tools": [
            {"name": "a", "description": 5},
            {"name": "b", "description": "\u{1f600}".repeat(MAX_DESCRIPTION_CHARS + 50)},
        ]});
        let tools = tools_from(&result);
        assert_eq!(tools[0].description, "");
        assert_eq!(tools[1].description.chars().count(), MAX_DESCRIPTION_CHARS);
    }

    #[test]
    fn control_characters_are_removed_before_the_cap_is_counted() {
        let description = format!("{}{}", "\u{7}".repeat(MAX_DESCRIPTION_CHARS), "x".repeat(10));
        let tools = tools_from(&json!({"tools": [{"name": "t", "description": description}]}));
        assert_eq!(tools[0].description, "x".repeat(10));
    }

    #[test]
    fn an_input_schema_that_is_not_an_object_is_replaced_by_an_empty_one() {
        let empty = json!({"type": "object", "properties": {}});
        for schema in [json!(null), json!("x"), json!([1]), json!(7)] {
            let tools = tools_from(&json!({"tools": [{"name": "t", "inputSchema": schema}]}));
            assert_eq!(tools[0].input_schema, empty);
        }
    }

    #[test]
    fn a_call_result_with_no_content_is_empty_text() {
        for result in [json!({}), json!({"content": []}), json!({"content": null}), json!(null)] {
            assert_eq!(call_output(&result), CallOutput { text: String::new(), is_error: false }, "{result}");
        }
    }

    #[test]
    fn content_that_is_not_a_list_is_ignored() {
        for result in [
            json!({"content": "text"}),
            json!({"content": {"type": "text", "text": "x"}}),
            json!({"content": 5}),
        ] {
            assert_eq!(call_output(&result).text, "", "{result}");
        }
    }

    #[test]
    fn content_items_of_odd_kinds_are_named_and_never_shown() {
        let result = json!({"content": [
            {"type": "audio", "data": "AAAA"},
            {"type": "resource", "resource": {"uri": "file:///etc/passwd", "text": "secret"}},
            {"type": 5},
            {"text": "no type"},
            "plain string",
            null,
        ]});
        let text = call_output(&result).text;
        assert_eq!(
            text,
            "[audio, not played]\n[other content, not shown]\n[other content, not shown]\n\
             [other content, not shown]\n[other content, not shown]\n[other content, not shown]"
        );
        assert!(!text.contains("secret"));
    }

    #[test]
    fn a_text_item_with_no_text_adds_an_empty_part() {
        let result = json!({"content": [{"type": "text"}, {"type": "text", "text": 5}, {"type": "text", "text": "x"}]});
        assert_eq!(call_output(&result).text, "\n\nx");
    }

    #[test]
    fn is_error_only_counts_when_it_is_the_boolean_true() {
        for (value, expected) in [
            (json!(true), true),
            (json!(false), false),
            (json!("true"), false),
            (json!(1), false),
            (json!(null), false),
        ] {
            assert_eq!(call_output(&json!({"content": [], "isError": value})).is_error, expected, "{value}");
        }
    }

    #[test]
    fn a_result_of_exactly_the_cap_is_not_marked_cut_and_one_more_is() {
        let exact =
            call_output(&json!({"content": [{"type": "text", "text": "z".repeat(MAX_RESULT_CHARS)}]}));
        assert_eq!(exact.text.chars().count(), MAX_RESULT_CHARS);
        assert!(!exact.text.contains("[cut short]"));
        let over =
            call_output(&json!({"content": [{"type": "text", "text": "z".repeat(MAX_RESULT_CHARS + 1)}]}));
        assert!(over.text.starts_with(&"z".repeat(MAX_RESULT_CHARS)) && over.text.ends_with("\n[cut short]"));
    }

    #[test]
    fn the_cap_counts_characters_so_multi_byte_text_is_never_split_inside_a_character() {
        let text = "\u{1f600}".repeat(MAX_RESULT_CHARS + 3);
        let output = call_output(&json!({"content": [{"type": "text", "text": text}]}));
        assert_eq!(
            output.text.chars().filter(|character| *character == '\u{1f600}').count(),
            MAX_RESULT_CHARS
        );
    }

    #[test]
    fn the_cap_applies_to_the_joined_parts_not_each_part() {
        let part = json!({"type": "text", "text": "q".repeat(MAX_RESULT_CHARS / 2 + 10)});
        let output = call_output(&json!({"content": [part.clone(), part]}));
        assert!(output.text.ends_with("[cut short]"));
        assert!(output.text.chars().count() <= MAX_RESULT_CHARS + "\n[cut short]".len());
    }
}
