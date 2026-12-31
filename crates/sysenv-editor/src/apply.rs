//! Apply planning and execution, separated from GTK so it can be unit-tested.

use sysenv_core::{ApplyOutcome, CoreError, Scope};

use crate::backend::EnvironmentBackend;
use crate::state::AppState;

/// One scope's pending content, ready to be written by a worker thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyJob {
    pub scope: Scope,
    pub content: String,
    pub expected_sha256: String,
}

/// Builds the ordered apply jobs from the current drafts.
///
/// System runs before User so an authentication cancellation leaves both
/// scopes untouched instead of applying only the user changes.
///
/// # Errors
/// Returns an error if a draft cannot be serialized or validated.
pub fn plan_jobs(state: &AppState) -> Result<Vec<ApplyJob>, CoreError> {
    state
        .dirty_scopes()
        .into_iter()
        .map(|scope| {
            Ok(ApplyJob {
                scope,
                content: state.draft_text(scope)?,
                expected_sha256: state.baseline_sha256(scope).to_owned(),
            })
        })
        .collect()
}

/// Runs jobs in order, stopping at the first error so a failed System write
/// never proceeds to an unauthenticated User write.
#[must_use]
pub fn run_jobs(
    backend: &dyn EnvironmentBackend,
    jobs: &[ApplyJob],
) -> Vec<(Scope, Result<ApplyOutcome, CoreError>)> {
    let mut results = Vec::with_capacity(jobs.len());
    for job in jobs {
        let outcome = match job.scope {
            Scope::System => backend.apply_system(&job.content, &job.expected_sha256),
            Scope::User => backend.apply_user(&job.content, &job.expected_sha256),
        };
        let failed = outcome.is_err();
        results.push((job.scope, outcome));
        if failed {
            break;
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use sysenv_core::helper::is_sha256_hex;

    use super::*;
    use crate::backend::{BackendPaths, EnvironmentBackend};
    use crate::state::LoadedScope;

    fn loaded(scope: Scope, text: &str) -> LoadedScope {
        LoadedScope {
            document: sysenv_core::EnvDocument::parse(scope, text),
            sha256: sysenv_core::sha256_hex(text.as_bytes()),
        }
    }

    #[test]
    fn plan_jobs_is_empty_when_clean() {
        let state = AppState::new(
            loaded(Scope::System, "A=1\n"),
            loaded(Scope::User, "B=\"2\"\n"),
            Vec::new(),
        );
        assert!(plan_jobs(&state).unwrap().is_empty());
    }

    #[test]
    fn plan_jobs_orders_system_before_user_with_encoded_content_and_digests() {
        let mut state = AppState::new(
            loaded(Scope::System, "A=1\n"),
            loaded(Scope::User, "B=\"2\"\n"),
            Vec::new(),
        );
        state
            .update_variable(Scope::User, "B", "B", "hello world")
            .unwrap();
        state.add_variable(Scope::System, "S", "3").unwrap();

        let jobs = plan_jobs(&state).unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].scope, Scope::System);
        assert_eq!(jobs[0].content, "A=1\nS=3\n");
        assert_eq!(jobs[0].expected_sha256, sysenv_core::sha256_hex(b"A=1\n"));
        assert_eq!(jobs[1].scope, Scope::User);
        assert_eq!(jobs[1].content, "B=\"hello world\"\n");
        assert_eq!(
            jobs[1].expected_sha256,
            sysenv_core::sha256_hex(b"B=\"2\"\n")
        );
        assert!(jobs.iter().all(|job| is_sha256_hex(&job.expected_sha256)));
    }

    #[test]
    fn plan_jobs_only_includes_dirty_scopes() {
        let mut state = AppState::new(
            loaded(Scope::System, "A=1\n"),
            loaded(Scope::User, ""),
            Vec::new(),
        );
        state.add_variable(Scope::User, "U", "1").unwrap();
        let jobs = plan_jobs(&state).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].scope, Scope::User);
    }

    struct ScriptedBackend {
        paths: BackendPaths,
        calls: Mutex<Vec<String>>,
        system: Mutex<Option<Result<ApplyOutcome, CoreError>>>,
        user: Mutex<Option<Result<ApplyOutcome, CoreError>>>,
    }

    impl EnvironmentBackend for ScriptedBackend {
        fn paths(&self) -> &BackendPaths {
            &self.paths
        }

        fn load(&self, _scope: Scope) -> Result<LoadedScope, CoreError> {
            unreachable!("not used")
        }

        fn runtime_environment(&self) -> Vec<(String, String)> {
            Vec::new()
        }

        fn apply_user(
            &self,
            content: &str,
            expected_sha256: &str,
        ) -> Result<ApplyOutcome, CoreError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("user:{expected_sha256}:{content}"));
            self.user
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| Err(CoreError::IoOther("user result already consumed".into())))
        }

        fn apply_system(
            &self,
            content: &str,
            expected_sha256: &str,
        ) -> Result<ApplyOutcome, CoreError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("system:{expected_sha256}:{content}"));
            self.system
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| Err(CoreError::IoOther("system result already consumed".into())))
        }
    }

    fn scripted(
        system: Result<ApplyOutcome, CoreError>,
        user: Result<ApplyOutcome, CoreError>,
    ) -> ScriptedBackend {
        ScriptedBackend {
            paths: BackendPaths {
                system_env: PathBuf::from("/tmp/sys"),
                user_env: PathBuf::from("/tmp/user"),
                helper: PathBuf::from("/tmp/helper"),
                system_backups: PathBuf::from("/tmp/sys-backups"),
                user_backups: PathBuf::from("/tmp/user-backups"),
            },
            calls: Mutex::new(Vec::new()),
            system: Mutex::new(Some(system)),
            user: Mutex::new(Some(user)),
        }
    }

    fn outcome(content: &str) -> ApplyOutcome {
        ApplyOutcome {
            changed: true,
            sha256: sysenv_core::sha256_hex(content.as_bytes()),
            backup_path: None,
        }
    }

    fn job(scope: Scope, content: &str) -> ApplyJob {
        ApplyJob {
            scope,
            content: content.to_owned(),
            expected_sha256: "a".repeat(64),
        }
    }

    #[test]
    fn run_jobs_executes_both_scopes_in_order_on_success() {
        let backend = scripted(Ok(outcome("S=1\n")), Ok(outcome("U=2\n")));
        let jobs = vec![job(Scope::System, "S=1\n"), job(Scope::User, "U=2\n")];
        let results = run_jobs(&backend, &jobs);
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|(_, result)| result.is_ok()));
        assert_eq!(results[0].0, Scope::System);
        assert_eq!(results[1].0, Scope::User);
        let calls = backend.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].starts_with("system:"));
        assert!(calls[1].starts_with("user:"));
    }

    #[test]
    fn run_jobs_stops_after_system_failure_and_does_not_touch_user() {
        let backend = scripted(
            Err(CoreError::Helper {
                code: "cancelled".into(),
                message: "Authentication was cancelled".into(),
            }),
            Ok(outcome("U=2\n")),
        );
        let jobs = vec![job(Scope::System, "S=1\n"), job(Scope::User, "U=2\n")];
        let results = run_jobs(&backend, &jobs);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0, Scope::System);
        assert!(results[0].1.is_err());
        let calls = backend.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].starts_with("system:"));
    }

    #[test]
    fn run_jobs_reports_system_success_then_user_failure() {
        let backend = scripted(
            Ok(outcome("S=1\n")),
            Err(CoreError::Conflict {
                expected: "old".into(),
                actual: "new".into(),
            }),
        );
        let jobs = vec![job(Scope::System, "S=1\n"), job(Scope::User, "U=2\n")];
        let results = run_jobs(&backend, &jobs);
        assert_eq!(results.len(), 2);
        assert!(results[0].1.is_ok());
        assert!(results[1].1.as_ref().unwrap_err().is_conflict());
        assert_eq!(results[1].0, Scope::User);
    }

    #[test]
    fn run_jobs_with_no_jobs_does_nothing() {
        let backend = scripted(Ok(outcome("")), Ok(outcome("")));
        assert!(run_jobs(&backend, &[]).is_empty());
        assert!(backend.calls.lock().unwrap().is_empty());
    }
}
