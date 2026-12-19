//! Asks the service whether an API key is accepted, before a session is built on it.

use crate::realtime::ApiKey;
use serde_json::Value;
use std::time::Duration;
use ureq::http::HeaderValue;

/// A cheap request that needs nothing but a valid key.
const ENDPOINT: &str = "https://api.openai.com/v1/models";
/// A person is waiting on this answer.
const TIMEOUT: Duration = Duration::from_secs(8);

/// What the service said about a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyCheck {
    /// The key is accepted.
    Accepted,
    /// The service refused the key: it is wrong, revoked or expired.
    Refused,
    /// No answer about the key itself (no network, a busy service). The text says what
    /// happened. The key may well be fine.
    Unknown(String),
}

/// What an answer says about the key that was sent with the request. `body` is the
/// answer's JSON, when it could be read.
///
/// A 401 is not always a bad key: a restricted key that may not list models gets one too,
/// yet it may well open a voice session. Only an answer that names the key as invalid, or
/// one with no reason at all, counts as refused.
pub fn verdict(status: u16, body: Option<&Value>) -> KeyCheck {
    match status {
        200..=299 => KeyCheck::Accepted,
        401 => {
            let code = body.and_then(|body| body["error"]["code"].as_str());
            let message = body.and_then(|body| body["error"]["message"].as_str()).unwrap_or_default();
            let is_missing_permission =
                message.contains("insufficient permissions") || message.contains("Missing scopes");
            match code {
                Some("invalid_api_key") => KeyCheck::Refused,
                _ if is_missing_permission => {
                    KeyCheck::Unknown("the key may not list models, which this check needs".to_owned())
                }
                Some(_) => {
                    KeyCheck::Unknown("the service did not take the key, for another reason".to_owned())
                }
                None => KeyCheck::Refused,
            }
        }
        other => KeyCheck::Unknown(format!("the service answered {other}")),
    }
}

/// Asks the service about `api_key`. Blocks for at most a few seconds.
pub fn check(api_key: &ApiKey) -> KeyCheck {
    let auth = format!("Bearer {}", api_key.expose());
    if api_key.is_empty() || HeaderValue::from_str(&auth).is_err() {
        return KeyCheck::Refused;
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        // The key is never sent anywhere but the address above.
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    match agent.get(ENDPOINT).header("Authorization", &auth).call() {
        Ok(mut response) => {
            let status = response.status().as_u16();
            let body = response.body_mut().read_json::<Value>().ok();
            verdict(status, body.as_ref())
        }
        Err(ureq::Error::Timeout(_)) => KeyCheck::Unknown("the service took too long to answer".to_owned()),
        Err(_) => KeyCheck::Unknown("the service could not be reached".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    fn error(code: Option<&str>, message: &str) -> Value {
        json!({ "error": { "message": message, "type": "invalid_request_error", "code": code } })
    }

    #[test]
    fn only_a_401_says_the_key_is_refused() {
        assert_eq!(verdict(200, None), KeyCheck::Accepted);
        assert_eq!(verdict(204, None), KeyCheck::Accepted);
        assert_eq!(verdict(401, None), KeyCheck::Refused);
        for status in [301, 400, 403, 404, 429, 500, 503] {
            assert!(matches!(verdict(status, None), KeyCheck::Unknown(_)), "{status}");
        }
    }

    #[test]
    fn an_invalid_key_is_refused() {
        let body = error(Some("invalid_api_key"), "Incorrect API key provided: sk-test-*****6789.");
        assert_eq!(verdict(401, Some(&body)), KeyCheck::Refused);
    }

    #[test]
    fn a_restricted_key_is_not_called_wrong() {
        let body = error(
            None,
            "You have insufficient permissions for this operation. Missing scopes: api.model.read.",
        );
        assert!(matches!(verdict(401, Some(&body)), KeyCheck::Unknown(_)));
        let with_code = error(Some("missing_scope"), "Missing scopes: api.model.read");
        assert!(matches!(verdict(401, Some(&with_code)), KeyCheck::Unknown(_)));
    }

    #[test]
    fn another_named_401_is_not_called_wrong_and_an_unnamed_one_is() {
        let body = error(Some("account_deactivated"), "This account is deactivated.");
        assert!(matches!(verdict(401, Some(&body)), KeyCheck::Unknown(_)));
        assert_eq!(verdict(401, Some(&json!({ "error": { "message": "Unauthorized" } }))), KeyCheck::Refused);
        assert_eq!(verdict(401, Some(&json!("not an object"))), KeyCheck::Refused);
    }

    #[test]
    fn the_unknown_reason_never_quotes_the_answer() {
        // The answer to a wrong key quotes part of it; that text must not reach a dialog or a log.
        let body = error(Some("something_new"), "Incorrect API key provided: sk-test-*****6789.");
        let KeyCheck::Unknown(reason) = verdict(401, Some(&body)) else { panic!("unknown expected") };
        assert!(!reason.contains("sk-"), "{reason}");
    }

    #[test]
    fn empty_or_header_invalid_keys_are_refused_without_network() {
        for raw in ["", "   ", "sk-a\nb", "sk-é"] {
            assert_eq!(check(&ApiKey::new(raw)), KeyCheck::Refused, "{raw:?}");
        }
    }
}
