use std::collections::BTreeMap;

use crate::codec::{
    decode_environment_d_value, decode_system_value, encode_assignment, is_parseable_name,
    validate_value,
};
use crate::error::CoreError;
use crate::scope::Scope;

const SYSTEM_HEADER: &str = "\
# Managed with SysEnv Editor.
# Simple KEY=VALUE pairs read by pam_env at login. Lines starting with # are comments.";

const USER_HEADER: &str = "\
# Managed with SysEnv Editor.
# Parsed by systemd-environment-d-generator for user services at login.
# Values are literal; use the editor to change them safely.";

/// One parsed assignment inside an environment document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvEntry {
    pub(crate) key: String,
    pub(crate) value: String,
    /// Complete original line, kept verbatim while the entry is untouched.
    /// `None` means the entry was created or edited by the editor and should be
    /// emitted in canonical form using the scope's literal encoder.
    pub(crate) raw_line: Option<String>,
}

impl EnvEntry {
    /// Variable name.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Literal value shown in the editor.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Whether the entry still uses its original on-disk text.
    #[must_use]
    pub fn is_preserved(&self) -> bool {
        self.raw_line.is_some()
    }
}

/// A line in an environment file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocLine {
    /// Blank line, comment, or an unrecognized line kept verbatim.
    Text(String),
    /// A parsed assignment.
    Entry(EnvEntry),
}

/// A parsed environment file that preserves unrelated content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvDocument {
    scope: Scope,
    lines: Vec<DocLine>,
    trailing_newline: bool,
}

impl EnvDocument {
    /// Creates a document containing the scope's managed header and no entries.
    #[must_use]
    pub fn with_header(scope: Scope) -> Self {
        let header = match scope {
            Scope::System => SYSTEM_HEADER,
            Scope::User => USER_HEADER,
        };
        Self {
            scope,
            lines: header
                .split('\n')
                .map(|line| DocLine::Text(line.to_owned()))
                .collect(),
            trailing_newline: true,
        }
    }

    /// Creates an empty document with no lines at all.
    #[must_use]
    pub fn empty(scope: Scope) -> Self {
        Self {
            scope,
            lines: Vec::new(),
            trailing_newline: false,
        }
    }

    /// Parses an environment file. Parsing never fails: unrecognized lines are
    /// preserved as [`DocLine::Text`] and never silently discarded.
    #[must_use]
    pub fn parse(scope: Scope, text: &str) -> Self {
        if text.is_empty() {
            return Self::empty(scope);
        }
        let (body, trailing_newline) = match text.strip_suffix('\n') {
            Some(stripped) => (stripped, true),
            None => (text, false),
        };
        let lines = body
            .split('\n')
            .map(|raw| {
                // Normalize CRLF for editing; preserved raw lines otherwise stay verbatim.
                let line = raw.strip_suffix('\r').unwrap_or(raw);
                match parse_entry(scope, line) {
                    Some(entry) => DocLine::Entry(entry),
                    None => DocLine::Text(line.to_owned()),
                }
            })
            .collect();
        Self {
            scope,
            lines,
            trailing_newline,
        }
    }

    /// Scope this document belongs to.
    #[must_use]
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    /// Underlying lines, in file order.
    #[must_use]
    pub fn lines(&self) -> &[DocLine] {
        &self.lines
    }

    /// Whether the serialized form ends with a newline.
    #[must_use]
    pub const fn has_trailing_newline(&self) -> bool {
        self.trailing_newline
    }

