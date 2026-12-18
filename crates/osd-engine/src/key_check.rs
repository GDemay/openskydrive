//! Asks the service whether an API key is accepted, before a session is built on it.

use crate::realtime::ApiKey;
use std::time::Duration;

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

/// What an HTTP status says about the key that was sent with the request.
pub fn verdict(status: u16) -> KeyCheck {
    match status {
        200..=299 => KeyCheck::Accepted,
        401 => KeyCheck::Refused,
        other => KeyCheck::Unknown(format!("the service answered {other}")),
    }
}

/// Asks the service about `api_key`. Blocks for at most a few seconds.
pub fn check(api_key: &ApiKey) -> KeyCheck {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        // The key is never sent anywhere but the address above.
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    match agent.get(ENDPOINT).header("Authorization", &format!("Bearer {}", api_key.expose())).call() {
        Ok(response) => verdict(response.status().as_u16()),
        Err(ureq::Error::Timeout(_)) => KeyCheck::Unknown("the service took too long to answer".to_owned()),
        Err(_) => KeyCheck::Unknown("the service could not be reached".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_401_says_the_key_is_refused() {
        assert_eq!(verdict(200), KeyCheck::Accepted);
        assert_eq!(verdict(204), KeyCheck::Accepted);
        assert_eq!(verdict(401), KeyCheck::Refused);
        for status in [301, 400, 403, 404, 429, 500, 503] {
            assert!(matches!(verdict(status), KeyCheck::Unknown(_)), "{status}");
        }
    }
}
