//! Scope-specific parsing helpers, literal value validation and encoding.
//!
//! System values follow the deliberately small `/etc/environment` grammar used
//! by `pam_env` (see `_parse_env_file` in Linux-PAM): `#` starts a comment even
//! after `=`, an optional leading `export ` is accepted, and a value that starts
//! with a quote loses its first character and a wrapping final quote.
//!
//! User values follow `environment.d(5)`: the value may be quoted, single or
//! double quotes are accepted, and `$` introduces variable expansion. SysEnv
//! Editor treats values entered in the UI as literal strings, so new user
//! values are double-quoted and escaped to round-trip literally. Existing lines
//! are preserved byte-for-byte until they are edited.

use crate::error::CoreError;
use crate::scope::Scope;

/// Maximum length of a variable name accepted from the UI, in bytes.
pub const MAX_NAME_BYTES: usize = 128;
/// Maximum length of a literal value accepted from the UI, in bytes.
pub const MAX_VALUE_BYTES: usize = 32 * 1024;
/// Maximum size of an environment file accepted by the app and helper.
pub const MAX_FILE_BYTES: usize = 1024 * 1024;

const CONTROL_ERROR: &str = "Value cannot contain control characters or line breaks.";

/// Checks whether a name (or key from an existing file) has only ASCII letters,
/// digits and underscores. The first character is not checked here.
pub(crate) fn is_parseable_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Validates a variable name for a new or renamed entry.
///
/// # Errors
/// Returns [`CoreError::Validation`] with a user-facing explanation.
pub fn validate_name(name: &str) -> Result<(), CoreError> {
    if name.is_empty() {
        return Err(CoreError::Validation(
            "Variable name cannot be empty.".into(),
        ));
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(CoreError::Validation(format!(
            "Variable name is too long (maximum {MAX_NAME_BYTES} bytes)."
        )));
    }
    let mut bytes = name.bytes();
    let first = bytes.next().unwrap_or_default();
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return Err(CoreError::Validation(
            "Variable name must start with a letter or underscore.".into(),
        ));
    }
    if bytes.any(|byte| !(byte.is_ascii_alphanumeric() || byte == b'_')) {
        return Err(CoreError::Validation(
            "Variable name can only contain letters, digits and underscores.".into(),
        ));
    }
    Ok(())
}

fn validate_common_value(value: &str) -> Result<(), CoreError> {
    if value.len() > MAX_VALUE_BYTES {
        return Err(CoreError::Validation(format!(
            "Value is too long (maximum {} KiB).",
            MAX_VALUE_BYTES / 1024
        )));
    }
    if value.chars().any(|ch| ch.is_control() && ch != '\t') {
        return Err(CoreError::Validation(CONTROL_ERROR.into()));
    }
    Ok(())
}

/// Validates a literal value for the given scope's file format.
///
/// # Errors
/// Returns [`CoreError::Validation`] with a user-facing explanation.
pub fn validate_value(scope: Scope, value: &str) -> Result<(), CoreError> {
    validate_common_value(value)?;
    match scope {
        Scope::System => {
            if value.contains('#') {
                return Err(CoreError::Validation(
                    "System values cannot contain '#' because pam_env treats it as the start of a comment.".into(),
                ));
            }
            if value.starts_with('\'') || value.starts_with('"') {
                return Err(CoreError::Validation(
                    "System values cannot start with a quote because pam_env strips wrapping quotes.".into(),
                ));
            }
            if value.starts_with(char::is_whitespace) || value.ends_with(char::is_whitespace) {
                return Err(CoreError::Validation(
                    "System values cannot start or end with whitespace.".into(),
                ));
            }
        }
        Scope::User => {
            // Environment.d values are quoted and escaped by the encoder, so all
            // single-line literal strings fit.
        }
    }
    Ok(())
}

/// Decodes the right-hand side of an existing `/etc/environment` line the same
/// way `pam_env` does for the common cases. The raw line is preserved untouched
/// in the document, so this decoded value is only used for display and diffs.
pub(crate) fn decode_system_value(raw_rhs: &str) -> String {
    let uncommented = raw_rhs.split('#').next().unwrap_or_default();
    let mut chars = uncommented.chars();
    match chars.next() {
        Some('"') | Some('\'') => {
            let rest = chars.as_str();
            let trimmed = rest
                .strip_suffix('"')
                .or_else(|| rest.strip_suffix('\''))
                .unwrap_or(rest);
            trimmed.to_owned()
        }
        _ => uncommented.to_owned(),
    }
}

/// Encodes a literal value as an `environment.d` quoted right-hand side.
///
/// `$` is doubled so systemd does not expand it, backslashes and double quotes
/// are escaped, and backticks are escaped as documented by `environment.d(5)`.
fn encode_environment_d_literal(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len() + 2);
    encoded.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => encoded.push_str("\\\\"),
            '"' => encoded.push_str("\\\""),
            '`' => encoded.push_str("\\`"),
            '$' => encoded.push_str("$$"),
            _ => encoded.push(ch),
        }
    }
    encoded.push('"');
    encoded
}