    /// Returns the effective value for `key` (the last assignment wins).
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.lines.iter().rev().find_map(|line| match line {
            DocLine::Entry(entry) if entry.key == key => Some(entry.value.as_str()),
            _ => None,
        })
    }

    /// Returns whether the document contains an assignment for `key`.
    #[must_use]
    pub fn contains_key(&self, key: &str) -> bool {
        self.lines
            .iter()
            .any(|line| matches!(line, DocLine::Entry(entry) if entry.key == key))
    }

    /// Number of distinct variables (duplicate assignments count once).
    #[must_use]
    pub fn len(&self) -> usize {
        self.effective().len()
    }

    /// Whether the document has no assignments.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self
            .lines
            .iter()
            .any(|line| matches!(line, DocLine::Entry(_)))
    }

    /// Effective key/value map. For duplicate keys the last assignment wins,
    /// matching how both file formats are consumed.
    #[must_use]
    pub fn effective(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for line in &self.lines {
            if let DocLine::Entry(entry) = line {
                map.insert(entry.key.clone(), entry.value.clone());
            }
        }
        map
    }

    /// Distinct entries sorted by key, using the effective value for duplicates.
    #[must_use]
    pub fn effective_entries(&self) -> Vec<EnvEntry> {
        self.effective()
            .into_iter()
            .map(|(key, value)| EnvEntry {
                key,
                value,
                raw_line: None,
            })
            .collect()
    }

    /// Adds or updates a variable using a literal value.
    ///
    /// Updates replace all duplicate assignments with one canonical entry at
    /// the position of the first duplicate. Setting a variable to the value it
    /// already effectively has is a no-op, preserving original raw text.
    ///
    /// # Errors
    /// Returns [`CoreError::Validation`] for invalid names or values.
    pub fn set(&mut self, key: &str, value: &str) -> Result<bool, CoreError> {
        let normalized_key = key.trim();
        encode_assignment(self.scope, normalized_key, value)?;
        if self.get(normalized_key) == Some(value) {
            return Ok(false);
        }
        let entry = EnvEntry {
            key: normalized_key.to_owned(),
            value: value.to_owned(),
            raw_line: None,
        };
        let first_index = self.lines.iter().position(
            |line| matches!(line, DocLine::Entry(existing) if existing.key == normalized_key),
        );
        match first_index {
            Some(index) => {
                self.lines[index] = DocLine::Entry(entry);
                let mut seen_first = false;
                self.lines.retain(|line| match line {
                    DocLine::Entry(existing) if existing.key == normalized_key => {
                        if !seen_first {
                            seen_first = true;
                            true
                        } else {
                            false
                        }
                    }
                    _ => true,
                });
            }
            None => {
                self.lines.push(DocLine::Entry(entry));
                self.trailing_newline = true;
            }
        }
        Ok(true)
    }

    /// Removes all assignments for `key`. Returns true if anything was removed.
    pub fn remove(&mut self, key: &str) -> bool {
        let before = self.lines.len();
        self.lines
            .retain(|line| !matches!(line, DocLine::Entry(entry) if entry.key == key));
        self.lines.len() != before
    }

    /// Serializes the document. Untouched lines are emitted verbatim; new and
    /// edited entries are encoded using the scope's literal value syntax.
    ///
    /// # Errors
    /// Returns [`CoreError::Validation`] if a mutated entry cannot be encoded.
    pub fn to_text(&self) -> Result<String, CoreError> {
        let mut output = String::new();
        for (index, line) in self.lines.iter().enumerate() {
            if index > 0 {
                output.push('\n');
            }
            match line {
                DocLine::Text(text) => output.push_str(text),
                DocLine::Entry(entry) => match &entry.raw_line {
                    Some(raw) => output.push_str(raw),
                    None => {
                        output.push_str(&encode_assignment(self.scope, &entry.key, &entry.value)?);
                    }
                },
            }
        }
        if self.trailing_newline && !self.lines.is_empty() {
            output.push('\n');
        }
        Ok(output)
    }

    /// Serializes, then checks the result with the same structural validator
    /// used by the privileged helper.
    ///
    /// # Errors
    /// Returns a validation or content error if the document is unsafe.
    pub fn to_validated_text(&self) -> Result<String, CoreError> {
        let text = self.to_text()?;
        crate::codec::validate_content(self.scope, &text)?;
        Ok(text)
    }
}

