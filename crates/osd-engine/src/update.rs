//! Finds out whether a newer release exists.
//!
//! One request per launch goes to the project's public release page on GitHub. It carries
//! nothing about the person or the session: no key, no identifier, only a fixed client name.

use serde_json::Value;
use std::time::Duration;

/// Where the latest release is described.
const LATEST_RELEASE: &str = "https://api.github.com/repos/OpenSkyDrive/openskydrive/releases/latest";
/// The page a person is sent to for a newer version.
pub const RELEASES_PAGE: &str = "https://github.com/OpenSkyDrive/openskydrive/releases/latest";
/// A slow answer is not worth waiting for: the notice is a courtesy.
const TIMEOUT: Duration = Duration::from_secs(5);
/// Longest version text accepted from the service.
const MAX_VERSION_CHARS: usize = 24;

/// A release version: up to three numbers separated by dots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Version([u32; 3]);

/// Reads `1.2.3`, `v1.2.3`, `1.2` or `1`. Anything else, such as a pre-release with a
/// suffix, is not a version this code compares.
fn parse(text: &str) -> Option<Version> {
    let text = text.strip_prefix('v').unwrap_or(text);
    if text.is_empty() || text.chars().count() > MAX_VERSION_CHARS {
        return None;
    }
    let mut numbers = [0_u32; 3];
    let mut parts = text.split('.');
    for number in &mut numbers {
        match parts.next() {
            Some(part) if !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()) => {
                *number = part.parse().ok()?;
            }
            Some(_) => return None,
            None => break,
        }
    }
    parts.next().is_none().then_some(Version(numbers))
}

/// The version named by `tag`, in plain form, when it is newer than `current`.
///
/// The text returned is built from the parsed numbers, never copied from `tag`, so nothing
/// the service sends can end up in the menu other than digits and dots.
pub fn newer_version(current: &str, tag: &str) -> Option<String> {
    let latest = parse(tag)?;
    let Version([major, minor, patch]) = latest;
    (latest > parse(current)?).then(|| format!("{major}.{minor}.{patch}"))
}

