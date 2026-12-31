use std::collections::BTreeSet;

use crate::document::EnvDocument;
use crate::scope::Scope;

/// The kind of change applied to one variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// Variable did not exist before.
    Added,
    /// Variable existed and its value differs.
    Modified,
    /// Variable existed before and no longer does.
    Removed,
}

impl ChangeKind {
    /// Short uppercase label used in previews.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Added => "NEW",
            Self::Modified => "CHANGED",
            Self::Removed => "REMOVED",
        }
    }
}

/// One variable-level change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueChange {
    pub key: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

impl ValueChange {
    /// Classifies the change.
    #[must_use]
    pub fn kind(&self) -> ChangeKind {
        match (&self.before, &self.after) {
            (None, Some(_)) => ChangeKind::Added,
            (Some(_), Some(_)) => ChangeKind::Modified,
            (Some(_), None) => ChangeKind::Removed,
            (None, None) => unreachable!("a change always has a before or after value"),
        }
    }
}

/// Changes within one scope, sorted by variable name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeDiff {
    pub scope: Scope,
    pub changes: Vec<ValueChange>,
}

impl ScopeDiff {
    /// Whether this scope has no changes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }
}

/// All pending changes across scopes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangeSet {
    pub scopes: Vec<ScopeDiff>,
}

impl ChangeSet {
    /// Computes the variable-level diff between two versions of a document.
    ///
    /// Comment and formatting-only differences are intentionally ignored.
    #[must_use]
    pub fn between(entries: &[(Scope, &EnvDocument, &EnvDocument)]) -> Self {
        let scopes = entries
            .iter()
            .map(|(scope, before, after)| diff_documents(*scope, before, after))
            .filter(|diff| !diff.is_empty())
            .collect();
        Self { scopes }
    }

    /// Whether there are no changes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.scopes.iter().all(ScopeDiff::is_empty)
    }

    /// Total number of variable-level changes.
    #[must_use]
    pub fn total_changes(&self) -> usize {
        self.scopes.iter().map(|diff| diff.changes.len()).sum()
    }

    /// Human summary, e.g. `"3 changes in 2 scopes"`.
    #[must_use]
    pub fn summary(&self) -> String {
        let count = self.total_changes();
        let scopes = self.scopes.iter().filter(|diff| !diff.is_empty()).count();
        if count == 0 {
            "No changes".into()
        } else if scopes <= 1 {
            format!("{count} {} in 1 scope", plural_changes(count))
        } else {
            format!("{count} {} in {scopes} scopes", plural_changes(count))
        }
    }
}

fn plural_changes(count: usize) -> &'static str {
    if count == 1 {
        "change"
    } else {
        "changes"
    }
}

/// Computes the variable-level diff for one scope.
#[must_use]
pub fn diff_documents(scope: Scope, before: &EnvDocument, after: &EnvDocument) -> ScopeDiff {
    let before_map = before.effective();
    let after_map = after.effective();
    let keys: BTreeSet<&String> = before_map.keys().chain(after_map.keys()).collect();
    let changes = keys
        .into_iter()
        .filter_map(|key| {
            let old = before_map.get(key).cloned();
            let new = after_map.get(key).cloned();
            (old != new).then(|| ValueChange {
                key: key.clone(),
                before: old,
                after: new,
            })
        })
        .collect();
    ScopeDiff { scope, changes }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(scope: Scope, text: &str) -> EnvDocument {
        EnvDocument::parse(scope, text)
    }

    #[test]
    fn detects_added_modified_and_removed_variables() {
        let before = doc(Scope::System, "KEEP=1\nCHANGE=old\nREMOVE=gone\n");
        let after = doc(Scope::System, "KEEP=1\nCHANGE=new\nADD=new\n");
        let diff = diff_documents(Scope::System, &before, &after);
        assert_eq!(diff.changes.len(), 3);

        assert_eq!(diff.changes[0].key, "ADD");
        assert_eq!(diff.changes[0].kind(), ChangeKind::Added);
        assert_eq!(diff.changes[0].after.as_deref(), Some("new"));

        assert_eq!(diff.changes[1].key, "CHANGE");
        assert_eq!(diff.changes[1].kind(), ChangeKind::Modified);
        assert_eq!(diff.changes[1].before.as_deref(), Some("old"));
        assert_eq!(diff.changes[1].after.as_deref(), Some("new"));

        assert_eq!(diff.changes[2].key, "REMOVE");
        assert_eq!(diff.changes[2].kind(), ChangeKind::Removed);
        assert_eq!(diff.changes[2].before.as_deref(), Some("gone"));
    }

    #[test]
    fn comments_only_changes_are_not_dirty() {
        let before = doc(Scope::User, "# one\nA=1\n");
        let mut after = before.clone();
        // A new doc with a different header/comment but same variables.
        after.set("A", "1").unwrap();
        assert!(diff_documents(Scope::User, &before, &after).is_empty());

        let other = doc(Scope::User, "# completely different\n\nA=\"1\"\n");
        assert!(diff_documents(Scope::User, &before, &other).is_empty());
    }

    #[test]
    fn changeset_aggregates_scopes_and_summarizes() {
        let sys_before = doc(Scope::System, "A=1\n");
        let sys_after = doc(Scope::System, "A=2\nB=3\n");
        let user_before = doc(Scope::User, "X=1\n");
        let user_after = doc(Scope::User, "X=1\nY=2\n");
        let set = ChangeSet::between(&[
            (Scope::System, &sys_before, &sys_after),
            (Scope::User, &user_before, &user_after),
        ]);
        assert_eq!(set.scopes.len(), 2);
        assert_eq!(set.total_changes(), 3);
        assert_eq!(set.summary(), "3 changes in 2 scopes");
        assert!(!set.is_empty());
    }

    #[test]
    fn empty_changeset_reports_no_changes() {
        let empty = ChangeSet::default();
        assert!(empty.is_empty());
        assert_eq!(empty.total_changes(), 0);
        assert_eq!(empty.summary(), "No changes");
    }

    #[test]
    fn changes_are_sorted_by_key() {
        let before = doc(Scope::System, "Z=1\nA=1\n");
        let after = doc(Scope::System, "Z=2\nA=2\nM=3\n");
        let diff = diff_documents(Scope::System, &before, &after);
        let keys: Vec<&str> = diff.changes.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["A", "M", "Z"]);
    }
}