/// Parses one line of an environment file into an entry, if it is an assignment.
///
/// `raw_line` receives the complete line without its trailing `\n` so it can
/// be written back byte-for-byte while the entry remains untouched.
pub(crate) fn parse_entry(scope: Scope, raw_line: &str) -> Option<EnvEntry> {
    let mut working = raw_line.trim_start_matches([' ', '\t']);
    match scope {
        Scope::System => {
            // pam_env accepts an optional "export " prefix for bash compatibility.
            if let Some(rest) = working.strip_prefix("export ") {
                working = rest;
            }
            // pam_env treats '#' as a comment start even after '='.
            let assignment = working.split('#').next().unwrap_or_default();
            let (raw_key, raw_value) = assignment.split_once('=')?;
            // pam_env does not trim the key, so whitespace there makes it invalid.
            if !is_parseable_name(raw_key) {
                return None;
            }
            Some(EnvEntry {
                key: raw_key.to_owned(),
                value: decode_system_value(raw_value),
                raw_line: Some(raw_line.to_owned()),
            })
        }
        Scope::User => {
            if working.is_empty() {
                return None;
            }
            let (raw_key, raw_value) = working.split_once('=')?;
            let key = raw_key.trim();
            if !is_parseable_name(key) {
                return None;
            }
            let value = decode_environment_d_value(raw_value).ok()?;
            Some(EnvEntry {
                key: key.to_owned(),
                value,
                raw_line: Some(raw_line.to_owned()),
            })
        }
    }
}

