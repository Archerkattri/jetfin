//! Text redaction shared by crash reports and the production log.
//!
//! Redaction is fail-closed and token based. It is a second guard: callers log state names and
//! counts, never credentials, and the typed `Debug` impls of secret-carrying types are redacted
//! at the source.

/// Opaque runs at least this long are treated as tokens. Jellyfin access tokens and item ids
/// are both 32 hex characters and cannot be told apart, so both are redacted.
const OPAQUE_MIN_LEN: usize = 32;

/// Extra lowercase markers that only matter in free text (headers, cookies, JSON bodies). They
/// are not part of the settings-key denylist because they would refuse legitimate keys.
const EXTRA_KEY_MARKERS: &[&str] = &[
    "cookie",
    "passwd",
    "credential",
    "bearer",
    "secret",
    "api-key",
];

use std::borrow::Cow;

use crate::{has_scheme_separator, is_secret_like_key};

/// Replace token-like and URL-like text with markers, line by line.
///
/// Rules, applied to whitespace-separated tokens:
/// - terminal control characters are removed first; tab is kept;
/// - a token containing a URL marker becomes `[redacted-url]`;
/// - a token containing a credential marker and `=` or `:` becomes `[redacted]`, and every
///   later token on the same line is also redacted (fail closed: `Authorization: Bearer x`
///   loses the bearer value even though it has no marker of its own);
/// - a credential key split from its `=` or `:` by spaces redacts the value that follows
///   (`api_key = x`, `"api_key" : x`, `X-Api-Key : x`);
/// - a password word followed by a connector redacts the value
///   (`password is x`, `passphrase was x`);
/// - an opaque run of at least 32 letters, digits, `-` or `_` that mixes letters and digits
///   becomes `[redacted]`.
///
/// Line breaks and the spacing between kept tokens are preserved. If a credential assignment,
/// auth scheme or password connector has no inline value, the next line is redacted as its
/// continuation.
pub fn redact(text: &str) -> String {
    Redactor::default().redact(text)
}

/// Stateful line redactor for writers that receive one event in several physical lines.
///
/// Keeping this state with an event writer prevents a credential value on a later line from
/// escaping when each line is persisted separately.
#[derive(Default)]
pub struct Redactor {
    redact_continuation: bool,
}

impl Redactor {
    /// Redacts text while carrying an empty credential assignment across line boundaries.
    pub fn redact(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for (index, line) in text.split('\n').enumerate() {
            if index != 0 {
                out.push('\n');
            }
            let line = strip_controls(line);
            let (redacted, continues) = redact_line(line.as_ref(), self.redact_continuation);
            out.push_str(&redacted);
            self.redact_continuation = continues;
        }
        out
    }
}

/// Remove terminal control characters and complete ANSI escape sequences.
///
/// Tab is kept as ordinary indentation. Every other C0 control, DEL and the C1 range are
/// removed, so a control left on its own cannot style, move the cursor or overwrite text.
/// Escape sequences are dropped whole: removing only the `ESC` byte would leave parameters
/// such as `[31m` inside a key name and hide it from the marker checks. Carriage returns go
/// too, which normalizes CRLF input to LF.
fn strip_controls(line: &str) -> Cow<'_, str> {
    if !line.chars().any(is_terminal_control) {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len());
    let mut escape = Escape::None;
    for character in line.chars() {
        match escape {
            Escape::None => {
                if character == '\u{1b}' {
                    escape = Escape::Esc;
                } else if character == '\u{9b}' {
                    escape = Escape::Csi;
                } else if character == '\u{9d}' {
                    escape = Escape::Osc;
                } else if !is_terminal_control(character) {
                    out.push(character);
                }
            }
            Escape::Esc => match character {
                '[' => escape = Escape::Csi,
                ']' => escape = Escape::Osc,
                '\u{20}'..='\u{2f}' => {}
                '\u{30}'..='\u{7e}' => escape = Escape::None,
                _ => {
                    escape = Escape::None;
                    if !is_terminal_control(character) {
                        out.push(character);
                    }
                }
            },
            Escape::Csi => {
                if ('\u{40}'..='\u{7e}').contains(&character) {
                    escape = Escape::None;
                }
            }
            Escape::Osc => match character {
                '\u{7}' => escape = Escape::None,
                '\u{1b}' => escape = Escape::OscEsc,
                _ => {}
            },
            Escape::OscEsc => {
                escape = if character == '\\' {
                    Escape::None
                } else {
                    Escape::Osc
                };
            }
        }
    }
    Cow::Owned(out)
}

