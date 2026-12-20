//! Web addresses for `open URL`: only plain http and https pages, checked before anything
//! opens them.

/// The longest address accepted.
pub const MAX_ADDRESS_CHARS: usize = 2000;

/// `text` as an address to open, with its scheme in lower case, or `None` when it is not a
/// plain http or https address with a host.
///
/// Refused: other schemes (`file:`, `javascript:`, app links), spaces and control
/// characters, backslashes, and a user name or password before the host
/// (`https://bank.com@other.site`), which hides where the address really goes.
pub fn web_address(text: &str) -> Option<String> {
    if text.is_empty()
        || text.chars().count() > MAX_ADDRESS_CHARS
        || text.chars().any(|character| {
            character.is_whitespace()
                || character.is_control()
                || is_invisible(character)
                || character == '\\'
        })
    {
        return None;
    }
    let (scheme, rest) = text.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return None;
    }
    let host = host_of(authority)?;
    let is_host = !host.is_empty()
        && !host.starts_with(['.', '-'])
        && host
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_'));
    is_host.then(|| format!("{scheme}://{rest}"))
}

/// Format characters that show nothing but change how text reads, such as zero-width
/// spaces and right-to-left overrides: an address holding one may not be what it looks like.
fn is_invisible(character: char) -> bool {
    matches!(
        character,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// The host in `authority`, without a port; `None` when the port is not a number.
fn host_of(authority: &str) -> Option<&str> {
    match authority.rsplit_once(':') {
        Some((host, port)) => {
            (port.bytes().all(|byte| byte.is_ascii_digit()) && port.parse::<u16>().is_ok()).then_some(host)
        }
        None => Some(authority),
    }
}

/// `address` as it may appear in logs: its scheme and host, because the path and query
/// can hold something private.
pub fn loggable_address(address: &str) -> String {
    let Some((scheme, rest)) = address.split_once("://") else { return "<address>".to_owned() };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let hidden = rest.chars().count() - host.chars().count();
    if hidden == 0 {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}/<{hidden} characters>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_web_addresses_are_accepted() {
        for address in [
            "https://duckduckgo.com",
            "https://duckduckgo.com/?q=ml+course",
            "http://127.0.0.1:8765/search.html",
            "https://lichess.org/#ai",
            "https://en.wikipedia.org/wiki/Rust_(programming_language)",
        ] {
            assert_eq!(web_address(address).as_deref(), Some(address), "{address}");
        }
        assert_eq!(web_address("HTTPS://Example.com/A").as_deref(), Some("https://Example.com/A"));
    }

    #[test]
    fn other_schemes_and_disguised_hosts_are_refused() {
        for address in [
            "",
            "example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://example.com",
            "x-apple.systempreferences://",
            "https://",
            "https:///path",
            "https://bank.com@other.site/login",
            "https://user:secret@example.com",
            "https://exa mple.com",
            "https://example.com/\u{7}",
            "https://example.com\\@other.site",
            "https://-example.com",
            "https://example.com:port/",
            "https://example.com:/",
            "https://exämple.com",
        ] {
            assert_eq!(web_address(address), None, "{address}");
        }
        assert_eq!(web_address(&format!("https://a.com/{}", "x".repeat(MAX_ADDRESS_CHARS))), None);
    }

    #[test]
    fn logs_keep_only_the_scheme_and_host() {
        assert_eq!(loggable_address("https://duckduckgo.com"), "https://duckduckgo.com");
        assert_eq!(
            loggable_address("https://mail.example.com/inbox?id=42"),
            "https://mail.example.com/<12 characters>"
        );
    }

    fn accepted(address: &str) -> bool {
        web_address(address).is_some()
    }

    #[test]
    fn ipv6_literal_hosts_are_refused_for_now() {
        for address in ["http://[::1]:8080/", "http://[::1]/", "https://[2001:db8::1]/"] {
            assert_eq!(web_address(address), None, "{address}");
        }
    }

    #[test]
    fn a_trailing_dot_and_punycode_hosts_are_accepted() {
        assert!(accepted("https://example.com."));
        assert!(accepted("https://xn--bcher-kva.example/"));
        assert!(!accepted("https://.example.com"));
    }

    #[test]
    fn an_at_sign_after_the_host_is_not_a_user_name() {
        assert!(accepted("https://example.com?q=a@b"));
        assert!(accepted("https://example.com#@evil"));
        assert!(accepted("https://example.com/path@x"));
        assert!(!accepted("https://example.com@evil.com"));
        assert!(!accepted("https://@example.com"));
    }

    #[test]
    fn a_percent_encoded_at_sign_in_the_host_is_refused() {
        assert_eq!(web_address("https://evil.com%40good.com"), None);
        assert_eq!(web_address("https://evil.com%2Fgood.com"), None);
    }

    #[test]
    fn percent_encoding_and_unicode_are_accepted_in_the_path() {
        assert!(accepted("https://example.com/a%20b"));
        assert!(accepted("https://example.com/caf\u{e9}/\u{4e2d}\u{6587}"));
    }

    #[test]
    fn the_scheme_is_lowered_and_the_rest_is_kept() {
        assert_eq!(web_address("hTTp://Example.com/A").as_deref(), Some("http://Example.com/A"));
        assert_eq!(web_address("hTTpS://x.org").as_deref(), Some("https://x.org"));
    }

    #[test]
    fn a_scheme_without_two_slashes_is_refused() {
        for address in ["https:/example.com", "https:example.com", "https//example.com", "http:///x"] {
            assert_eq!(web_address(address), None, "{address}");
        }
    }

    #[test]
    fn ports_must_be_one_to_five_digits() {
        // Ports are checked to be 0 to 65535.
        assert!(!accepted("https://example.com:65536"));
        assert!(!accepted("https://example.com:99999"));
        assert!(accepted("https://example.com:65535"));
        assert!(accepted("https://example.com:0"));
        assert!(accepted("https://example.com:0/x"));
        assert!(!accepted("https://example.com:100000"));
        assert!(!accepted("https://example.com:-1"));
        assert!(!accepted("https://example.com:80a"));
        assert!(!accepted("https://example.com:8 0"));
    }

    #[test]
    fn an_empty_host_is_refused_even_with_a_port() {
        for address in ["https://:80", "https://:80/path", "https://?q=1", "https://#frag"] {
            assert_eq!(web_address(address), None, "{address}");
        }
    }

    #[test]
    fn homograph_letters_in_the_host_are_refused() {
        // Cyrillic a, e and o look like Latin letters.
        assert_eq!(web_address("https://\u{430}pple.com"), None);
        assert_eq!(web_address("https://exampl\u{435}.com"), None);
        assert_eq!(web_address("https://g\u{43e}\u{43e}gle.com/"), None);
        assert_eq!(web_address("https://\u{ff45}xample.com"), None);
    }

    #[test]
    fn the_length_limit_is_two_thousand_characters_exactly() {
        let prefix = "https://a.com/";
        let exact = format!("{prefix}{}", "x".repeat(MAX_ADDRESS_CHARS - prefix.len()));
        assert_eq!(exact.chars().count(), MAX_ADDRESS_CHARS);
        assert!(accepted(&exact));
        assert_eq!(web_address(&format!("{exact}x")), None);
        let unicode_exact = format!("{prefix}{}", "\u{e9}".repeat(MAX_ADDRESS_CHARS - prefix.len()));
        assert!(accepted(&unicode_exact));
    }

    #[test]
    fn a_tab_or_newline_anywhere_is_refused() {
        for control in ['\t', '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{a0}', '\u{2028}', '\u{3000}'] {
            for address in [
                format!("{control}https://example.com"),
                format!("https{control}://example.com"),
                format!("https://exa{control}mple.com"),
                format!("https://example.com{control}"),
                format!("https://example.com/a{control}b"),
                format!("https://example.com?q={control}"),
            ] {
                assert_eq!(web_address(&address), None, "{address:?}");
            }
        }
    }

    #[test]
    fn invisible_characters_in_the_host_or_port_are_refused() {
        for invisible in ['\u{200b}', '\u{200d}', '\u{202e}', '\u{2066}', '\u{feff}'] {
            for address in [
                format!("https://exa{invisible}mple.com"),
                format!("https://example.com{invisible}/"),
                format!("https://example.com:80{invisible}"),
                format!("https://{invisible}example.com"),
            ] {
                assert_eq!(web_address(&address), None, "{address:?}");
            }
        }
    }

    #[test]
    fn invisible_characters_in_the_path_are_refused() {
        for invisible in ['\u{200b}', '\u{200d}', '\u{202e}', '\u{2066}', '\u{feff}'] {
            for address in [
                format!("https://example.com/a{invisible}b"),
                format!("https://example.com?q={invisible}"),
                format!("https://example.com#{invisible}"),
            ] {
                assert_eq!(web_address(&address), None, "{address:?}");
            }
        }
    }

    #[test]
    fn logs_for_a_query_or_fragment_without_a_path_still_hide_it() {
        assert_eq!(loggable_address("https://a.com?x=1"), "https://a.com/<4 characters>");
        assert_eq!(loggable_address("https://a.com#frag"), "https://a.com/<5 characters>");
        assert_eq!(loggable_address("https://a.com/"), "https://a.com/<1 characters>");
    }

    #[test]
    fn logs_count_a_non_ascii_path_in_characters_not_bytes() {
        // Three characters, six bytes, after the slash: "/" plus 3 = 4.
        assert_eq!(loggable_address("https://a.com/\u{e9}\u{e9}\u{e9}"), "https://a.com/<4 characters>");
    }

    #[test]
    fn logs_for_a_non_address_do_not_quote_it() {
        assert_eq!(loggable_address("secret words"), "<address>");
    }

    #[test]
    fn a_port_is_kept_in_the_logged_host() {
        assert_eq!(loggable_address("http://127.0.0.1:8765/x"), "http://127.0.0.1:8765/<2 characters>");
    }
}
