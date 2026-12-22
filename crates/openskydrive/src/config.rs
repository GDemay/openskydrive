//! Persistent JSON application configuration (`~/Library/Application Support/OpenSkyDrive/config.json`)
//! and validation for custom protected-app bundle IDs.
//!
//! Precedence is strictly: explicit CLI flags > `config.json` > built-in defaults, so opening
//! OpenSkyDrive from Finder honours every configured preference automatically.

use crate::settings;
use osd_engine::language::Language;
use osd_engine::provider::Provider;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// Config filename inside `~/Library/Application Support/OpenSkyDrive`.
pub const FILE_NAME: &str = "config.json";

/// Maximum custom protected-app bundle-ID prefixes accepted in configuration.
pub const MAX_PROTECTED_APPS: usize = 64;

/// Allowed picture width range in configuration.
const MIN_PICTURE_WIDTH: u32 = 320;
const MAX_PICTURE_WIDTH: u32 = 3840;

/// User configuration loaded from `config.json`. Every field is optional.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct AppConfig {
    /// Model provider (`openai` or `gemini`).
    pub provider: Option<Provider>,
    /// Realtime model override.
    pub model: Option<String>,
    /// Voice override.
    pub voice: Option<String>,
    /// Default spoken/transcribed language (`auto`, `en`, `fr`, ...).
    pub language: Option<Language>,
    /// Picture width in pixels (`320..=3840`).
    pub picture_width: Option<u32>,
    /// Idle screen-watch interval in seconds (`>= 0.0`).
    pub watch_seconds: Option<f64>,
    /// Initial display selector (`main`, `1`, `2`, ...).
    pub display: Option<String>,
    /// Vision locator model override (empty string disables lookups).
    pub locator_model: Option<String>,
    /// Lesson planner model override (empty string disables lessons).
    pub lesson_model: Option<String>,
    /// Lesson planner reasoning effort (`default`, `low`, `medium`, `high`).
    pub lesson_effort: Option<String>,
    /// Whether wake-word mode is enabled by default.
    pub wake_word: Option<bool>,
    /// Custom wake phrase.
    pub wake_phrase: Option<String>,
    /// Whether the right-Option push-to-wake key is enabled.
    pub talk_key: Option<bool>,
    /// Hide the agent cursor by default.
    pub no_cursor: Option<bool>,
    /// Disable acoustic echo cancellation by default.
    pub no_echo_cancellation: Option<bool>,
    /// Disable session logs by default.
    pub no_log: Option<bool>,
    /// Skip the startup update check.
    pub no_update_check: Option<bool>,
    /// Path to an MCP server configuration JSON file.
    pub mcp_config: Option<PathBuf>,
    /// Start in observe-only (hands-off) mode.
    pub observe_only: Option<bool>,
    /// Additional macOS bundle-ID prefixes excluded from captures and refused for input.
    pub protected_apps: Vec<String>,
}

/// Default config path (`~/Library/Application Support/OpenSkyDrive/config.json`).
pub fn default_path() -> Option<PathBuf> {
    settings::path(FILE_NAME)
}

