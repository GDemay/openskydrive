//! The MCP configuration file: which servers to start and which of their tools the model
//! may use. Nothing here does I/O.
//!
//! ```json
//! {
//!   "servers": [{
//!     "name": "playwright",
//!     "command": "/opt/homebrew/bin/npx",
//!     "args": ["-y", "@playwright/mcp@0.0.88", "--isolated", "--headless"],
//!     "tools": ["browser_navigate", "browser_snapshot", "browser_click", "browser_type"],
//!     "ask_first": ["browser_type"]
//!   }]
//! }
//! ```
//!
//! Only the tools listed are offered to the model; there is no "all". `ask_first` names
//! tools that always wait for the person's click, on top of those whose arguments read as
//! risky.

use serde_json::Value;

/// Most servers one file may start.
pub const MAX_SERVERS: usize = 4;
/// Most tools one server may offer.
pub const MAX_TOOLS: usize = 32;
/// Longest server name: it becomes part of each tool's name for the model.
const MAX_NAME: usize = 20;
/// Longest tool name a server may use; with the server name it must fit the model's 64.
const MAX_TOOL_NAME: usize = 40;
/// Most arguments a command may take.
const MAX_ARGS: usize = 32;

/// One server to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// A short name, lower case letters, digits and `_`.
    pub name: String,
    /// The program, best given as an absolute path: an app started from the Finder has a
    /// short `PATH`.
    pub command: String,
    /// Its arguments, passed as they are, never through a shell.
    pub args: Vec<String>,
    /// The tools the model may use.
    pub tools: Vec<String>,
    /// Tools that always ask the person first.
    pub ask_first: Vec<String>,
}

/// The whole file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpConfig {
    /// The servers, in order.
    pub servers: Vec<ServerConfig>,
}

/// Why a configuration was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// The text is not JSON.
    #[error("the MCP configuration is not valid JSON: {0}")]
    NotJson(String),
    /// Something in it is missing or wrong.
    #[error("the MCP configuration is not usable: {0}")]
    Invalid(String),
}

fn invalid(reason: impl Into<String>) -> ConfigError {
    ConfigError::Invalid(reason.into())
}

/// Reads and checks a configuration.
///
/// # Errors
/// Returns why the text cannot be used; nothing is started from a file with any problem.
pub fn parse(text: &str) -> Result<McpConfig, ConfigError> {
    let value: Value = serde_json::from_str(text).map_err(|error| ConfigError::NotJson(error.to_string()))?;
    let servers = value
        .get("servers")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("it needs a \"servers\" list"))?;
    if servers.len() > MAX_SERVERS {
        return Err(invalid(format!("at most {MAX_SERVERS} servers")));
    }
    let servers = servers.iter().map(parse_server).collect::<Result<Vec<_>, _>>()?;
    for (index, server) in servers.iter().enumerate() {
        if servers[..index].iter().any(|other| other.name == server.name) {
            return Err(invalid(format!("the server name \"{}\" is used twice", server.name)));
        }
    }
    Ok(McpConfig { servers })
}

fn parse_server(value: &Value) -> Result<ServerConfig, ConfigError> {
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let name = text("name").ok_or_else(|| invalid("each server needs a \"name\""))?;
    // A `__` inside, or a `_` at either end, would blur where `server__tool` splits.
    if name.is_empty()
        || name.len() > MAX_NAME
        || name.contains("__")
        || name.starts_with('_')
        || name.ends_with('_')
        || !name
            .chars()
            .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_')
    {
        return Err(invalid(format!(
            "the server name \"{name}\" must be 1 to {MAX_NAME} lower case letters, digits or single _ inside"
        )));
    }
    let command =
        text("command").ok_or_else(|| invalid(format!("the server \"{name}\" needs a \"command\"")))?;
    if command.trim().is_empty() || command.contains('\0') {
        return Err(invalid(format!("the server \"{name}\" has an empty command")));
    }
    let args = strings(value.get("args"), &name, "args", MAX_ARGS, |_| true)?;
    let tools = strings(value.get("tools"), &name, "tools", MAX_TOOLS, is_tool_name)?;
    if tools.is_empty() {
        return Err(invalid(format!(
            "the server \"{name}\" must list the tools the model may use in \"tools\""
        )));
    }
    let ask_first = strings(value.get("ask_first"), &name, "ask_first", MAX_TOOLS, is_tool_name)?;
    if let Some(stray) = ask_first.iter().find(|tool| !tools.contains(tool)) {
        return Err(invalid(format!("\"{stray}\" in \"ask_first\" of \"{name}\" is not in its \"tools\"")));
    }
    Ok(ServerConfig { name, command, args, tools, ask_first })
}