/// Where the escape scanner is inside a line.
#[derive(Clone, Copy)]
enum Escape {
    None,
    /// Saw `ESC`; the next byte selects the sequence type.
    Esc,
    /// Control sequence, ended by a byte in `0x40..=0x7e`.
    Csi,
    /// Operating system command, ended by BEL or `ESC \`.
    Osc,
    /// Saw `ESC` inside an OSC; a following `\` closes it.
    OscEsc,
}

fn is_terminal_control(character: char) -> bool {
    character.is_control() && character != '\t' && character != '\n'
}

fn redact_line(line: &str, redact_all: bool) -> (String, bool) {
    if redact_all {
        let line_tokens = tokens(line);
        // Empty lines and a scheme-only line (for example Authorization:, then Bearer, then
        // the value) do not consume the credential continuation. A non-empty value does.
        let continues = line_tokens.is_empty()
            || (line_tokens.len() == 1 && is_bare_scheme_word(line_tokens[0].1));
        let mut out = String::with_capacity(line.len());
        let mut last_end = 0;
        for (start, token) in line_tokens {
            out.push_str(&line[last_end..start]);
            out.push_str("[redacted]");
            last_end = start + token.len();
        }
        out.push_str(&line[last_end..]);
        return (out, continues);
    }

    let mut out = String::with_capacity(line.len());
    let mut rest_redacted = false;
    let mut redact_continuation = false;
    let mut pending_secret = false;
    let mut natural = NaturalPhase::None;
    let mut last_token: Option<&str> = None;
    let mut last_end = 0;
    for (start, token) in tokens(line) {
        out.push_str(&line[last_end..start]);
        last_end = start + token.len();
        let replacement = if rest_redacted {
            "[redacted]".to_owned()
        } else if pending_secret {
            // "api_key = value": the separator was its own token, so the value
            // that follows it is the secret. Redact the rest of the line too.
            pending_secret = false;
            rest_redacted = true;
            redact_continuation = is_bare_scheme_word(token) && line[last_end..].trim().is_empty();
            "[redacted]".to_owned()
        } else {
            let phase = std::mem::take(&mut natural);
            if phase == NaturalPhase::Value {
                // "password is value": a connector followed a password word.
                rest_redacted = true;
                // The value is here, so the next line is not its continuation. Only a bare
                // scheme word still has the real value ahead.
                redact_continuation =
                    is_bare_scheme_word(token) && line[last_end..].trim().is_empty();
                "[redacted]".to_owned()
            } else if has_scheme_separator(token) {
                "[redacted-url]".to_owned()
            } else if is_bare_scheme_word(token) {
                // "Bearer abc" and "Basic abc": the word is kept, everything after it is not.
                rest_redacted = true;
                redact_continuation = line[last_end..].trim().is_empty();
                token.to_owned()
            } else if is_assignment(token) && is_secret_key_text(token) {
                rest_redacted = true;
                redact_continuation = assignment_continues(token, &line[last_end..]);
                "[redacted]".to_owned()
            } else if phase == NaturalPhase::AfterPassword && is_natural_connector(token) {
                natural = NaturalPhase::Value;
                redact_continuation = line[last_end..].trim().is_empty();
                token.to_owned()
            } else if is_password_word(token) {
                natural = NaturalPhase::AfterPassword;
                token.to_owned()
            } else if is_assignment_separator(token) && last_token.is_some_and(is_secret_key_text) {
                // The key and its separator were split by spaces, for example
                // `api_key = ...`, `"api_key" : ...` or `X-Api-Key : ...`.
                pending_secret = true;
                redact_continuation = line[last_end..].trim().is_empty();
                token.to_owned()
            } else if last_token.is_some_and(is_secret_key_text)
                && let Some(separator) = attached_assignment_separator(token)
            {
                // The key was split from its separator, but the value is attached to it:
                // `api_key =value`, `X-Api-Key :value` or `"api_key" :"value"`.
                rest_redacted = true;
                redact_continuation = assignment_continues(token, &line[last_end..]);
                format!("{separator}[redacted]")
            } else if token
                .split(|character: char| {
                    !(character.is_ascii_alphanumeric() || character == '-' || character == '_')
                })
                .any(is_opaque_token)
            {
                "[redacted]".to_owned()
            } else {
                token.to_owned()
            }
        };
        out.push_str(&replacement);
        last_token = Some(token);
    }
    out.push_str(&line[last_end..]);
    (out, redact_continuation)
}