/// Validates a custom protected-app bundle-ID prefix (for example `com.acme.vault` or
/// `com.mybank.`). Rejects empty values, control/non-ASCII characters, and overly broad
/// prefixes like `com.` that would block unrelated system or user apps.
///
/// # Errors
/// Returns a clear explanation when `entry` is not a valid bundle-ID prefix.
pub fn validate_protected_app(entry: &str) -> Result<String, String> {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return Err("protected app bundle ID cannot be empty".to_owned());
    }
    if trimmed.len() > 128 {
        return Err(format!("protected app `{trimmed}` is longer than 128 characters"));
    }
    if !trimmed.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_')) {
        return Err(format!(
            "protected app `{trimmed}` may only contain ASCII letters, digits, `.`, `-`, and `_`"
        ));
    }
    if trimmed.starts_with('.') || trimmed.contains("..") {
        return Err(format!("protected app `{trimmed}` has an empty dot-separated segment"));
    }
    let segments: Vec<&str> = trimmed.trim_end_matches('.').split('.').collect();
    if segments.len() < 2 || segments.iter().any(|segment| segment.is_empty()) {
        return Err(format!(
            "protected app `{trimmed}` must have at least two dot-separated segments (such as `com.example.app`)"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Parses and validates a `config.json` document. Unknown keys are rejected so typos fail
/// loudly rather than being silently ignored.
///
/// # Errors
/// Returns a human-readable error naming the offending field.
pub fn parse(text: &str) -> Result<AppConfig, String> {
    let root: Value = serde_json::from_str(text).map_err(|error| format!("invalid JSON: {error}"))?;
    let object = root.as_object().ok_or_else(|| "config root must be a JSON object".to_owned())?;
    let mut config = AppConfig::default();

    for (key, value) in object {
        match key.as_str() {
            "provider" => {
                let raw = expect_str(key, value)?;
                config.provider = Some(
                    Provider::from_word(raw)
                        .ok_or_else(|| format!("`provider` must be `openai` or `gemini`, got `{raw}`"))?,
                );
            }
            "model" => config.model = Some(expect_non_empty_str(key, value)?),
            "voice" => config.voice = Some(expect_non_empty_str(key, value)?),
            "language" => {
                let raw = expect_str(key, value)?;
                config.language = Some(Language::from_word(raw).ok_or_else(|| {
                    format!(
                        "`language` must be one of `auto`, `en`, `fr`, `es`, `de`, `it`, `pt`, `nl`, `ja`, `ko`, `zh`, got `{raw}`"
                    )
                })?);
            }
            "picture_width" => {
                let number = value
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|width| (MIN_PICTURE_WIDTH..=MAX_PICTURE_WIDTH).contains(width))
                    .ok_or_else(|| {
                        format!(
                            "`picture_width` must be an integer between {MIN_PICTURE_WIDTH} and {MAX_PICTURE_WIDTH}"
                        )
                    })?;
                config.picture_width = Some(number);
            }
            "watch_seconds" => {
                let seconds = value
                    .as_f64()
                    .filter(|s| s.is_finite() && *s >= 0.0)
                    .ok_or_else(|| "`watch_seconds` must be a finite number >= 0".to_owned())?;
                config.watch_seconds = Some(seconds);
            }
            "display" => config.display = Some(expect_non_empty_str(key, value)?),
            "locator_model" => config.locator_model = Some(expect_str(key, value)?.to_owned()),
            "lesson_model" => config.lesson_model = Some(expect_str(key, value)?.to_owned()),
            "lesson_effort" => config.lesson_effort = Some(expect_non_empty_str(key, value)?),
            "wake_word" => config.wake_word = Some(expect_bool(key, value)?),
            "wake_phrase" => config.wake_phrase = Some(expect_non_empty_str(key, value)?),
            "talk_key" => config.talk_key = Some(expect_bool(key, value)?),
            "no_cursor" => config.no_cursor = Some(expect_bool(key, value)?),
            "no_echo_cancellation" => config.no_echo_cancellation = Some(expect_bool(key, value)?),
            "no_log" => config.no_log = Some(expect_bool(key, value)?),
            "no_update_check" => config.no_update_check = Some(expect_bool(key, value)?),
            "mcp_config" => config.mcp_config = Some(PathBuf::from(expect_non_empty_str(key, value)?)),
            "observe_only" => config.observe_only = Some(expect_bool(key, value)?),
            "protected_apps" => {
                let array = value
                    .as_array()
                    .ok_or_else(|| "`protected_apps` must be an array of bundle ID strings".to_owned())?;
                if array.len() > MAX_PROTECTED_APPS {
                    return Err(format!("`protected_apps` may contain at most {MAX_PROTECTED_APPS} entries"));
                }
                let mut parsed = Vec::with_capacity(array.len());
                for item in array {
                    let raw =
                        item.as_str().ok_or_else(|| "`protected_apps` entries must be strings".to_owned())?;
                    parsed.push(validate_protected_app(raw)?);
                }
                config.protected_apps = parsed;
            }
            unknown => return Err(format!("unknown config key `{unknown}`")),
        }
    }
    Ok(config)
}

fn expect_str<'a>(key: &str, value: &'a Value) -> Result<&'a str, String> {
    value.as_str().ok_or_else(|| format!("`{key}` must be a string"))
}