/// Decodes the right-hand side of an existing `environment.d` assignment into
/// a display string. Variable references are left as written (not expanded),
/// while escaped/doubled literal syntax is collapsed so values written by
/// [`encode_assignment`] round-trip through the UI.
pub(crate) fn decode_environment_d_value(raw_rhs: &str) -> Result<String, ()> {
    let chars: Vec<char> = raw_rhs.chars().collect();
    let mut index = 0usize;
    let mut out = String::new();
    let mut pending_whitespace = String::new();
    let mut quote: Option<char> = None;

    while index < chars.len() {
        let ch = chars[index];
        index += 1;

        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else if ch == '$' && chars.get(index) == Some(&'$') {
                    out.push('$');
                    index += 1;
                } else {
                    out.push(ch);
                }
            }
            Some('"') => {
                if ch == '"' {
                    quote = None;
                } else if ch == '\\' {
                    let Some(&next) = chars.get(index) else {
                        return Err(());
                    };
                    if matches!(next, '"' | '\\' | '$' | '`') {
                        out.push(next);
                    } else {
                        out.push('\\');
                        out.push(next);
                    }
                    index += 1;
                } else if ch == '$' && chars.get(index) == Some(&'$') {
                    out.push('$');
                    index += 1;
                } else {
                    out.push(ch);
                }
            }
            _ => {
                if ch == '\'' || ch == '"' {
                    // Whitespace immediately before an opening quote is internal
                    // only if something was already emitted.
                    if !out.is_empty() && !pending_whitespace.is_empty() {
                        out.push_str(&pending_whitespace);
                    }
                    pending_whitespace.clear();
                    quote = Some(ch);
                } else if ch.is_whitespace() {
                    pending_whitespace.push(ch);
                } else if ch == '\\' {
                    let Some(&next) = chars.get(index) else {
                        return Err(());
                    };
                    if !out.is_empty() && !pending_whitespace.is_empty() {
                        out.push_str(&pending_whitespace);
                    }
                    pending_whitespace.clear();
                    out.push(next);
                    index += 1;
                } else if ch == '$' && chars.get(index) == Some(&'$') {
                    if !out.is_empty() && !pending_whitespace.is_empty() {
                        out.push_str(&pending_whitespace);
                    }
                    pending_whitespace.clear();
                    out.push('$');
                    index += 1;
                } else {
                    if !out.is_empty() && !pending_whitespace.is_empty() {
                        out.push_str(&pending_whitespace);
                    }
                    pending_whitespace.clear();
                    out.push(ch);
                }
            }
        }
    }

    if quote.is_some() {
        return Err(());
    }
    // Trailing whitespace outside quotes is trimmed, matching environment.d(5).
    Ok(out)
}

/// Encodes a validated key and literal value into a canonical assignment line.
///
/// # Errors
/// Returns [`CoreError::Validation`] if the name or value is not valid for the
/// scope or cannot be represented literally.
pub fn encode_assignment(scope: Scope, key: &str, value: &str) -> Result<String, CoreError> {
    validate_name(key)?;
    validate_value(scope, value)?;
    Ok(match scope {
        Scope::System => format!("{key}={value}"),
        Scope::User => format!("{key}={}", encode_environment_d_literal(value)),
    })
}