/// Whether a credential assignment ends at the line boundary, with its value on the next line.
fn assignment_continues(token: &str, rest: &str) -> bool {
    match token.split_once(['=', ':']) {
        Some((_, "")) => has_only_optional_scheme_word(rest),
        Some((_, value)) => is_bare_scheme_word(value) && rest.trim().is_empty(),
        None => false,
    }
}

/// An empty credential field followed by only `Bearer` or `Basic` still has its value ahead.
fn has_only_optional_scheme_word(rest: &str) -> bool {
    let mut words = rest.split_whitespace();
    match words.next() {
        None => true,
        Some(word) => is_bare_scheme_word(word) && words.next().is_none(),
    }
}

/// Whitespace-separated tokens with their byte offsets.
fn tokens(line: &str) -> Vec<(usize, &str)> {
    let mut found = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in line.char_indices() {
        match (c.is_whitespace(), start) {
            (false, None) => start = Some(i),
            (true, Some(s)) => {
                found.push((s, &line[s..i]));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        found.push((s, &line[s..]));
    }
    found
}

fn is_opaque_token(token: &str) -> bool {
    token.len() >= OPAQUE_MIN_LEN
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && token.chars().any(|c| c.is_ascii_digit())
        && token.chars().any(|c| c.is_ascii_alphabetic())
}

fn is_assignment(token: &str) -> bool {
    token.contains('=') || token.contains(':')
}

/// A standalone `=` or `:` between a key and its value.
fn is_assignment_separator(token: &str) -> bool {
    token == "=" || token == ":"
}

/// The leading `=` or `:` of a token that carries its value attached, for example `=value`.
fn attached_assignment_separator(token: &str) -> Option<char> {
    let mut characters = token.chars();
    match characters.next() {
        Some(separator @ ('=' | ':')) if characters.next().is_some() => Some(separator),
        _ => None,
    }
}

/// True when `key` looks like a credential name, with or without an attached separator.
///
/// Used for `key=value`, `key = value`, `"key":value` and header lines. The key is
/// percent-decoded first so `api%5Fkey=...` is caught.
fn is_secret_key_text(key: &str) -> bool {
    let decoded = percent_decode(key);
    if is_secret_like_key(&decoded) {
        return true;
    }
    let lower = decoded.to_ascii_lowercase();
    if EXTRA_KEY_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return true;
    }
    // Jellyfin's AuthenticateByName body carries the password in a field named "Pw".
    let trimmed = lower.trim_start_matches(['{', '[', ',', '"', '\'']);
    trimmed
        .strip_prefix("pw")
        .is_some_and(|after| after.starts_with(['"', '\'', '=', ':']))
}

/// Small state machine for password prose: `password is value`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum NaturalPhase {
    #[default]
    None,
    /// A password word was seen; a connector may follow.
    AfterPassword,
    /// A connector followed the password word; the next token is the value.
    Value,
}

/// Words that join a password word to its value in prose.
fn is_natural_connector(token: &str) -> bool {
    if token == "=" || token == ":" {
        return true;
    }
    matches!(
        normalized_word(token).to_ascii_lowercase().as_str(),
        "is" | "was" | "are" | "were" | "equals" | "equal"
    )
}

/// Words that introduce a password in prose: `password is ...`, `passphrase was ...`.
fn is_password_word(token: &str) -> bool {
    matches!(
        normalized_word(token).to_ascii_lowercase().as_str(),
        "password" | "passwd" | "passphrase" | "pwd" | "pw"
    )
}

/// The token without surrounding punctuation, for word matching.
fn normalized_word(token: &str) -> &str {
    token.trim_matches(|character: char| !character.is_ascii_alphanumeric())
}

fn is_bare_scheme_word(token: &str) -> bool {
    token.eq_ignore_ascii_case("bearer") || token.eq_ignore_ascii_case("basic")
}

