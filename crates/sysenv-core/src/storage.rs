//! Safe file reads, atomic writes, backups and hash-checked apply operations.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tempfile::Builder as TempBuilder;

use crate::codec::validate_content;
use crate::error::CoreError;
use crate::helper::ApplyOutcome;
use crate::scope::Scope;

/// Snapshot of a file on disk used for optimistic concurrency checks.
#[derive(Debug, Clone)]
pub struct StoredFile {
    pub bytes: Option<Vec<u8>>,
    pub sha256: String,
    pub mode: Option<u32>,
}

/// Computes the lowercase hexadecimal SHA-256 digest of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(output, "{byte:02x}");
    }
    output
}

/// Reads a file, returning `None` when it does not exist.
///
/// # Errors
/// Returns a permission or I/O error for any failure other than `NotFound`.
pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, CoreError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(CoreError::from_io(path, error)),
    }
}

/// Reads a UTF-8 file, returning `None` when it does not exist.
///
/// # Errors
/// Returns a permission, I/O or content error.
pub fn read_optional_string(path: &Path) -> Result<Option<String>, CoreError> {
    let Some(bytes) = read_optional(path)? else {
        return Ok(None);
    };
    String::from_utf8(bytes).map(Some).map_err(|_| {
        CoreError::Content(format!(
            "{} is not valid UTF-8 and cannot be edited safely",
            path.display()
        ))
    })
}

/// Reads a file snapshot including SHA-256 and mode. A missing file is treated
/// as empty content with the SHA-256 of zero bytes.
///
/// # Errors
/// Returns a permission or I/O error.
pub fn read_file_state(path: &Path) -> Result<StoredFile, CoreError> {
    match fs::read(path) {
        Ok(bytes) => {
            let mode = fs::metadata(path)
                .map(|metadata| metadata.permissions().mode() & 0o777)
                .ok();
            let sha256 = sha256_hex(&bytes);
            Ok(StoredFile {
                bytes: Some(bytes),
                sha256,
                mode,
            })
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(StoredFile {
            bytes: None,
            sha256: sha256_hex(b""),
            mode: None,
        }),
        Err(error) => Err(CoreError::from_io(path, error)),
    }
}

fn map_path_error(path: &Path, error: std::io::Error) -> CoreError {
    CoreError::from_io(path, error)
}

/// Atomically writes `bytes` to `path` with the given mode.
///
/// The data is written to a temporary file in the same directory, flushed to
/// disk, assigned `mode & 0o777`, then renamed over the target. The parent
/// directory is fsynced afterwards so the rename survives a crash.
///
/// # Errors
/// Returns a permission or I/O error. The original file is left untouched on
/// any failure before the rename.
pub fn atomic_write(path: &Path, bytes: &[u8], mode: u32) -> Result<(), CoreError> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| map_path_error(parent, error))?;

    let mut temp = TempBuilder::new()
        .prefix(".sysenv-editor-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(|error| map_path_error(parent, error))?;
    temp.write_all(bytes)
        .map_err(|error| map_path_error(path, error))?;
    temp.as_file()
        .sync_all()
        .map_err(|error| map_path_error(path, error))?;
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(mode & 0o777))
        .map_err(|error| map_path_error(path, error))?;
    temp.persist(path)
        .map_err(|error| map_path_error(path, error.error))?;

    // fsync the directory entry so the rename is durable.
    match File::open(parent).and_then(|dir| dir.sync_all()) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => Ok(()),
        Err(error) => Err(map_path_error(parent, error)),
    }
}

fn timestamp_parts() -> (u64, u32) {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => (duration.as_secs(), duration.subsec_nanos()),
        Err(_) => (0, 0),
    }
}

