//! The parsing and encoding of the URL query strings of the web pages
//! ( the `target` parameter of / and /probe ). A small hand-rolled
//! replacement for the form_urlencoded of the `url` crate, so that the
//! dependency stays out of the build.

/// Parse a URL query string ( the part after the `?` ) into
/// ( key, value ) pairs, in the order of appearance: a leading `?` is
/// tolerated, the pairs are separated by `&` ( an empty part is
/// skipped ), the key and the value of a pair are separated by the
/// first `=` ( a missing `=` gives an empty value ), empty keys are
/// skipped, and percent escapes ( %XX ) and `+` ( space ) are decoded
/// in both the key and the value.
pub fn parse(query: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for part in query.trim_start_matches('?').split('&') {
        if part.is_empty() {
            continue;
        }
        let (key, value) = match part.split_once('=') {
            Some((k, v)) => (k, v),
            None => (part, ""),
        };
        let key = percent_decode(key);
        if key.is_empty() {
            continue;
        }
        pairs.push((key, percent_decode(value)));
    }
    pairs
}

/// The value of the first pair with the given key, if any ( e.g. the
/// `target` parameter ).
pub fn get(query: &str, key: &str) -> Option<String> {
    parse(query)
        .into_iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
}

/// The values of every pair with the given key, in the order of
/// appearance ( e.g. the repeatable `target` parameter of / ).
pub fn get_all(query: &str, key: &str) -> Vec<String> {
    parse(query)
        .into_iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v)
        .collect()
}

/// Decode percent escapes ( %XX ) and `+` ( space ) into a string.
/// Invalid escapes ( a `+`-less `%` or a `%` without two hex digits )
/// are kept as-is.
pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let (Some(hi), Some(lo)) = (hex_digit(bytes[i + 1]), hex_digit(bytes[i + 2]))
                else {
                    out.push(b'%');
                    i += 1;
                    continue;
                };
                out.push(hi * 16 + lo);
                i += 3;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encode a byte string for use in a query value: everything
/// except the unreserved characters ( A-Z, a-z, 0-9, `-`, `.`, `_`,
/// `*` ) is encoded as %XX ( uppercase hex ).
pub fn percent_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'*' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// The value of a hex digit ( upper- and lowercase ), if any.
fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

// -------------------------------------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_basic() {
        assert_eq!(
            parse("target=10.0.0.1&theme=dark"),
            vec![
                ("target".to_string(), "10.0.0.1".to_string()),
                ("theme".to_string(), "dark".to_string())
            ]
        );
    }

    #[test]
    fn test_parse_leading_question_mark_and_empty_parts() {
        assert_eq!(
            parse("?target=a&&theme=light&"),
            vec![
                ("target".to_string(), "a".to_string()),
                ("theme".to_string(), "light".to_string())
            ]
        );
        assert_eq!(parse(""), Vec::<(String, String)>::new());
        assert_eq!(parse("&"), Vec::<(String, String)>::new());
    }

    #[test]
    fn test_parse_key_without_value_and_empty_keys() {
        assert_eq!(
            parse("target=&flag"),
            vec![
                ("target".to_string(), String::new()),
                ("flag".to_string(), String::new())
            ]
        );
        // An empty key ( "=value" ) is skipped, like in the
        // form_urlencoded of the url crate ( a percent-encoded empty
        // key decodes to a non-empty key and is kept ).
        assert_eq!(parse("=value"), Vec::<(String, String)>::new());
        assert_eq!(
            parse("%3D=value&target=a"),
            vec![
                ("=".to_string(), "value".to_string()),
                ("target".to_string(), "a".to_string())
            ]
        );
    }

    #[test]
    fn test_parse_percent_and_plus_decoding() {
        assert_eq!(
            parse("target=10.0.0.1%3Alo&note=a+b%26c"),
            vec![
                ("target".to_string(), "10.0.0.1:lo".to_string()),
                ("note".to_string(), "a b&c".to_string())
            ]
        );
    }

    #[test]
    fn test_percent_decode_invalid_escapes_are_kept() {
        assert_eq!(percent_decode("a%41b"), "aAb");
        assert_eq!(percent_decode("a%"), "a%");
        assert_eq!(percent_decode("a%zz"), "a%zz");
        assert_eq!(percent_decode("a%4"), "a%4");
        assert_eq!(percent_decode("100%25"), "100%");
        assert_eq!(percent_decode("+"), " ");
    }

    #[test]
    fn test_percent_encode_roundtrip() {
        for text in [
            "10.0.0.1:lo",
            "a b&c=d",
            "switch,other",
            "-._*abcXYZ019",
            "ünïcode",
        ] {
            let encoded = percent_encode(text.as_bytes());
            assert!(!encoded.contains(' '));
            assert!(!encoded.contains('&'));
            assert!(!encoded.contains('='));
            assert_eq!(percent_decode(&encoded), text);
        }
        assert_eq!(percent_encode(b"a b&c"), "a%20b%26c");
        assert_eq!(percent_encode(b"a-b_c.d*e"), "a-b_c.d*e");
        assert_eq!(percent_encode(b""), "");
    }

    #[test]
    fn test_get_and_get_all() {
        assert_eq!(
            get("theme=dark&target=a", "theme"),
            Some("dark".to_string())
        );
        assert_eq!(get("theme=dark", "target"), None);
        assert_eq!(
            get_all("target=a&target=b&other=x&target=c", "target"),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
        assert_eq!(get_all("other=x", "target"), Vec::<String>::new());
    }
}