/// A list of strings under `key`, each passing `is_valid`. A missing list is empty.
fn strings(
    value: Option<&Value>,
    server: &str,
    key: &str,
    most: usize,
    is_valid: fn(&str) -> bool,
) -> Result<Vec<String>, ConfigError> {
    let Some(value) = value else { return Ok(Vec::new()) };
    let items =
        value.as_array().ok_or_else(|| invalid(format!("\"{key}\" of \"{server}\" must be a list")))?;
    if items.len() > most {
        return Err(invalid(format!("\"{key}\" of \"{server}\" has more than {most} items")));
    }
    items
        .iter()
        .map(|item| match item.as_str() {
            Some(text) if is_valid(text) && !text.contains('\0') => Ok(text.to_owned()),
            _ => Err(invalid(format!("\"{key}\" of \"{server}\" has an item that is not allowed: {item}"))),
        })
        .collect()
}

/// True for a tool name the model's function names can carry.
pub fn is_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_TOOL_NAME
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_' || character == '-')
}

/// The name the model calls a server's tool by: `server__tool`.
pub fn function_name(server: &str, tool: &str) -> String {
    format!("{server}__{tool}")
}

/// The server and tool a function name stands for, if it has the `server__tool` form.
pub fn split_function_name(name: &str) -> Option<(&str, &str)> {
    name.split_once("__").filter(|(server, tool)| !server.is_empty() && is_tool_name(tool))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"{"servers":[{"name":"playwright","command":"/opt/homebrew/bin/npx",
        "args":["-y","@playwright/mcp@0.0.88"],"tools":["browser_navigate","browser_type"],
        "ask_first":["browser_type"]}]}"#;

    #[test]
    fn a_good_file_is_read_whole() {
        let config = parse(GOOD).expect("a good file");
        let server = &config.servers[0];
        assert_eq!(server.name, "playwright");
        assert_eq!(server.args, ["-y", "@playwright/mcp@0.0.88"]);
        assert_eq!(server.tools, ["browser_navigate", "browser_type"]);
        assert_eq!(server.ask_first, ["browser_type"]);
    }

    #[test]
    fn a_server_must_list_its_tools() {
        let error = parse(r#"{"servers":[{"name":"a","command":"x"}]}"#).expect_err("no tools");
        assert!(error.to_string().contains("must list the tools"), "{error}");
        assert!(parse(r#"{"servers":[{"name":"a","command":"x","tools":[]}]}"#).is_err());
    }

    #[test]
    fn bad_names_and_shapes_are_refused() {
        for text in [
            "not json",
            "{}",
            r#"{"servers":{}}"#,
            r#"{"servers":[{"name":"Bad Name","command":"x","tools":["t"]}]}"#,
            r#"{"servers":[{"name":"a","command":" ","tools":["t"]}]}"#,
            r#"{"servers":[{"name":"a","command":"x","tools":["has space"]}]}"#,
            r#"{"servers":[{"name":"a","command":"x","tools":["t"],"ask_first":["u"]}]}"#,
            r#"{"servers":[{"name":"a","command":"x","tools":["t"],"args":"-y"}]}"#,
            r#"{"servers":[{"name":"a","command":"x","tools":["t"]},{"name":"a","command":"y","tools":["t"]}]}"#,
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn function_names_join_and_split_on_a_double_underscore() {
        assert_eq!(function_name("playwright", "browser_click"), "playwright__browser_click");
        assert_eq!(split_function_name("playwright__browser_click"), Some(("playwright", "browser_click")));
        assert_eq!(split_function_name("act"), None);
        assert_eq!(split_function_name("__x"), None);
    }

    /// One server whose name and tools come from the caller, as JSON text.
    fn one_server(name: &str, tools: &str, extra: &str) -> String {
        format!(r#"{{"servers":[{{"name":"{name}","command":"x","tools":{tools}{extra}}}]}}"#)
    }

    #[test]
    fn an_empty_server_list_is_a_valid_file_that_starts_nothing() {
        assert_eq!(parse(r#"{"servers":[]}"#), Ok(McpConfig::default()));
    }

    #[test]
    fn at_most_max_servers_are_allowed() {
        let server = |index: usize| format!(r#"{{"name":"s{index}","command":"x","tools":["t"]}}"#);
        let file = |count: usize| {
            let servers: Vec<String> = (0..count).map(server).collect();
            format!(r#"{{"servers":[{}]}}"#, servers.join(","))
        };
        assert_eq!(parse(&file(MAX_SERVERS)).expect("at the limit").servers.len(), MAX_SERVERS);
        let error = parse(&file(MAX_SERVERS + 1)).expect_err("one too many");
        assert!(error.to_string().contains("at most"), "{error}");
    }

    #[test]
    fn at_most_max_tools_are_allowed_per_server() {
        let tools = |count: usize| {
            let names: Vec<String> = (0..count).map(|index| format!("\"t{index}\"")).collect();
            format!("[{}]", names.join(","))
        };
        assert!(parse(&one_server("a", &tools(MAX_TOOLS), "")).is_ok());
        let error = parse(&one_server("a", &tools(MAX_TOOLS + 1), "")).expect_err("one too many");
        assert!(error.to_string().contains("more than"), "{error}");
    }

    #[test]
    fn the_ask_first_list_has_the_same_size_limit() {
        let tools: Vec<String> = (0..=MAX_TOOLS).map(|index| format!("\"t{index}\"")).collect();
        let tools = format!("[{}]", tools.join(","));
        let extra = format!(r#","ask_first":{tools}"#);
        assert!(parse(&one_server("a", "[\"t0\"]", &extra)).is_err());
    }

    #[test]
    fn a_server_name_may_be_up_to_twenty_characters() {
        assert!(parse(&one_server(&"a".repeat(MAX_NAME), r#"["t"]"#, "")).is_ok());
        assert!(parse(&one_server(&"a".repeat(MAX_NAME + 1), r#"["t"]"#, "")).is_err());
        assert!(parse(&one_server("", r#"["t"]"#, "")).is_err());
    }

    #[test]
    fn server_names_with_capitals_dashes_dots_or_non_ascii_are_refused() {
        for name in ["Upper", "with-dash", "dot.ted", "caf\u{e9}", "sp ace", "a/b"] {
            assert!(parse(&one_server(name, r#"["t"]"#, "")).is_err(), "{name}");
        }
    }

    #[test]
    fn a_tool_name_may_be_up_to_forty_characters_and_may_use_a_dash() {
        let longest = format!("[\"{}\"]", "t".repeat(MAX_TOOL_NAME));
        assert!(parse(&one_server("a", &longest, "")).is_ok());
        let too_long = format!("[\"{}\"]", "t".repeat(MAX_TOOL_NAME + 1));
        assert!(parse(&one_server("a", &too_long, "")).is_err());
        assert!(parse(&one_server("a", r#"["list-items"]"#, "")).is_ok());
        assert!(parse(&one_server("a", r#"[""]"#, "")).is_err());
    }

    #[test]
    fn a_server_name_and_tool_name_at_their_limits_fit_the_models_function_name_limit() {
        let name = function_name(&"a".repeat(MAX_NAME), &"t".repeat(MAX_TOOL_NAME));
        assert!(name.len() <= 64, "{}", name.len());
    }

    #[test]
    fn nul_bytes_are_refused_in_commands_arguments_and_tools() {
        assert!(parse(r#"{"servers":[{"name":"a","command":"x\u0000y","tools":["t"]}]}"#).is_err());
        assert!(parse(&one_server("a", r#"["t"]"#, r#","args":["ok","bad\u0000arg"]"#)).is_err());
        assert!(parse(&one_server("a", r#"["t\u0000"]"#, "")).is_err());
        assert!(parse(&one_server("a\u{0}", r#"["t"]"#, "")).is_err());
    }

    #[test]
    fn at_most_max_args_are_allowed() {
        let args = |count: usize| {
            let items: Vec<String> = (0..count).map(|index| format!("\"{index}\"")).collect();
            format!(r#","args":[{}]"#, items.join(","))
        };
        assert!(parse(&one_server("a", r#"["t"]"#, &args(MAX_ARGS))).is_ok());
        assert!(parse(&one_server("a", r#"["t"]"#, &args(MAX_ARGS + 1))).is_err());
    }

    #[test]
    fn arguments_are_kept_exactly_including_empty_and_odd_ones() {
        let config = parse(&one_server("a", r#"["t"]"#, r#","args":["", "--flag=a b", "$(rm -rf ~)", "é"]"#))
            .expect("any text is a fine argument");
        assert_eq!(config.servers[0].args, ["", "--flag=a b", "$(rm -rf ~)", "\u{e9}"]);
    }

    #[test]
    fn items_that_are_not_strings_are_refused() {
        for extra in [r#","args":[1]"#, r#","args":[null]"#, r#","args":[["x"]]"#, r#","args":{"a":"b"}"#] {
            assert!(parse(&one_server("a", r#"["t"]"#, extra)).is_err(), "{extra}");
        }
        assert!(parse(&one_server("a", "[1]", "")).is_err());
        assert!(parse(&one_server("a", r#""t""#, "")).is_err());
        assert!(parse(&one_server("a", r#"["t"]"#, r#","ask_first":"t""#)).is_err());
    }

    #[test]
    fn a_name_or_command_of_the_wrong_type_is_refused() {
        assert!(parse(r#"{"servers":[{"name":1,"command":"x","tools":["t"]}]}"#).is_err());
        assert!(parse(r#"{"servers":[{"name":"a","command":null,"tools":["t"]}]}"#).is_err());
        assert!(parse(r#"{"servers":[{"name":"a","tools":["t"]}]}"#).is_err());
        assert!(parse(r#"{"servers":["a"]}"#).is_err());
        assert!(parse(r#"{"servers":[null]}"#).is_err());
    }

    #[test]
    fn a_command_of_only_whitespace_or_tabs_is_refused() {
        for command in ["", "  ", "\\t", "\\n "] {
            let text = format!(r#"{{"servers":[{{"name":"a","command":"{command}","tools":["t"]}}]}}"#);
            assert!(parse(&text).is_err(), "{command:?}");
        }
    }

    #[test]
    fn an_ask_first_tool_missing_from_tools_is_named_in_the_error() {
        let error = parse(&one_server("a", r#"["t"]"#, r#","ask_first":["t","other"]"#)).expect_err("stray");
        let message = error.to_string();
        assert!(message.contains("other") && message.contains("not in its"), "{message}");
    }

    #[test]
    fn duplicate_tools_in_the_list_are_kept_and_do_not_break_parsing() {
        let config = parse(&one_server("a", r#"["t","t"]"#, "")).expect("duplicates are harmless here");
        assert_eq!(config.servers[0].tools, ["t", "t"]);
    }

    #[test]
    fn duplicate_names_are_refused_even_when_not_next_to_each_other() {
        let text = r#"{"servers":[
            {"name":"a","command":"x","tools":["t"]},
            {"name":"b","command":"x","tools":["t"]},
            {"name":"a","command":"x","tools":["t"]}]}"#;
        let error = parse(text).expect_err("a twice");
        assert!(error.to_string().contains("used twice"), "{error}");
    }

    #[test]
    fn text_that_is_not_json_is_told_apart_from_a_bad_shape() {
        assert!(matches!(parse(""), Err(ConfigError::NotJson(_))));
        assert!(matches!(parse("{\"servers\":"), Err(ConfigError::NotJson(_))));
        assert!(matches!(parse("[]"), Err(ConfigError::Invalid(_))));
        assert!(matches!(parse("null"), Err(ConfigError::Invalid(_))));
    }

    #[test]
    fn is_tool_name_rejects_empty_spaces_and_non_ascii() {
        assert!(!is_tool_name(""));
        assert!(!is_tool_name("a b"));
        assert!(!is_tool_name("caf\u{e9}"));
        assert!(!is_tool_name("a\0"));
        assert!(is_tool_name("a-b_c9"));
    }

    #[test]
    fn splitting_odd_function_names_never_yields_an_empty_server_or_an_invalid_tool() {
        assert_eq!(split_function_name(""), None);
        assert_eq!(split_function_name("__"), None);
        assert_eq!(split_function_name("a__"), None, "an empty tool");
        assert_eq!(split_function_name("a__has space"), None);
        assert_eq!(split_function_name("a_b"), None, "one underscore is not the separator");
        assert_eq!(split_function_name("a__b__c"), Some(("a", "b__c")), "the first separator wins");
        assert_eq!(split_function_name("a__t\0"), None);
        assert_eq!(split_function_name(&format!("a__{}", "t".repeat(MAX_TOOL_NAME + 1))), None);
    }

    #[test]
    fn every_valid_server_and_tool_name_survives_a_join_and_split() {
        for (server, tool) in [("a", "_x"), ("my_server", "my_tool"), ("a_b", "t__u"), ("s1", "-")] {
            let joined = function_name(server, tool);
            assert_eq!(split_function_name(&joined), Some((server, tool)), "{joined}");
        }
    }

    #[test]
    fn server_names_that_would_blur_the_split_are_refused() {
        for name in ["a_", "_a", "a__b"] {
            let text = format!(r#"{{"servers":[{{"name":"{name}","command":"x","tools":["t"]}}]}}"#);
            assert!(parse(&text).is_err(), "{name}");
        }
    }
}