fn expect_non_empty_str(key: &str, value: &Value) -> Result<String, String> {
    let raw = expect_str(key, value)?.trim();
    if raw.is_empty() {
        return Err(format!("`{key}` cannot be empty"));
    }
    Ok(raw.to_owned())
}

fn expect_bool(key: &str, value: &Value) -> Result<bool, String> {
    value.as_bool().ok_or_else(|| format!("`{key}` must be true or false"))
}

/// Loads `config.json` from `path`. Returns `Ok(None)` when the file does not exist.
///
/// # Errors
/// Returns a readable message if the file exists but cannot be read or fails validation.
pub fn load_from(path: &Path) -> Result<Option<AppConfig>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("could not read {}: {error}", path.display())),
    };
    parse(&text).map(Some).map_err(|error| format!("{}: {error}", path.display()))
}

/// Loads `config.json` from the default Application Support location.
///
/// # Errors
/// Returns a readable message if the file exists but is invalid.
pub fn load() -> Result<Option<AppConfig>, String> {
    let Some(path) = default_path() else {
        return Ok(None);
    };
    load_from(&path)
}

/// Pretty-prints a starter `config.json` with sensible defaults.
pub fn starter_json() -> String {
    let starter = json!({
        "provider": "openai",
        "language": "en",
        "observe_only": false,
        "protected_apps": []
    });
    let mut text = serde_json::to_string_pretty(&starter).unwrap_or_else(|_| "{}".to_owned());
    text.push('\n');
    text
}

/// Writes a starter `config.json` at `path` (atomically via [`settings::write_current_at`]).
/// Refuses to overwrite an existing file unless `force` is true.
///
/// # Errors
/// Returns an error if the file already exists (without `force`) or cannot be written.
pub fn init_at(path: &Path, force: bool) -> Result<(), String> {
    if path.exists() && !force {
        return Err(format!("{} already exists (pass `--force` to overwrite it)", path.display()));
    }
    let content = starter_json();
    settings::write_current_at(path, || content)
        .map_err(|error| format!("could not write {}: {error}", path.display()))
}

impl AppConfig {
    /// Serializes populated fields as formatted JSON for `openskydrive config show`.
    pub fn to_pretty_json(&self) -> String {
        let mut map = Map::new();
        if let Some(provider) = self.provider {
            map.insert("provider".to_owned(), json!(provider.word()));
        }
        if let Some(model) = &self.model {
            map.insert("model".to_owned(), json!(model));
        }
        if let Some(voice) = &self.voice {
            map.insert("voice".to_owned(), json!(voice));
        }
        if let Some(language) = self.language {
            map.insert("language".to_owned(), json!(language.word()));
        }
        if let Some(width) = self.picture_width {
            map.insert("picture_width".to_owned(), json!(width));
        }
        if let Some(seconds) = self.watch_seconds {
            map.insert("watch_seconds".to_owned(), json!(seconds));
        }
        if let Some(display) = &self.display {
            map.insert("display".to_owned(), json!(display));
        }
        if let Some(locator) = &self.locator_model {
            map.insert("locator_model".to_owned(), json!(locator));
        }
        if let Some(lesson) = &self.lesson_model {
            map.insert("lesson_model".to_owned(), json!(lesson));
        }
        if let Some(effort) = &self.lesson_effort {
            map.insert("lesson_effort".to_owned(), json!(effort));
        }
        if let Some(wake) = self.wake_word {
            map.insert("wake_word".to_owned(), json!(wake));
        }
        if let Some(phrase) = &self.wake_phrase {
            map.insert("wake_phrase".to_owned(), json!(phrase));
        }
        if let Some(talk) = self.talk_key {
            map.insert("talk_key".to_owned(), json!(talk));
        }
        if let Some(no_cursor) = self.no_cursor {
            map.insert("no_cursor".to_owned(), json!(no_cursor));
        }
        if let Some(no_echo) = self.no_echo_cancellation {
            map.insert("no_echo_cancellation".to_owned(), json!(no_echo));
        }
        if let Some(no_log) = self.no_log {
            map.insert("no_log".to_owned(), json!(no_log));
        }
        if let Some(no_update) = self.no_update_check {
            map.insert("no_update_check".to_owned(), json!(no_update));
        }
        if let Some(mcp) = &self.mcp_config {
            map.insert("mcp_config".to_owned(), json!(mcp.display().to_string()));
        }
        if let Some(observe) = self.observe_only {
            map.insert("observe_only".to_owned(), json!(observe));
        }
        if !self.protected_apps.is_empty() {
            map.insert("protected_apps".to_owned(), json!(self.protected_apps));
        }
        let mut text = serde_json::to_string_pretty(&Value::Object(map)).unwrap_or_else(|_| "{}".to_owned());
        text.push('\n');
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_config_parses_and_round_trips() {
        let json = r#"{
            "provider": "gemini",
            "model": "gemini-4-live",
            "voice": "Aoede",
            "language": "fr",
            "picture_width": 1600,
            "watch_seconds": 3.5,
            "display": "2",
            "observe_only": true,
            "protected_apps": ["com.mybank.mac", "org.company.hr."]
        }"#;
        let parsed = parse(json).expect("valid config");
        assert_eq!(parsed.provider, Some(Provider::Gemini));
        assert_eq!(parsed.model.as_deref(), Some("gemini-4-live"));
        assert_eq!(parsed.voice.as_deref(), Some("Aoede"));
        assert_eq!(parsed.language, Some(Language::French));
        assert_eq!(parsed.picture_width, Some(1600));
        assert_eq!(parsed.watch_seconds, Some(3.5));
        assert_eq!(parsed.display.as_deref(), Some("2"));
        assert_eq!(parsed.observe_only, Some(true));
        assert_eq!(parsed.protected_apps, vec!["com.mybank.mac", "org.company.hr."]);

        let reparsed = parse(&parsed.to_pretty_json()).expect("round-trip");
        assert_eq!(reparsed, parsed);
    }