/// Asks GitHub for the latest release and returns its version when it is newer than
/// `current`. Blocks for at most a few seconds. Every failure reads as "nothing newer":
/// being offline must never get in the way of a session.
pub fn check(current: &str) -> Option<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        // Only the fixed address is ever asked.
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    let mut response = agent
        .get(LATEST_RELEASE)
        .header("User-Agent", "openskydrive")
        .header("Accept", "application/vnd.github+json")
        .call()
        .ok()?;
    if response.status().as_u16() != 200 {
        return None;
    }
    let body: Value = response.body_mut().read_json().ok()?;
    newer_version(current, body["tag_name"].as_str()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_release_is_reported_in_plain_form() {
        assert_eq!(newer_version("0.1.0", "v0.2.0").as_deref(), Some("0.2.0"));
        assert_eq!(newer_version("0.1.0", "0.1.1").as_deref(), Some("0.1.1"));
        assert_eq!(newer_version("0.9.9", "v1").as_deref(), Some("1.0.0"));
        assert_eq!(newer_version("0.1.9", "v0.1.10").as_deref(), Some("0.1.10"), "numbers, not text");
    }

    #[test]
    fn the_same_or_an_older_release_is_not_reported() {
        assert_eq!(newer_version("0.2.0", "v0.2.0"), None);
        assert_eq!(newer_version("0.2.0", "v0.1.9"), None);
        assert_eq!(newer_version("1.0.0", "0.99.99"), None);
    }

    #[test]
    fn tags_that_are_not_plain_versions_are_ignored() {
        for tag in [
            "",
            "v",
            "latest",
            "v1.2.3-beta",
            "1.2.3.4",
            "1..2",
            "1.2.",
            "v1.2.x",
            "v-1.0.0",
            "+1.0.0",
            " 1.0.0",
            "9999999999.0.0",
            "<b>9.9.9</b>",
            "9.9.9\nQuit OpenSkyDrive",
            "1.2.3.4.5.6.7.8.9.10.11.12.13",
        ] {
            assert_eq!(newer_version("0.1.0", tag), None, "{tag:?}");
        }
    }

    #[test]
    fn an_unreadable_current_version_reports_nothing() {
        assert_eq!(newer_version("unknown", "v9.9.9"), None);
        assert_eq!(newer_version("", "v9.9.9"), None);
    }

    #[test]
    fn the_length_limit_counts_characters_after_the_optional_v() {
        let at_limit = format!("1.0.{}2", "0".repeat(19));
        assert_eq!(at_limit.chars().count(), MAX_VERSION_CHARS);
        assert_eq!(newer_version("0.1.0", &at_limit).as_deref(), Some("1.0.2"));
        assert_eq!(newer_version("0.1.0", &format!("v{at_limit}")).as_deref(), Some("1.0.2"));
        let over_limit = format!("1.0.{}2", "0".repeat(20));
        assert_eq!(newer_version("0.1.0", &over_limit), None);
        assert_eq!(newer_version("0.1.0", &format!("v{over_limit}")), None);
    }

    #[test]
    fn parts_up_to_u32_max_are_read_and_larger_ones_are_ignored() {
        assert_eq!(newer_version("0.1.0", "4294967295.0.0").as_deref(), Some("4294967295.0.0"));
        assert_eq!(newer_version("0.0.0", "0.0.4294967295").as_deref(), Some("0.0.4294967295"));
        assert_eq!(newer_version("0.1.0", "4294967296.0.0"), None);
        assert_eq!(newer_version("0.1.0", "1.4294967296.0"), None);
        assert_eq!(newer_version("0.1.0", "1.0.4294967296"), None);
    }

    #[test]
    fn leading_zeros_are_dropped_from_the_reported_version() {
        assert_eq!(newer_version("0.1.0", "v01.002.0003").as_deref(), Some("1.2.3"));
        assert_eq!(newer_version("1.2.3", "v01.002.0003"), None);
    }

    #[test]
    fn a_doubled_or_capital_v_and_stray_whitespace_are_ignored() {
        for tag in [
            "vv1.0.0",
            "V1.0.0",
            "v v1.0.0",
            "v 1.0.0",
            "1.0.0 ",
            "1.0.0\n",
            "1.0.0\r\n",
            "\n1.0.0",
            "\t1.0.0",
            "1 .0.0",
            "1.0.0\0",
        ] {
            assert_eq!(newer_version("0.1.0", tag), None, "{tag:?}");
        }
    }

    #[test]
    fn digits_from_other_scripts_are_not_versions() {
        for tag in [
            "\u{661}.\u{660}.\u{660}",
            "v\u{661}.0.0",
            "\u{FF11}.0.0",
            "1.\u{FF10}.0",
            "1.0.\u{FF10}",
            "1\u{FF0E}0\u{FF0E}0",
            "\u{0967}.0.0",
        ] {
            assert_eq!(newer_version("0.1.0", tag), None, "{tag:?}");
        }
    }

    #[test]
    fn whatever_the_service_sends_only_digits_and_two_dots_come_out() {
        let hostile = [
            "v1.2.3",
            "1",
            "1.2",
            "v9",
            "00.00.01",
            "1.0.0\nQuit",
            "<script>1.0.0",
            "1.0.0%0a",
            "\u{661}.0.0",
            "\u{FF11}.0.0",
            "v1.2.3\u{202E}",
            "1.2.3\u{200B}",
            "+1.0.0",
            "-1.0.0",
            "1e3.0.0",
            "0x10.0.0",
            "1_0.0.0",
            "{1}.0.0",
            "1.0.0-rc.1",
            "1.0.0+build",
            "..",
            "...",
            ".1.0",
            "v.",
            "\u{1F600}",
            "4294967295.4294967295.4294967295",
            "99999999999999999999",
            "1.0.0\u{0}",
            "١٢٣",
            "v١.٠.٠",
        ];
        let mut some_count = 0;
        for tag in hostile {
            if let Some(version) = newer_version("0.0.0", tag) {
                some_count += 1;
                assert!(
                    version.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.'),
                    "{tag:?} gave {version:?}"
                );
                assert_eq!(version.matches('.').count(), 2, "{tag:?} gave {version:?}");
                assert!(version.split('.').all(|part| !part.is_empty()), "{tag:?} gave {version:?}");
            }
        }
        assert!(some_count >= 4, "the loop must exercise accepted tags too");
    }

    #[test]
    fn a_higher_major_beats_minor_and_a_higher_minor_beats_patch() {
        assert_eq!(newer_version("1.9.9", "2.0.0").as_deref(), Some("2.0.0"));
        assert_eq!(newer_version("1.2.9", "1.3.0").as_deref(), Some("1.3.0"));
        assert_eq!(newer_version("1.2.3", "1.2.4").as_deref(), Some("1.2.4"));
        assert_eq!(newer_version("2.0.0", "1.99.99"), None);
        assert_eq!(newer_version("1.3.0", "1.2.99"), None);
        assert_eq!(newer_version("1.2.3", "1.2.2"), None);
    }
}