fn create_backup(
    target: &Path,
    backup_dir: &Path,
    bytes: &[u8],
    retain: usize,
) -> Result<PathBuf, CoreError> {
    fs::create_dir_all(backup_dir).map_err(|error| map_path_error(backup_dir, error))?;
    fs::set_permissions(backup_dir, fs::Permissions::from_mode(0o700))
        .map_err(|error| map_path_error(backup_dir, error))?;

    let base = target.file_name().map_or_else(
        || "environment".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    let (seconds, nanos) = timestamp_parts();
    let pid = std::process::id();

    let mut last_error = None;
    for attempt in 0..100u32 {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!(".{attempt}")
        };
        let candidate =
            backup_dir.join(format!("{base}.{seconds:010}.{nanos:09}.{pid}{suffix}.bak"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&candidate)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&candidate);
                    return Err(map_path_error(&candidate, error));
                }
                prune_backups(backup_dir, retain);
                return Ok(candidate);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                last_error = Some(error);
            }
            Err(error) => return Err(map_path_error(&candidate, error)),
        }
    }
    Err(map_path_error(
        backup_dir,
        last_error
            .unwrap_or_else(|| std::io::Error::other("could not allocate a backup file name")),
    ))
}

fn prune_backups(backup_dir: &Path, retain: usize) {
    let backups = backup_paths(backup_dir);
    for stale in backups.into_iter().skip(retain) {
        let _ = fs::remove_file(stale);
    }
}

/// Lists backup files in `backup_dir`, newest first (by encoded timestamp).
#[must_use]
pub fn backup_paths(backup_dir: &Path) -> Vec<PathBuf> {
    let mut names: Vec<PathBuf> = fs::read_dir(backup_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            (path.is_file() && name.ends_with(".bak")).then_some(path)
        })
        .collect();
    names.sort_by(|left, right| right.file_name().cmp(&left.file_name()));
    names
}