/// Decodes `%XX` escapes for matching only. Invalid escapes are kept as written.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(hi * 16 + lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{Redactor, redact};

    #[test]
    fn opaque_values_are_redacted_inside_assignments_and_debug_wrappers() {
        let opaque = "0123456789abcdef0123456789abcdef";
        for input in [
            format!("selected={opaque} items=50"),
            format!("selected=Some(\"{opaque}\") items=50"),
            format!("{{\"request_id\":\"{opaque}\"}} items=50"),
        ] {
            let result = redact(&input);
            assert!(!result.contains(opaque));
            assert!(result.contains("items=50"));
            assert_eq!(redact(&result), result);
        }
        assert_eq!(
            redact("selected=abc123 items=50"),
            "selected=abc123 items=50"
        );
    }

    /// Input, then text that must not survive in the output.
    const LEAKS: &[(&str, &str)] = &[
        ("GET /Items?api_key=abc123def&x=1", "abc123def"),
        ("GET /Items?ApiKey=abc123def", "abc123def"),
        ("GET /Items?api%5Fkey=abc123def", "abc123def"),
        (
            "Authorization: MediaBrowser Client=\"Kattri\", Token=\"abc123def\"",
            "abc123def",
        ),
        (
            "X-Emby-Authorization: MediaBrowser Token=\"abc123def\"",
            "abc123def",
        ),
        ("X-Emby-Token: abc123def", "abc123def"),
        ("X-MediaBrowser-Token: abc123def", "abc123def"),
        ("Authorization: Bearer abc123def", "abc123def"),
        ("sent Bearer abc123def to server", "abc123def"),
        ("sent Basic dXNlcjpwYXNz now", "dXNlcjpwYXNz"),
        ("Cookie: session=abc123def", "abc123def"),
        ("Set-Cookie: sid=abc123def; Path=/", "abc123def"),
        ("{\"AccessToken\": \"abc123def\"}", "abc123def"),
        ("{\"AccessToken\":\"abc123def\"}", "abc123def"),
        ("{\"Username\":\"bob\",\"Pw\":\"hunter22\"}", "hunter22"),
        ("{\"Username\": \"bob\", \"Pw\": \"hunter22\"}", "hunter22"),
        ("body {\"Pw\": \"hunter22\"}", "hunter22"),
        ("password=hunter22", "hunter22"),
        ("passwd: hunter22", "hunter22"),
        ("login failed for bob password: hunter22", "hunter22"),
        ("connect http://bob:hunter22@jellyfin.lan:8096/", "hunter22"),
        (
            "connect https://jellyfin.lan:8096/Videos/1/stream?api_key=abc123def",
            "jellyfin.lan",
        ),
        ("upstream http://192.168.1.50:8096/Items", "192.168.1.50"),
        (
            "session token 0123456789abcdef0123456789abcdef issued",
            "0123456789abcdef0123456789abcdef",
        ),
        ("secret=abc123def", "abc123def"),
        ("client_secret: abc123def", "abc123def"),
        // Spaced assignments, including a percent-encoded key and a tab separator.
        ("api_key = abc123def", "abc123def"),
        ("token = abc123def", "abc123def"),
        ("\"api_key\" : abc123def", "abc123def"),
        ("api-key = abc123def", "abc123def"),
        ("api%5Fkey = abc123def", "abc123def"),
        ("api_key\t=\tabc123def", "abc123def"),
        ("PassWord = hunter22", "hunter22"),
        // Header spellings.
        ("X-Api-Key: abc123def", "abc123def"),
        ("X-Api-Key:abc123def", "abc123def"),
        ("Api-Key: abc123def", "abc123def"),
        ("X-Api-Key : abc123def", "abc123def"),
        ("X-Auth-Token: abc123def", "abc123def"),
        ("Proxy-Authorization: Basic dXNlcjpwYXNz", "dXNlcjpwYXNz"),
        // Password prose.
        ("password is hunter22", "hunter22"),
        ("Password was hunter22", "hunter22"),
        ("passphrase equals hunter22", "hunter22"),
        ("password is: hunter22", "hunter22"),
        // Terminal controls.
        ("boom \u{1b}[31mred", "\u{1b}"),
        ("title \u{1b}]0;x\u{7} done", "\u{7}"),
        ("carriage\rreturn", "\r"),
        ("back\u{8}space", "\u{8}"),
        // A spaced key with the separator attached to the value.
        ("api_key =abc123def", "abc123def"),
        ("api_key :abc123def", "abc123def"),
        ("\"api_key\" :\"abc123def\"", "abc123def"),
        ("X-Api-Key :abc123def", "abc123def"),
        // ANSI CSI split inside the key marker.
        ("X-Api-\u{1b}[31mKey: abc123def", "abc123def"),
        ("api_\u{1b}[1mkey=abc123def", "abc123def"),
    ];

    #[test]
    fn no_secret_survives_the_table() {
        for (input, leak) in LEAKS {
            let out = redact(input);
            assert!(!out.contains(leak), "{input:?} leaked {leak:?}: {out:?}");
        }
    }

    #[test]
    fn plain_text_is_unchanged() {
        for text in [
            "",
            "playback started",
            "item count 42 in 3 ms",
            "state Idle -> Loading",
            "window 1280x720 scale 1.5",
            "mpv profile loaded from embedded baseline",
        ] {
            assert_eq!(redact(text), text);
        }
    }

    #[test]
    fn spacing_and_line_breaks_are_kept() {
        assert_eq!(redact("a  b\n\nc"), "a  b\n\nc");
        assert_eq!(redact("one\npassword=x\nthree"), "one\n[redacted]\nthree");
    }

    #[test]
    fn redaction_is_per_line() {
        let out = redact("Authorization: Bearer abc\nnext line is fine");
        assert!(out.ends_with("next line is fine"), "{out}");
    }

    #[test]
    fn credential_values_on_the_next_line_are_redacted() {
        for (input, secret) in [
            ("Authorization:\nshort-secret", "short-secret"),
            ("Authorization: Bearer\nshort-secret", "short-secret"),
            (
                "{\n  \"AccessToken\":\n  \"short-secret\"\n}",
                "short-secret",
            ),
            ("bEaReR\nshort-secret", "short-secret"),
        ] {
            let output = redact(input);
            assert!(!output.contains(secret), "{input:?} leaked: {output:?}");
        }
    }

    #[test]
    fn redaction_is_idempotent() {
        for (input, _) in LEAKS {
            let once = redact(input);
            assert_eq!(redact(&once), once, "{input:?}");
        }
    }

    #[test]
    fn invalid_percent_escapes_do_not_panic() {
        for text in [
            "%",
            "%2",
            "%zz=1",
            "a%=b",
            "%E2%82",
            "api_key%=x",
            "%ff%fe=1",
        ] {
            let _ = redact(text);
        }
    }

    #[test]
    fn non_ascii_text_is_kept() {
        assert_eq!(
            redact("Sprache gewählt: Deutsch"),
            "Sprache gewählt: Deutsch"
        );
    }

    #[test]
    fn short_words_that_start_with_pw_are_kept() {
        assert_eq!(redact("pwned count 3"), "pwned count 3");
        assert_eq!(redact("power: on"), "power: on");
    }

    #[test]
    fn terminal_controls_are_removed_but_tabs_survive() {
        assert_eq!(redact("a\tb"), "a\tb");
        assert_eq!(redact("a\u{1b}[31mb\u{7}c"), "abc");
        assert_eq!(redact("crlf\r\nnext"), "crlf\nnext");
        assert_eq!(redact("nul\0byte"), "nulbyte");
    }

    #[test]
    fn ordinary_key_value_text_is_kept() {
        for text in [
            "volume = 11",
            "time: 10:30",
            "state = Idle",
            "window 1280x720 scale 1.5",
            "password manager loaded",
            "model = SubQ",
        ] {
            assert_eq!(redact(text), text);
        }
    }

    #[test]
    fn natural_password_value_on_the_next_line_is_redacted() {
        let out = redact("password is\nhunter22");
        assert!(!out.contains("hunter22"), "{out}");
        assert_eq!(redact(&out), out);
    }

    #[test]
    fn split_authorization_schemes_keep_the_next_value_private() {
        for header in [
            "Authorization : Bearer",
            "Authorization :Basic",
            "Authorization:Bearer",
        ] {
            let mut writer = Redactor::default();
            writer.redact(header);
            assert_eq!(writer.redact("short-secret"), "[redacted]");
            assert_eq!(writer.redact("playback started"), "playback started");
        }
    }

    #[test]
    fn a_present_password_value_does_not_mask_the_next_line() {
        let out = redact("password is hunter22\nplayback started");
        assert!(!out.contains("hunter22"), "{out}");
        assert!(out.contains("playback started"), "{out}");
    }

    #[test]
    fn spaced_assignment_value_on_the_next_line_is_redacted() {
        for input in ["api_key =\nhunter22", "X-Api-Key:\nhunter22"] {
            let out = redact(input);
            assert!(!out.contains("hunter22"), "{input:?}: {out}");
        }
    }

    #[test]
    fn continuation_carries_across_writer_calls() {
        let mut writer = Redactor::default();
        assert_eq!(writer.redact("api_key ="), "api_key =");
        assert_eq!(writer.redact("hunter22"), "[redacted]");
        let mut writer = Redactor::default();
        writer.redact("password is");
        assert_eq!(writer.redact("hunter22"), "[redacted]");
    }
}