/// Validates a literal value for editing an existing entry in a scope.
///
/// This is exposed for the UI dialog so field-level errors match document
/// mutation errors exactly.
///
/// # Errors
/// Returns [`CoreError::Validation`] if the value is not representable.
pub fn validate_literal(scope: Scope, value: &str) -> Result<(), CoreError> {
    validate_value(scope, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_parse_preserves_comments_blank_lines_and_unknown_text() {
        let text = "# header\n\nPATH=/usr/bin\n  export EDITOR=\"vim\"\nnot a valid line\nFOO=bar # inline comment\n";
        let document = EnvDocument::parse(Scope::System, text);
        assert_eq!(document.lines().len(), 6);
        assert_eq!(document.get("PATH"), Some("/usr/bin"));
        assert_eq!(document.get("EDITOR"), Some("vim"));
        assert_eq!(document.get("FOO"), Some("bar "));
        assert_eq!(document.to_text().unwrap(), text);
        assert_eq!(document.len(), 3);
    }

    #[test]
    fn user_parse_handles_quotes_comments_and_semicolon_comments() {
        let text = "# header\n; semicolon comment\nA=plain\nB=\"two words\"\nC='single $HOME'\nD=\"literal $$ and \\\"quote\\\"\"\n";
        let document = EnvDocument::parse(Scope::User, text);
        assert_eq!(document.get("A"), Some("plain"));
        assert_eq!(document.get("B"), Some("two words"));
        assert_eq!(document.get("C"), Some("single $HOME"));
        assert_eq!(document.get("D"), Some("literal $ and \"quote\""));
        assert_eq!(document.to_text().unwrap(), text);
    }

    #[test]
    fn duplicate_keys_effective_value_is_last_and_set_collapses_them() {
        let mut document =
            EnvDocument::parse(Scope::System, "A=one\nB=two\nA=three\n# keep\nA=three\n");
        assert_eq!(document.get("A"), Some("three"));
        assert_eq!(document.len(), 2);

        // Setting to the effective value changes nothing, including duplicates.
        assert!(!document.set("A", "three").unwrap());
        assert_eq!(document.lines().len(), 5);

        // A real change replaces at the first position and removes later duplicates.
        assert!(document.set("A", "four").unwrap());
        assert_eq!(document.to_text().unwrap(), "A=four\nB=two\n# keep\n");
        assert_eq!(document.get("A"), Some("four"));
    }

    #[test]
    fn unrelated_raw_lines_are_preserved_when_editing_another_entry() {
        let text = "# header\n  export KEEP=\"$HOME literal\"   \nFOO=\"quoted value\" # name\nPATH=/bin\n";
        let mut document = EnvDocument::parse(Scope::User, text);
        document.set("PATH", "/usr/bin").unwrap();
        assert_eq!(
            document.to_text().unwrap(),
            "# header\n  export KEEP=\"$HOME literal\"   \nFOO=\"quoted value\" # name\nPATH=\"/usr/bin\"\n"
        );
        assert!(document.lines().iter().any(|line| {
            matches!(line, DocLine::Entry(entry) if entry.key() == "FOO" && entry.is_preserved())
        }));
    }

    #[test]
    fn setting_existing_variable_rewrites_only_that_line() {
        let text = "# c\nPATH=/bin\nOTHER=1\n";
        let mut document = EnvDocument::parse(Scope::System, text);
        assert!(document.set("PATH", "/usr/local/bin").unwrap());
        assert_eq!(
            document.to_text().unwrap(),
            "# c\nPATH=/usr/local/bin\nOTHER=1\n"
        );
    }

    #[test]
    fn adding_entries_to_empty_documents_handles_trailing_newline() {
        let mut empty = EnvDocument::empty(Scope::User);
        assert_eq!(empty.to_text().unwrap(), "");
        empty.set("EDITOR", "nvim").unwrap();
        assert_eq!(empty.to_text().unwrap(), "EDITOR=\"nvim\"\n");

        let mut no_newline = EnvDocument::parse(Scope::System, "A=1");
        no_newline.set("B", "2").unwrap();
        assert_eq!(no_newline.to_text().unwrap(), "A=1\nB=2\n");

        let mut blank_tail = EnvDocument::parse(Scope::System, "A=1\n\n");
        blank_tail.set("B", "2").unwrap();
        assert_eq!(blank_tail.to_text().unwrap(), "A=1\n\nB=2\n");
    }

    #[test]
    fn removing_entries_keeps_comments_and_trailing_newline() {
        let mut document = EnvDocument::parse(Scope::System, "# c\nA=1\nB=2\nA=3\n");
        assert!(document.remove("A"));
        assert!(!document.remove("A"));
        assert_eq!(document.to_text().unwrap(), "# c\nB=2\n");
        assert_eq!(document.len(), 1);
    }

    #[test]
    fn user_set_encodes_literal_values_and_round_trips() {
        let value = "  $HOME/\"quoted\"\\`tick`  ";
        let mut document = EnvDocument::empty(Scope::User);
        document.set("TRICKY", value).unwrap();
        let text = document.to_text().unwrap();
        assert_eq!(text, "TRICKY=\"  $$HOME/\\\"quoted\\\"\\\\\\`tick\\`  \"\n");

        let reparsed = EnvDocument::parse(Scope::User, &text);
        assert_eq!(reparsed.get("TRICKY"), Some(value));
    }

    #[test]
    fn invalid_mutations_leave_document_unchanged() {
        let mut document = EnvDocument::parse(Scope::System, "A=1\n");
        let before = document.clone();
        assert!(document.set("BAD NAME", "x").is_err());
        assert!(document.set("A", "bad#value").is_err());
        assert_eq!(document, before);
    }

    #[test]
    fn header_documents_are_valid_content() {
        for scope in Scope::ALL {
            let mut document = EnvDocument::with_header(scope);
            assert!(crate::codec::validate_content(scope, &document.to_text().unwrap()).is_ok());
            document.set("SYSENV_DEMO", "hello world").unwrap();
            let text = document.to_validated_text().unwrap();
            assert!(crate::codec::validate_content(scope, &text).is_ok());
        }
    }

    #[test]
    fn to_validated_text_rejects_preserved_invalid_lines() {
        let document = EnvDocument::parse(Scope::System, "this is not valid\n");
        assert!(document.to_text().is_ok());
        assert!(matches!(
            document.to_validated_text(),
            Err(CoreError::Content(_))
        ));
    }

    #[test]
    fn scopes_encode_the_same_literal_value_differently() {
        let mut system = EnvDocument::empty(Scope::System);
        let mut user = EnvDocument::empty(Scope::User);
        system.set("VALUE", "a plain value").unwrap();
        user.set("VALUE", "a plain value").unwrap();
        assert_eq!(system.to_text().unwrap(), "VALUE=a plain value\n");
        assert_eq!(user.to_text().unwrap(), "VALUE=\"a plain value\"\n");
        assert_eq!(
            EnvDocument::parse(Scope::User, &user.to_text().unwrap()).get("VALUE"),
            Some("a plain value")
        );
    }
}