    #[test]
    fn starter_json_is_always_valid() {
        let config = parse(&starter_json()).expect("starter is valid");
        assert_eq!(config.provider, Some(Provider::OpenAi));
        assert_eq!(config.language, Some(Language::English));
        assert_eq!(config.observe_only, Some(false));
        assert!(config.protected_apps.is_empty());
    }

    #[test]
    fn unknown_keys_and_invalid_values_are_rejected() {
        for bad in [
            "[]",
            r#"{"unknown_key": true}"#,
            r#"{"provider": "anthropic"}"#,
            r#"{"language": "klingon"}"#,
            r#"{"picture_width": 100}"#,
            r#"{"picture_width": 9000}"#,
            r#"{"watch_seconds": -1}"#,
            r#"{"observe_only": "yes"}"#,
            r#"{"protected_apps": ["com."]}"#,
            r#"{"protected_apps": ["com"]}"#,
            r#"{"protected_apps": ["com..app"]}"#,
            r#"{"protected_apps": ["com.bad app"]}"#,
            r#"{"model": "   "}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad} should fail validation");
        }
    }

    #[test]
    fn validate_protected_app_accepts_bundle_ids_and_rejects_broad_or_bad_entries() {
        assert_eq!(validate_protected_app(" com.mybank.Desktop "), Ok("com.mybank.Desktop".to_owned()));
        assert_eq!(validate_protected_app("org.company.vault."), Ok("org.company.vault.".to_owned()));
        for bad in ["", "   ", "com", "com.", ".com.app", "com..app", "com.app name", "com.app/evil"] {
            assert!(validate_protected_app(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn init_and_load_from_temp_folder_respect_force_flag() {
        let home = crate::settings::tests::TempHome::new("config");
        let path = home.0.join("OpenSkyDrive").join(FILE_NAME);
        assert_eq!(load_from(&path), Ok(None));
        init_at(&path, false).expect("init fresh");
        assert!(init_at(&path, false).is_err(), "refuse overwrite without --force");
        init_at(&path, true).expect("init --force");
        let loaded = load_from(&path).expect("load ok").expect("present");
        assert_eq!(loaded.provider, Some(Provider::OpenAi));
    }
}