/// Validates, conflict-checks, backs up and atomically applies new file content.
///
/// A backup is created only when an existing file actually changes. When the
/// content already matches the file byte-for-byte, no write or backup occurs.
///
/// # Errors
/// Returns [`CoreError::Content`] for unsafe content, [`CoreError::Conflict`]
/// when `expected_sha256` does not match the file, or an I/O/permission error.
pub fn apply_content(
    scope: Scope,
    path: &Path,
    expected_sha256: &str,
    content: &str,
    backup_dir: Option<&Path>,
    retain_backups: usize,
) -> Result<ApplyOutcome, CoreError> {
    validate_content(scope, content)?;
    let current = read_file_state(path)?;
    if !current.sha256.eq_ignore_ascii_case(expected_sha256) {
        return Err(CoreError::Conflict {
            expected: expected_sha256.to_owned(),
            actual: current.sha256,
        });
    }
    let new_bytes = content.as_bytes();
    let new_sha256 = sha256_hex(new_bytes);
    if current.bytes.as_deref() == Some(new_bytes) {
        return Ok(ApplyOutcome {
            changed: false,
            sha256: new_sha256,
            backup_path: None,
        });
    }

    let backup_path = match (backup_dir, current.bytes.as_deref()) {
        (Some(dir), Some(old_bytes)) => Some(create_backup(path, dir, old_bytes, retain_backups)?),
        _ => None,
    };
    atomic_write(path, new_bytes, current.mode.unwrap_or(0o644))?;
    Ok(ApplyOutcome {
        changed: true,
        sha256: new_sha256,
        backup_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn read_optional_handles_missing_and_existing_files() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("missing");
        assert!(read_optional(&path).unwrap().is_none());
        assert!(read_optional_string(&path).unwrap().is_none());

        fs::write(&path, "A=1\n").unwrap();
        assert_eq!(read_optional(&path).unwrap().unwrap(), b"A=1\n");
        assert_eq!(read_optional_string(&path).unwrap().unwrap(), "A=1\n");
    }

    #[test]
    fn read_optional_string_rejects_invalid_utf8() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("binary");
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert!(matches!(
            read_optional_string(&path),
            Err(CoreError::Content(_))
        ));
    }

    #[test]
    fn atomic_write_sets_mode_and_leaves_no_temp_files() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("nested").join("environment");
        atomic_write(&path, b"A=1\n", 0o640).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"A=1\n");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        let entries: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap().collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].as_ref().unwrap().file_name(), "environment");

        // Overwrite atomically and keep original owner-only permissions.
        atomic_write(&path, b"A=2\n", 0o600).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"A=2\n");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn apply_creates_missing_file_without_backup() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("environment");
        let backups = dir.path().join("backups");
        let outcome = apply_content(
            Scope::System,
            &path,
            &sha256_hex(b""),
            "A=1\n",
            Some(&backups),
            3,
        )
        .unwrap();
        assert!(outcome.changed);
        assert!(outcome.backup_path.is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), "A=1\n");
        assert!(!backups.exists());
    }

    #[test]
    fn apply_creates_private_backup_and_preserves_mode() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("environment");
        let backups = dir.path().join("backups");
        fs::write(&path, "A=1\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let expected = sha256_hex(b"A=1\n");

        let outcome =
            apply_content(Scope::System, &path, &expected, "A=2\n", Some(&backups), 5).unwrap();
        assert!(outcome.changed);
        assert_eq!(outcome.sha256, sha256_hex(b"A=2\n"));
        let backup = outcome.backup_path.expect("backup path");
        assert_eq!(fs::read_to_string(&backup).unwrap(), "A=1\n");
        assert_eq!(
            fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&backups).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "A=2\n");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[test]
    fn apply_with_identical_content_is_a_noop() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("environment");
        let backups = dir.path().join("backups");
        fs::write(&path, "A=1\n").unwrap();
        let outcome = apply_content(
            Scope::System,
            &path,
            &sha256_hex(b"A=1\n"),
            "A=1\n",
            Some(&backups),
            5,
        )
        .unwrap();
        assert!(!outcome.changed);
        assert!(outcome.backup_path.is_none());
        assert!(!backups.exists());
    }

    #[test]
    fn apply_detects_conflicts_without_writing_or_backing_up() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("environment");
        let backups = dir.path().join("backups");
        fs::write(&path, "A=concurrent\n").unwrap();
        let err = apply_content(
            Scope::System,
            &path,
            &sha256_hex(b"A=original\n"),
            "A=mine\n",
            Some(&backups),
            5,
        )
        .unwrap_err();
        assert!(err.is_conflict(), "expected conflict, got {err:?}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "A=concurrent\n");
        assert!(!backups.exists());
    }

    #[test]
    fn apply_rejects_invalid_content_before_touching_disk() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("environment");
        fs::write(&path, "A=1\n").unwrap();
        let err = apply_content(
            Scope::System,
            &path,
            &sha256_hex(b"A=1\n"),
            "not valid\n",
            None,
            5,
        )
        .unwrap_err();
        assert!(matches!(err, CoreError::Content(_)));
        assert_eq!(fs::read_to_string(&path).unwrap(), "A=1\n");
    }

    #[test]
    fn backups_rotate_with_retention_limit_newest_kept() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("environment");
        let backups = dir.path().join("backups");
        let mut expected = sha256_hex(b"");
        for i in 0..5 {
            let content = format!("A={i}\n");
            apply_content(Scope::System, &path, &expected, &content, Some(&backups), 3).unwrap();
            expected = sha256_hex(content.as_bytes());
            // Make backup names strictly increasing even on coarse clocks.
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let saved = backup_paths(&backups);
        assert_eq!(saved.len(), 3, "retention should keep three backups");
        let contents: Vec<String> = saved
            .iter()
            .map(|backup| fs::read_to_string(backup).unwrap())
            .collect();
        // Each write backs up the previous version first, so the three newest
        // backups are 3, 2 and 1 (the backup of 4 would only exist after a sixth write).
        assert_eq!(contents, ["A=3\n", "A=2\n", "A=1\n"]);
    }

    #[test]
    fn missing_parent_directory_is_created_for_user_files() {
        let dir = TempDir::new().unwrap();
        let path = dir
            .path()
            .join("config")
            .join("environment.d")
            .join("90-test.conf");
        apply_content(Scope::User, &path, &sha256_hex(b""), "A=\"1\"\n", None, 3).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "A=\"1\"\n");
    }
}
