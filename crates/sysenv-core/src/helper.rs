//! JSON protocol shared between the GTK app and `sysenv-helper`.
//!
//! The helper reads exactly one [`ApplyRequest`] from stdin, applies it to the
//! fixed system environment file and prints exactly one [`HelperResponse`] to
//! stdout. Exit codes let callers distinguish authentication/validation
//! failures from conflicts and I/O errors.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::codec::validate_content;
use crate::error::CoreError;
use crate::scope::Scope;
use crate::storage::apply_content;

/// Version of the helper protocol.
pub const HELPER_PROTOCOL_VERSION: u32 = 1;
/// Helper exited successfully.
pub const EXIT_OK: i32 = 0;
/// Request JSON, protocol version or content validation failed.
pub const EXIT_INVALID: i32 = 2;
/// The target file changed since the caller loaded it.
pub const EXIT_CONFLICT: i32 = 3;
/// A filesystem/backup/write error occurred.
pub const EXIT_IO: i32 = 4;
/// Caller is not root or lacks permission.
pub const EXIT_PERMISSION: i32 = 5;

/// Request sent to the helper on stdin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyRequest {
    pub version: u32,
    pub expected_sha256: String,
    pub content: String,
}

impl ApplyRequest {
    /// Builds a version-1 request.
    #[must_use]
    pub fn new(expected_sha256: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            version: HELPER_PROTOCOL_VERSION,
            expected_sha256: expected_sha256.into(),
            content: content.into(),
        }
    }

    /// Parses and validates the request envelope.
    ///
    /// # Errors
    /// Returns [`CoreError::Protocol`] for malformed JSON, unknown fields,
    /// unsupported versions or a malformed digest.
    pub fn parse(bytes: &[u8]) -> Result<Self, CoreError> {
        let request: Self = serde_json::from_slice(bytes)
            .map_err(|error| CoreError::Protocol(format!("malformed JSON: {error}")))?;
        if request.version != HELPER_PROTOCOL_VERSION {
            return Err(CoreError::Protocol(format!(
                "unsupported protocol version {} (expected {HELPER_PROTOCOL_VERSION})",
                request.version
            )));
        }
        if !is_sha256_hex(&request.expected_sha256) {
            return Err(CoreError::Protocol(
                "expected_sha256 must be a 64-character hexadecimal SHA-256 digest".into(),
            ));
        }
        Ok(request)
    }

    /// Serializes the request to compact JSON bytes.
    ///
    /// # Errors
    /// Returns [`CoreError::Serialization`] if serialization fails.
    pub fn to_json(&self) -> Result<Vec<u8>, CoreError> {
        serde_json::to_vec(self).map_err(|error| CoreError::Serialization(error.to_string()))
    }
}

/// Returns true when `value` is a 64-character ASCII hex string.
#[must_use]
pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Result of a successful apply operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub changed: bool,
    pub sha256: String,
    pub backup_path: Option<PathBuf>,
}

/// Error object embedded in a failed helper response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelperFailure {
    pub code: String,
    pub message: String,
}

/// Response printed by the helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<HelperFailure>,
}

impl HelperResponse {
    /// Builds a success response from an apply outcome.
    #[must_use]
    pub fn success(outcome: &ApplyOutcome) -> Self {
        Self {
            ok: true,
            changed: Some(outcome.changed),
            sha256: Some(outcome.sha256.clone()),
            backup: outcome
                .backup_path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            error: None,
        }
    }