/// Validates that a complete file body is structurally safe to write.
///
/// Existing values may use quoting or comment syntax that the editor never
/// generates; those are accepted as long as every non-blank, non-comment line
/// is a well-formed assignment.
///
/// # Errors
/// Returns [`CoreError::Content`] describing the first offending line.
pub fn validate_content(scope: Scope, content: &str) -> Result<(), CoreError> {
    if content.len() > MAX_FILE_BYTES {
        return Err(CoreError::Content(format!(
            "file is larger than {} KiB",
            MAX_FILE_BYTES / 1024
        )));
    }
    if content.contains('\r') {
        return Err(CoreError::Content(
            "line endings must be LF, not CRLF".into(),
        ));
    }
    if content.contains('\0') {
        return Err(CoreError::Content("NUL bytes are not allowed".into()));
    }

    for (index, line) in content.split('\n').enumerate() {
        if let Some(ch) = line.chars().find(|ch| ch.is_control() && *ch != '\t') {
            return Err(CoreError::Content(format!(
                "line {} contains control character U+{:04X}",
                index + 1,
                u32::from(ch)
            )));
        }
        if line.trim().is_empty() {
            continue;
        }
        let trimmed = line.trim_start_matches([' ', '\t']);
        if scope
            .comment_prefixes()
            .iter()
            .any(|prefix| trimmed.starts_with(*prefix))
        {
            continue;
        }
        if crate::document::parse_entry(scope, line).is_none() {
            return Err(CoreError::Content(format!(
                "line {} is not a valid KEY=VALUE assignment",
                index + 1
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_accept_posix_identifiers() {
        for valid in ["PATH", "_PRIVATE", "lower_case", "A1_b2"] {
            assert!(validate_name(valid).is_ok(), "{valid} should be valid");
        }
        for invalid in ["", "1ABC", "WITH-DASH", "WITH SPACE", "ÄBC", "A=B"] {
            assert!(
                validate_name(invalid).is_err(),
                "{invalid} should be invalid"
            );
        }
    }

    #[test]
    fn name_length_limit_is_enforced() {
        let long = "A".repeat(MAX_NAME_BYTES + 1);
        assert!(validate_name(&long).is_err());
        assert!(validate_name(&"A".repeat(MAX_NAME_BYTES)).is_ok());
    }

    #[test]
    fn system_values_reject_unrepresentable_literals() {
        assert!(validate_value(Scope::System, "plain:/path$PATH").is_ok());
        assert!(validate_value(Scope::System, "has space").is_ok());
        assert!(validate_value(Scope::System, "").is_ok());
        for (value, needle) in [
            ("a#b", "#"),
            ("\"quoted\"", "quote"),
            ("'quoted'", "quote"),
            (" leading", "whitespace"),
            ("trailing ", "whitespace"),
            ("line\nbreak", "control"),
            ("nul\0byte", "control"),
        ] {
            let err = validate_value(Scope::System, value).unwrap_err();
            assert!(
                err.to_string().contains(needle),
                "{value:?} error {err:?} should mention {needle:?}"
            );
        }
    }

    #[test]
    fn user_values_are_literal_and_round_trip() {
        let samples = [
            "",
            "nvim",
            "hello world",
            "  padded  ",
            "$HOME/bin",
            "${HOME}/bin",
            "$$already$$",
            "back\\slash",
            "quote\"inside",
            "single'inside",
            "`backtick`",
            "semi;colon#hash",
            "unicode-:-λ",
            "tab\there",
        ];
        for sample in samples {
            let line = encode_assignment(Scope::User, "SAMPLE", sample).unwrap();
            let rhs = line.strip_prefix("SAMPLE=").unwrap();
            assert_eq!(
                decode_environment_d_value(rhs).unwrap(),
                sample,
                "decoding {line}"
            );
        }
    }

    #[test]
    fn user_decoder_understands_existing_syntax() {
        let cases = [
            ("plain", "plain"),
            ("  spaced value  ", "spaced value"),
            ("\"hello world\"", "hello world"),
            ("'single $HOME'", "single $HOME"),
            ("\"${HOME}/bin\"", "${HOME}/bin"),
            ("foo\\ bar", "foo bar"),
            ("\"a\\\\b\"", "a\\b"),
            ("\"a\\\"b\"", "a\"b"),
            ("\"literal $$\"", "literal $"),
            ("pre\"fix\"post", "prefixpost"),
            ("", ""),
            ("trailing\\ ", "trailing "),
        ];
        for (raw, expected) in cases {
            assert_eq!(
                decode_environment_d_value(raw).unwrap(),
                expected,
                "raw input {raw:?}"
            );
        }
        assert!(decode_environment_d_value("\"unterminated").is_err());
        assert!(decode_environment_d_value("'unterminated").is_err());
    }

    #[test]
    fn system_decoder_matches_pam_env_quirks() {
        assert_eq!(decode_system_value("plain"), "plain");
        assert_eq!(decode_system_value("\"quoted\""), "quoted");
        assert_eq!(decode_system_value("'single'"), "single");
        assert_eq!(decode_system_value("\"mismatch'"), "mismatch");
        assert_eq!(decode_system_value("value # trailing"), "value ");
        assert_eq!(decode_system_value("mid\"quote"), "mid\"quote");
        assert_eq!(decode_system_value("\"open only"), "open only");
    }

    #[test]
    fn encoding_rejects_invalid_values() {
        assert!(encode_assignment(Scope::System, "A", "x#y").is_err());
        assert!(encode_assignment(Scope::User, "1A", "x").is_err());
        assert_eq!(
            encode_assignment(Scope::System, "A", "hello world").unwrap(),
            "A=hello world"
        );
        assert_eq!(
            encode_assignment(Scope::User, "A", "hello world").unwrap(),
            "A=\"hello world\""
        );
    }

    #[test]
    fn content_validation_accepts_comments_and_existing_styles() {
        let system = "# comment\n\nexport FOO=bar\nPATH=/usr/bin\nexport HOME=\"/root\"\n";
        assert!(validate_content(Scope::System, system).is_ok());
        assert!(validate_content(Scope::User, "; comment\n# c\nA=1\nB=\"two words\"\n").is_ok());
        assert!(validate_content(Scope::System, "not an assignment\n").is_err());
        assert!(validate_content(Scope::System, "A=1\r\n").is_err());
        assert!(validate_content(Scope::User, "A=\"unterminated\n").is_err());
        assert!(validate_content(Scope::System, "A=1\n\u{0007}\n").is_err());
        assert!(validate_content(Scope::System, "A=1\0\n").is_err());
    }

    #[test]
    fn value_and_content_size_limits_are_enforced() {
        assert!(validate_value(Scope::User, &"x".repeat(MAX_VALUE_BYTES)).is_ok());
        assert!(validate_value(Scope::User, &"x".repeat(MAX_VALUE_BYTES + 1)).is_err());
        let huge = format!("# {}", "x".repeat(MAX_FILE_BYTES));
        assert!(validate_content(Scope::User, &huge).is_err());
    }
}