    /// Builds a failure response.
    #[must_use]
    pub fn failure(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            changed: None,
            sha256: None,
            backup: None,
            error: Some(HelperFailure {
                code: code.into(),
                message: message.into(),
            }),
        }
    }

    /// Converts a success response into an [`ApplyOutcome`].
    ///
    /// # Errors
    /// Returns [`CoreError::Protocol`] for incomplete or malformed responses.
    pub fn into_outcome(self) -> Result<ApplyOutcome, CoreError> {
        if !self.ok {
            let failure = self.error.unwrap_or(HelperFailure {
                code: "unknown".into(),
                message: "helper reported an unspecified failure".into(),
            });
            return Err(CoreError::Helper {
                code: failure.code,
                message: failure.message,
            });
        }
        let changed = self
            .changed
            .ok_or_else(|| CoreError::Protocol("helper response is missing 'changed'".into()))?;
        let sha256 = self
            .sha256
            .filter(|digest| is_sha256_hex(digest))
            .ok_or_else(|| CoreError::Protocol("helper response has an invalid 'sha256'".into()))?;
        Ok(ApplyOutcome {
            changed,
            sha256,
            backup_path: self.backup.map(PathBuf::from),
        })
    }

    /// Parses a helper response from stdout bytes.
    ///
    /// # Errors
    /// Returns [`CoreError::Protocol`] for malformed JSON or an error response.
    pub fn parse(bytes: &[u8]) -> Result<Self, CoreError> {
        serde_json::from_slice(bytes)
            .map_err(|error| CoreError::Protocol(format!("malformed helper response: {error}")))
    }

    /// Serializes the response with a trailing newline.
    ///
    /// # Errors
    /// Returns [`CoreError::Serialization`] if serialization fails.
    pub fn to_json_line(&self) -> Result<Vec<u8>, CoreError> {
        let mut bytes = serde_json::to_vec(self)
            .map_err(|error| CoreError::Serialization(error.to_string()))?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

/// Maps any core error to a helper response and process exit code.
#[must_use]
pub fn response_for_error(error: &CoreError) -> (HelperResponse, i32) {
    match error {
        CoreError::Protocol(_) => (
            HelperResponse::failure("invalid_request", error.to_string()),
            EXIT_INVALID,
        ),
        CoreError::Validation(_) | CoreError::Content(_) => (
            HelperResponse::failure("invalid_content", error.to_string()),
            EXIT_INVALID,
        ),
        CoreError::Conflict { .. } => (
            HelperResponse::failure("conflict", error.to_string()),
            EXIT_CONFLICT,
        ),
        CoreError::Permission { .. } => (
            HelperResponse::failure("permission", error.to_string()),
            EXIT_PERMISSION,
        ),
        CoreError::Io { .. }
        | CoreError::IoOther(_)
        | CoreError::Helper { .. }
        | CoreError::Serialization(_) => {
            (HelperResponse::failure("io", error.to_string()), EXIT_IO)
        }
    }
}

/// Validates and executes a version-1 helper request against `path`.
///
/// # Errors
/// Returns protocol, content, conflict, permission or I/O errors.
pub fn apply_system_request(
    request: &ApplyRequest,
    path: &Path,
    backup_dir: &Path,
    retain_backups: usize,
) -> Result<ApplyOutcome, CoreError> {
    if request.version != HELPER_PROTOCOL_VERSION {
        return Err(CoreError::Protocol(format!(
            "unsupported protocol version {}",
            request.version
        )));
    }
    if !is_sha256_hex(&request.expected_sha256) {
        return Err(CoreError::Protocol(
            "expected_sha256 must be a 64-character hexadecimal SHA-256 digest".into(),
        ));
    }
    validate_content(Scope::System, &request.content)?;
    apply_content(
        Scope::System,
        path,
        &request.expected_sha256,
        &request.content,
        Some(backup_dir),
        retain_backups,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::sha256_hex;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn request_round_trips_and_rejects_bad_envelopes() {
        let request = ApplyRequest::new(sha256_hex(b"A=1\n"), "A=2\n");
        let bytes = request.to_json().unwrap();
        assert_eq!(ApplyRequest::parse(&bytes).unwrap(), request);

        let mut bad_version: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        bad_version["version"] = 2.into();
        let err = ApplyRequest::parse(&serde_json::to_vec(&bad_version).unwrap()).unwrap_err();
        assert!(matches!(err, CoreError::Protocol(_)));

        let mut bad_digest: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        bad_digest["expected_sha256"] = "not-a-digest".into();
        assert!(ApplyRequest::parse(&serde_json::to_vec(&bad_digest).unwrap()).is_err());

        let mut unknown: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        unknown["extra"] = true.into();
        let err = ApplyRequest::parse(&serde_json::to_vec(&unknown).unwrap()).unwrap_err();
        assert!(err.to_string().contains("malformed JSON"));

        assert!(ApplyRequest::parse(b"not json").is_err());
        assert!(is_sha256_hex(&"a".repeat(64)));
        assert!(!is_sha256_hex(&"g".repeat(64)));
        assert!(!is_sha256_hex(&"a".repeat(63)));
    }

    #[test]
    fn response_serialization_hides_absent_fields() {
        let outcome = ApplyOutcome {
            changed: true,
            sha256: "a".repeat(64),
            backup_path: Some(PathBuf::from("/var/backups/sysenv-editor/environment.bak")),
        };
        let response = HelperResponse::success(&outcome);
        let json = String::from_utf8(response.to_json_line().unwrap()).unwrap();
        assert!(json.ends_with('\n'));
        assert!(!json.contains("error"));
        assert!(json.contains("\"ok\":true"));
        let parsed = HelperResponse::parse(json.as_bytes()).unwrap();
        assert_eq!(parsed.into_outcome().unwrap(), outcome);

        let failure = HelperResponse::failure("conflict", "changed");
        let json = String::from_utf8(failure.to_json_line().unwrap()).unwrap();
        assert!(!json.contains("sha256"));
        assert!(!json.contains("changed\":"));
        let parsed = HelperResponse::parse(json.as_bytes()).unwrap();
        let err = parsed.into_outcome().unwrap_err();
        assert_eq!(err.to_string(), "helper error [conflict]: changed");
    }

    #[test]
    fn success_response_requires_fields() {
        let missing = HelperResponse {
            ok: true,
            changed: None,
            sha256: None,
            backup: None,
            error: None,
        };
        assert!(matches!(
            missing.into_outcome(),
            Err(CoreError::Protocol(_))
        ));

        let bad_sha = HelperResponse {
            ok: true,
            changed: Some(false),
            sha256: Some("xyz".into()),
            backup: None,
            error: None,
        };
        assert!(matches!(
            bad_sha.into_outcome(),
            Err(CoreError::Protocol(_))
        ));
    }

    #[test]
    fn error_mapping_produces_expected_codes_and_exit_codes() {
        let cases = [
            (
                CoreError::Protocol("bad".into()),
                "invalid_request",
                EXIT_INVALID,
            ),
            (
                CoreError::Content("bad".into()),
                "invalid_content",
                EXIT_INVALID,
            ),
            (
                CoreError::Conflict {
                    expected: "a".into(),
                    actual: "b".into(),
                },
                "conflict",
                EXIT_CONFLICT,
            ),
            (
                CoreError::Permission {
                    path: PathBuf::from("/etc/environment"),
                },
                "permission",
                EXIT_PERMISSION,
            ),
            (CoreError::IoOther("disk full".into()), "io", EXIT_IO),
        ];
        for (error, expected_code, expected_exit) in cases {
            let (response, exit) = response_for_error(&error);
            assert!(!response.ok);
            assert_eq!(exit, expected_exit);
            assert_eq!(response.error.unwrap().code, expected_code);
        }
    }

    #[test]
    fn apply_request_writes_valid_content_detects_conflicts_and_backs_up() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("environment");
        let backups = dir.path().join("backups");
        fs::write(&path, "A=1\n").unwrap();

        let request = ApplyRequest::new(sha256_hex(b"A=1\n"), "A=2\nB=hello world\n");
        let outcome = apply_system_request(&request, &path, &backups, 10).unwrap();
        assert!(outcome.changed);
        assert_eq!(fs::read_to_string(&path).unwrap(), "A=2\nB=hello world\n");
        let backup = outcome.backup_path.unwrap();
        assert_eq!(fs::read_to_string(backup).unwrap(), "A=1\n");

        // Replaying the same stale request now conflicts.
        let err = apply_system_request(&request, &path, &backups, 10).unwrap_err();
        assert!(err.is_conflict());
        let (response, exit) = response_for_error(&err);
        assert_eq!(exit, EXIT_CONFLICT);
        assert_eq!(response.error.unwrap().code, "conflict");

        // A fresh request with matching digest succeeds.
        let fresh = ApplyRequest::new(sha256_hex(b"A=2\nB=hello world\n"), "A=3\n");
        assert!(
            apply_system_request(&fresh, &path, &backups, 10)
                .unwrap()
                .changed
        );
    }

    #[test]
    fn apply_request_rejects_invalid_content_and_bad_versions() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("environment");
        let backups = dir.path().join("backups");
        fs::write(&path, "A=1\n").unwrap();
        let good_digest = sha256_hex(b"A=1\n");

        let bad_content = ApplyRequest::new(good_digest.clone(), "A=2\nnot valid\n");
        let err = apply_system_request(&bad_content, &path, &backups, 10).unwrap_err();
        assert!(matches!(err, CoreError::Content(_)));
        assert_eq!(fs::read_to_string(&path).unwrap(), "A=1\n");

        let bad_version = ApplyRequest {
            version: 99,
            expected_sha256: good_digest,
            content: "A=2\n".into(),
        };
        let err = apply_system_request(&bad_version, &path, &backups, 10).unwrap_err();
        assert!(matches!(err, CoreError::Protocol(_)));
    }
}
