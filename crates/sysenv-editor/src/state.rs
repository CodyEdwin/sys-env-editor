//! Observable application state, independent of GTK widgets.
//!
//! Keeping drafts, baselines, change counting and row derivation in this module
//! makes the editing rules unit-testable without a display server.

use std::collections::{BTreeMap, BTreeSet};

use sysenv_core::{
    diff_documents, validate_name, validate_value, ChangeKind, ChangeSet, CoreError, EnvDocument,
    Scope,
};

/// Top-level pages in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Overview,
    System,
    User,
    Session,
}

impl Page {
    /// Pages in sidebar order.
    pub const ALL: [Self; 4] = [Self::Overview, Self::System, Self::User, Self::Session];

    /// Title shown in the page header.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Overview => "All variables",
            Self::System => "System variables",
            Self::User => "User variables",
            Self::Session => "Current session",
        }
    }

    /// Scope edited by this page, if any.
    #[must_use]
    pub const fn editable_scope(self) -> Option<Scope> {
        match self {
            Self::System => Some(Scope::System),
            Self::User => Some(Scope::User),
            Self::Overview | Self::Session => None,
        }
    }
}

/// Which layer a row in the current view comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowOrigin {
    System,
    User,
    Session,
}

impl RowOrigin {
    /// Short label used in badges.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::User => "User",
            Self::Session => "Session",
        }
    }
}

/// One display row derived from the current drafts and runtime environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableRow {
    pub key: String,
    pub value: String,
    pub origin: RowOrigin,
    /// True only on the System/User pages where row actions are available.
    pub editable: bool,
    /// Pending change relative to the baseline, if this value is new or modified.
    pub change: Option<ChangeKind>,
    /// Extra context, primarily for merged Overview rows.
    pub detail: Option<String>,
}

/// A file loaded from disk along with its raw-byte digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedScope {
    pub document: EnvDocument,
    pub sha256: String,
}

#[derive(Debug, Clone)]
struct ScopeState {
    baseline: EnvDocument,
    draft: EnvDocument,
    baseline_sha256: String,
}

/// Complete UI state for the main window.
#[derive(Debug, Clone)]
pub struct AppState {
    system: ScopeState,
    user: ScopeState,
    runtime: BTreeMap<String, String>,
    pub page: Page,
    pub query: String,
}

const fn scope_index(scope: Scope) -> usize {
    match scope {
        Scope::System => 0,
        Scope::User => 1,
    }
}

impl AppState {
    /// Creates state from loaded scopes and the current process environment.
    #[must_use]
    pub fn new(system: LoadedScope, user: LoadedScope, runtime: Vec<(String, String)>) -> Self {
        let runtime = runtime.into_iter().collect();
        Self {
            system: ScopeState {
                baseline: system.document.clone(),
                draft: system.document,
                baseline_sha256: system.sha256,
            },
            user: ScopeState {
                baseline: user.document.clone(),
                draft: user.document,
                baseline_sha256: user.sha256,
            },
            runtime,
            page: Page::Overview,
            query: String::new(),
        }
    }

    fn scope_state(&self, scope: Scope) -> &ScopeState {
        match scope {
            Scope::System => &self.system,
            Scope::User => &self.user,
        }
    }

    fn scope_state_mut(&mut self, scope: Scope) -> &mut ScopeState {
        match scope {
            Scope::System => &mut self.system,
            Scope::User => &mut self.user,
        }
    }

    /// The saved-on-disk baseline document for a scope.
    #[must_use]
    pub fn baseline(&self, scope: Scope) -> &EnvDocument {
        &self.scope_state(scope).baseline
    }

    /// The editable draft document for a scope.
    #[must_use]
    pub fn draft(&self, scope: Scope) -> &EnvDocument {
        &self.scope_state(scope).draft
    }

    /// SHA-256 digest of the raw file bytes matching the baseline.
    #[must_use]
    pub fn baseline_sha256(&self, scope: Scope) -> &str {
        &self.scope_state(scope).baseline_sha256
    }

    /// Replaces baseline and draft with content freshly loaded from disk.
    pub fn load_scope(&mut self, scope: Scope, loaded: LoadedScope) {
        let state = self.scope_state_mut(scope);
        state.baseline = loaded.document.clone();
        state.draft = loaded.document;
        state.baseline_sha256 = loaded.sha256;
    }

    /// Updates the baseline after an external change (e.g. a conflict) while
    /// keeping the user's draft so no edits are lost.
    pub fn refresh_baseline(&mut self, scope: Scope, loaded: LoadedScope) {
        let state = self.scope_state_mut(scope);
        state.baseline = loaded.document;
        state.baseline_sha256 = loaded.sha256;
    }

    /// Marks the draft as successfully applied: baseline becomes the draft and
    /// the expected file digest is updated to the digest reported by the write.
    pub fn mark_applied(&mut self, scope: Scope, new_sha256: String) {
        let state = self.scope_state_mut(scope);
        state.baseline = state.draft.clone();
        state.baseline_sha256 = new_sha256;
    }

    /// Replaces the read-only runtime variable list.
    pub fn set_runtime(&mut self, runtime: Vec<(String, String)>) {
        self.runtime = runtime.into_iter().collect();
    }

    /// Whether a scope has unapplied variable changes. Comment-only edits are
    /// intentionally not considered changes.
    #[must_use]
    pub fn is_dirty(&self, scope: Scope) -> bool {
        !self.diff_for(scope).changes.is_empty()
    }

    /// Number of pending variable changes in one scope.
    #[must_use]
    pub fn change_count(&self, scope: Scope) -> usize {
        diff_documents(
            scope,
            &self.scope_state(scope).baseline,
            &self.scope_state(scope).draft,
        )
        .changes
        .len()
    }

    fn diff_for(&self, scope: Scope) -> sysenv_core::ScopeDiff {
        let state = self.scope_state(scope);
        diff_documents(scope, &state.baseline, &state.draft)
    }

    /// Combined pending changes across scopes, in apply order.
    #[must_use]
    pub fn change_set(&self) -> ChangeSet {
        ChangeSet::between(&[
            (Scope::System, &self.system.baseline, &self.system.draft),
            (Scope::User, &self.user.baseline, &self.user.draft),
        ])
    }

    /// Scopes with pending changes in apply order (System first).
    #[must_use]
    pub fn dirty_scopes(&self) -> Vec<Scope> {
        Scope::ALL
            .into_iter()
            .filter(|scope| self.is_dirty(*scope))
            .collect()
    }

    /// Total pending variable changes across both scopes.
    #[must_use]
    pub fn total_changes(&self) -> usize {
        self.change_count(Scope::System) + self.change_count(Scope::User)
    }

    /// Applies the user's draft text for a scope, validated for writing.
    ///
    /// # Errors
    /// Returns a validation or content error if the draft cannot be written.
    pub fn draft_text(&self, scope: Scope) -> Result<String, CoreError> {
        self.scope_state(scope).draft.to_validated_text()
    }

    /// Number of distinct variables in the drafts of both persistent scopes.
    #[must_use]
    pub fn overview_count(&self) -> usize {
        let mut keys: BTreeSet<String> = self.system.draft.effective().into_keys().collect();
        keys.extend(self.user.draft.effective().into_keys());
        keys.len()
    }

    /// Number of variables in the read-only session environment.
    #[must_use]
    pub fn session_count(&self) -> usize {
        self.runtime.len()
    }

    /// Number of variables in a scope's draft.
    #[must_use]
    pub fn scope_count(&self, scope: Scope) -> usize {
        self.scope_state(scope).draft.len()
    }

    /// Number of variables shown on a page before search filtering.
    #[must_use]
    pub fn page_count(&self, page: Page) -> usize {
        match page {
            Page::Overview => self.overview_count(),
            Page::System => self.scope_count(Scope::System),
            Page::User => self.scope_count(Scope::User),
            Page::Session => self.session_count(),
        }
    }

    /// Rows for a page, sorted by variable name, before search filtering.
    #[must_use]
    pub fn rows_for(&self, page: Page) -> Vec<VariableRow> {
        match page {
            Page::Overview => self.overview_rows(),
            Page::System => self.scope_rows(Scope::System),
            Page::User => self.scope_rows(Scope::User),
            Page::Session => self.session_rows(),
        }
    }

    /// Rows for the current page filtered by the current search query.
    #[must_use]
    pub fn filtered_rows(&self) -> Vec<VariableRow> {
        filter_rows(self.rows_for(self.page), &self.query)
    }

    fn scope_rows(&self, scope: Scope) -> Vec<VariableRow> {
        let state = self.scope_state(scope);
        let baseline = state.baseline.effective();
        let origin = match scope {
            Scope::System => RowOrigin::System,
            Scope::User => RowOrigin::User,
        };
        state
            .draft
            .effective()
            .into_iter()
            .map(|(key, value)| {
                let change = change_kind(baseline.get(&key).map(String::as_str), &value);
                VariableRow {
                    key,
                    value,
                    origin,
                    editable: true,
                    change,
                    detail: None,
                }
            })
            .collect()
    }

    fn overview_rows(&self) -> Vec<VariableRow> {
        let system_base = self.system.baseline.effective();
        let user_base = self.user.baseline.effective();
        let system = self.system.draft.effective();
        let user = self.user.draft.effective();
        let keys: BTreeSet<&String> = system.keys().chain(user.keys()).collect();
        let mut rows = Vec::with_capacity(keys.len());
        for key in keys {
            let row = match (system.get(key), user.get(key)) {
                (Some(system_value), Some(user_value)) => {
                    let detail = if system_value == user_value {
                        format!("Also defined in System: {system_value}")
                    } else {
                        format!("Overrides System value: {system_value}")
                    };
                    VariableRow {
                        key: key.clone(),
                        value: user_value.clone(),
                        origin: RowOrigin::User,
                        editable: false,
                        change: change_kind(user_base.get(key).map(String::as_str), user_value),
                        detail: Some(detail),
                    }
                }
                (None, Some(user_value)) => VariableRow {
                    key: key.clone(),
                    value: user_value.clone(),
                    origin: RowOrigin::User,
                    editable: false,
                    change: change_kind(user_base.get(key).map(String::as_str), user_value),
                    detail: None,
                },
                (Some(system_value), None) => VariableRow {
                    key: key.clone(),
                    value: system_value.clone(),
                    origin: RowOrigin::System,
                    editable: false,
                    change: change_kind(system_base.get(key).map(String::as_str), system_value),
                    detail: None,
                },
                (None, None) => continue,
            };
            rows.push(row);
        }
        rows
    }

    fn session_rows(&self) -> Vec<VariableRow> {
        self.runtime
            .iter()
            .map(|(key, value)| VariableRow {
                key: key.clone(),
                value: value.clone(),
                origin: RowOrigin::Session,
                editable: false,
                change: None,
                detail: None,
            })
            .collect()
    }

    /// Adds a new variable to a scope's draft.
    ///
    /// # Errors
    /// Returns a validation error for an invalid name/value or when the
    /// variable already exists in that scope.
    pub fn add_variable(&mut self, scope: Scope, key: &str, value: &str) -> Result<(), CoreError> {
        let key = key.trim();
        validate_name(key)?;
        validate_value(scope, value)?;
        if self.scope_state(scope).draft.contains_key(key) {
            return Err(CoreError::Validation(format!(
                "{key} is already defined in {scope}. Edit the existing variable instead."
            )));
        }
        self.scope_state_mut(scope).draft.set(key, value)?;
        Ok(())
    }

    /// Updates an existing variable, optionally renaming it.
    ///
    /// # Errors
    /// Returns a validation error for invalid fields, a missing original
    /// variable, or a rename collision. The draft is unchanged on error.
    pub fn update_variable(
        &mut self,
        scope: Scope,
        original_key: &str,
        new_key: &str,
        value: &str,
    ) -> Result<(), CoreError> {
        let new_key = new_key.trim();
        if !self.scope_state(scope).draft.contains_key(original_key) {
            return Err(CoreError::Validation(format!(
                "{original_key} no longer exists in {scope}."
            )));
        }
        validate_name(new_key)?;
        validate_value(scope, value)?;
        if new_key != original_key && self.scope_state(scope).draft.contains_key(new_key) {
            return Err(CoreError::Validation(format!(
                "{new_key} is already defined in {scope}. Choose another name."
            )));
        }
        let state = self.scope_state_mut(scope);
        if new_key != original_key {
            state.draft.remove(original_key);
        }
        state.draft.set(new_key, value)?;
        Ok(())
    }

    /// Removes a variable from a scope's draft. Returns true if it existed.
    pub fn remove_variable(&mut self, scope: Scope, key: &str) -> bool {
        self.scope_state_mut(scope).draft.remove(key)
    }

    /// Discards pending changes in a scope by restoring its baseline.
    pub fn revert_scope(&mut self, scope: Scope) {
        let state = self.scope_state_mut(scope);
        state.draft = state.baseline.clone();
    }

    /// Discards pending changes in both scopes.
    pub fn revert_all(&mut self) {
        self.revert_scope(Scope::System);
        self.revert_scope(Scope::User);
    }
}

fn change_kind(baseline: Option<&str>, draft: &str) -> Option<ChangeKind> {
    match baseline {
        None => Some(ChangeKind::Added),
        Some(old) if old != draft => Some(ChangeKind::Modified),
        Some(_) => None,
    }
}

/// Filters rows by key or value, case-insensitively.
#[must_use]
pub fn filter_rows(rows: Vec<VariableRow>, query: &str) -> Vec<VariableRow> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return rows;
    }
    rows.into_iter()
        .filter(|row| {
            row.key.to_lowercase().contains(&needle) || row.value.to_lowercase().contains(&needle)
        })
        .collect()
}

/// Helper for UI code that needs a scope's display order index.
#[must_use]
pub const fn scope_index_for(scope: Scope) -> usize {
    scope_index(scope)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn loaded(scope: Scope, text: &str) -> LoadedScope {
        LoadedScope {
            document: EnvDocument::parse(scope, text),
            sha256: sysenv_core::sha256_hex(text.as_bytes()),
        }
    }

    fn state(system: &str, user: &str, runtime: &[(&str, &str)]) -> AppState {
        let runtime = runtime
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        AppState::new(
            loaded(Scope::System, system),
            loaded(Scope::User, user),
            runtime,
        )
    }

    #[test]
    fn overview_merges_scopes_with_user_precedence_and_context() {
        let state = state(
            "SYS_ONLY=system\nSHARED=same\nOVERRIDE=old\n",
            "USER_ONLY=user\nSHARED=same\nOVERRIDE=new\n",
            &[("RUNTIME", "value")],
        );
        let rows = state.rows_for(Page::Overview);
        let by_key: BTreeMap<&str, &VariableRow> =
            rows.iter().map(|row| (row.key.as_str(), row)).collect();
        assert_eq!(rows.len(), 4);
        assert_eq!(by_key["SYS_ONLY"].origin, RowOrigin::System);
        assert_eq!(by_key["USER_ONLY"].origin, RowOrigin::User);
        assert_eq!(by_key["OVERRIDE"].value, "new");
        assert_eq!(
            by_key["OVERRIDE"].detail.as_deref(),
            Some("Overrides System value: old")
        );
        assert_eq!(
            by_key["SHARED"].detail.as_deref(),
            Some("Also defined in System: same")
        );
        assert!(rows.iter().all(|row| !row.editable));
        assert!(!by_key.contains_key("RUNTIME"));
    }

    #[test]
    fn overview_reflects_pending_edits_and_change_kinds() {
        let mut state = state("A=1\nB=2\n", "C=3\n", &[]);
        state.add_variable(Scope::User, "NEW", "x").unwrap();
        state
            .update_variable(Scope::User, "C", "C", "changed")
            .unwrap();
        state.remove_variable(Scope::System, "B");

        let rows = state.rows_for(Page::Overview);
        let by_key: BTreeMap<&str, &VariableRow> =
            rows.iter().map(|row| (row.key.as_str(), row)).collect();
        assert_eq!(by_key["NEW"].change, Some(ChangeKind::Added));
        assert_eq!(by_key["C"].change, Some(ChangeKind::Modified));
        assert_eq!(by_key["C"].value, "changed");
        assert!(!by_key.contains_key("B"));
        assert_eq!(state.change_count(Scope::System), 1);
        assert_eq!(state.change_count(Scope::User), 2);
    }

    #[test]
    fn scoped_pages_mark_new_and_modified_rows_without_cross_scope_leakage() {
        let mut state = state("A=1\nB=2\n", "A=user-a\nC=3\n", &[]);
        state.page = Page::System;
        state
            .update_variable(Scope::System, "A", "A", "1b")
            .unwrap();
        state.add_variable(Scope::System, "D", "4").unwrap();
        let rows = state.filtered_rows();
        let by_key: BTreeMap<&str, &VariableRow> =
            rows.iter().map(|row| (row.key.as_str(), row)).collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(by_key["A"].change, Some(ChangeKind::Modified));
        assert_eq!(by_key["B"].change, None);
        assert_eq!(by_key["D"].change, Some(ChangeKind::Added));
        assert!(!by_key.contains_key("C"));
        assert!(rows
            .iter()
            .all(|row| row.editable && row.origin == RowOrigin::System));

        state.page = Page::User;
        let user_rows = state.filtered_rows();
        assert_eq!(user_rows.len(), 2);
        assert!(user_rows.iter().all(|row| row.origin == RowOrigin::User));
        assert_eq!(
            user_rows.iter().find(|row| row.key == "A").unwrap().value,
            "user-a"
        );
    }

    #[test]
    fn session_page_is_read_only_and_sorted() {
        let mut state = state("", "", &[("ZED", "1"), ("ALPHA", "a b")]);
        state.page = Page::Session;
        let rows = state.filtered_rows();
        let keys: Vec<&str> = rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(keys, ["ALPHA", "ZED"]);
        assert!(rows
            .iter()
            .all(|row| !row.editable && row.origin == RowOrigin::Session && row.change.is_none()));
        assert_eq!(state.session_count(), 2);
        assert_eq!(state.page_count(Page::Session), 2);
    }

    #[test]
    fn search_matches_key_or_value_case_insensitively_across_pages() {
        let mut state = state("JAVA_HOME=/opt/java\nPATH=/usr/bin\n", "editor=nvim\n", &[]);
        state.query = "JAVA".into();
        let rows = state.filtered_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, "JAVA_HOME");

        state.query = "NEOVIM".into();
        assert!(state.filtered_rows().is_empty());
        state.query = "  nvim ".into();
        state.page = Page::User;
        assert_eq!(state.filtered_rows().len(), 1);
        state.page = Page::Overview;
        assert_eq!(state.filtered_rows().len(), 1);

        state.query.clear();
        state.page = Page::Overview;
        assert_eq!(state.filtered_rows().len(), 3);
    }

    #[test]
    fn add_update_rename_remove_and_revert_update_dirty_state() {
        let mut state = state("A=1\n", "", &[]);
        assert!(!state.is_dirty(Scope::User));

        state.add_variable(Scope::User, " EDITOR ", "nvim").unwrap();
        assert_eq!(state.draft(Scope::User).get("EDITOR"), Some("nvim"));
        assert!(state.is_dirty(Scope::User));
        assert_eq!(state.dirty_scopes(), vec![Scope::User]);

        state
            .update_variable(Scope::User, "EDITOR", "VISUAL", "hx")
            .unwrap();
        assert_eq!(state.draft(Scope::User).get("EDITOR"), None);
        assert_eq!(state.draft(Scope::User).get("VISUAL"), Some("hx"));
        assert_eq!(state.change_count(Scope::User), 1);

        // Editing a value back to its baseline value clears the pending change.
        state.update_variable(Scope::System, "A", "A", "1").unwrap();
        assert!(!state.is_dirty(Scope::System));

        state.revert_scope(Scope::User);
        assert!(!state.is_dirty(Scope::User));
        assert_eq!(state.draft(Scope::User).len(), 0);

        state.remove_variable(Scope::System, "A");
        assert!(state.is_dirty(Scope::System));
        state.revert_all();
        assert_eq!(state.total_changes(), 0);
    }

    #[test]
    fn invalid_and_colliding_edits_do_not_mutate_the_draft() {
        let mut state = state("A=1\n", "B=2\n", &[]);
        let before = state.draft(Scope::System).clone();

        assert!(state.add_variable(Scope::System, "A", "x").is_err());
        assert!(state.add_variable(Scope::System, "1BAD", "x").is_err());
        assert!(state.add_variable(Scope::User, "HASH", "bad#value").is_ok());
        assert!(state
            .add_variable(Scope::System, "HASH", "bad#value")
            .is_err());
        assert!(state
            .update_variable(Scope::System, "A", "1BAD", "x")
            .is_err());
        assert!(state
            .update_variable(Scope::System, "MISSING", "X", "x")
            .is_err());

        state.add_variable(Scope::System, "C", "3").unwrap();
        let after_add = state.draft(Scope::System).clone();
        assert!(state
            .update_variable(Scope::System, "A", "C", "collision")
            .is_err());
        assert_eq!(state.draft(Scope::System), &after_add);

        state.revert_scope(Scope::System);
        assert_eq!(state.draft(Scope::System), &before);
        assert!(!state.remove_variable(Scope::System, "MISSING"));
    }

    #[test]
    fn reverting_only_system_keeps_user_changes() {
        let mut state = state("A=1\n", "", &[]);
        state.update_variable(Scope::System, "A", "A", "2").unwrap();
        state.add_variable(Scope::User, "U", "1").unwrap();
        state.revert_scope(Scope::System);
        assert!(!state.is_dirty(Scope::System));
        assert!(state.is_dirty(Scope::User));
        assert_eq!(state.dirty_scopes(), vec![Scope::User]);
    }

    #[test]
    fn mark_applied_moves_baseline_and_updates_digest() {
        let mut state = state("A=1\n", "", &[]);
        state.add_variable(Scope::System, "B", "2").unwrap();
        let text = state.draft_text(Scope::System).unwrap();
        assert_eq!(text, "A=1\nB=2\n");
        let digest = sysenv_core::sha256_hex(text.as_bytes());
        state.mark_applied(Scope::System, digest.clone());
        assert!(!state.is_dirty(Scope::System));
        assert_eq!(state.baseline_sha256(Scope::System), digest);
        assert_eq!(state.baseline(Scope::System), state.draft(Scope::System));
        assert_eq!(state.total_changes(), 0);
    }

    #[test]
    fn conflict_refresh_keeps_draft_and_updates_baseline() {
        let mut state = state("A=1\n", "", &[]);
        state.update_variable(Scope::System, "A", "A", "2").unwrap();
        let disk = loaded(Scope::System, "A=9\nOTHER=on-disk\n");
        state.refresh_baseline(Scope::System, disk);
        assert!(state.is_dirty(Scope::System));
        assert_eq!(state.draft(Scope::System).get("A"), Some("2"));
        assert_eq!(state.baseline(Scope::System).get("OTHER"), Some("on-disk"));
        // The draft still has the old baseline shape: A is modified and OTHER is
        // absent, which is shown as a removal so the user can review or revert it.
        assert_eq!(state.change_count(Scope::System), 2);
        assert_eq!(
            state.baseline_sha256(Scope::System),
            sysenv_core::sha256_hex(b"A=9\nOTHER=on-disk\n")
        );
    }

    #[test]
    fn load_scope_discards_draft_and_replaces_digest() {
        let mut state = state("A=1\n", "", &[]);
        state.update_variable(Scope::System, "A", "A", "2").unwrap();
        let loaded = loaded(Scope::System, "# fresh\nA=3\n");
        state.load_scope(Scope::System, loaded);
        assert!(!state.is_dirty(Scope::System));
        assert_eq!(state.draft(Scope::System).get("A"), Some("3"));
        assert_eq!(state.page_count(Page::System), 1);
    }

    #[test]
    fn change_set_and_counts_cover_both_scopes() {
        let mut state = state("A=1\n", "B=2\n", &[("X", "y")]);
        state.add_variable(Scope::System, "S", "1").unwrap();
        state.update_variable(Scope::User, "B", "B", "3").unwrap();
        state.add_variable(Scope::User, "U", "2").unwrap();

        let changes = state.change_set();
        assert_eq!(changes.scopes.len(), 2);
        assert_eq!(changes.total_changes(), 3);
        assert_eq!(state.total_changes(), 3);
        assert_eq!(state.dirty_scopes(), vec![Scope::System, Scope::User]);
        assert_eq!(state.page_count(Page::Overview), 4);
        assert_eq!(state.page_count(Page::System), 2);
        assert_eq!(state.page_count(Page::User), 2);
        assert_eq!(state.scope_count(Scope::System), 2);
        assert_eq!(state.scope_count(Scope::User), 2);
    }

    #[test]
    fn pending_changes_that_cancel_out_are_not_dirty() {
        let mut state = state("", "", &[]);
        state.add_variable(Scope::User, "TEMP", "x").unwrap();
        assert!(state.is_dirty(Scope::User));
        state.remove_variable(Scope::User, "TEMP");
        assert!(!state.is_dirty(Scope::User));
        assert!(state.change_set().is_empty());
        assert_eq!(state.total_changes(), 0);
    }

    #[test]
    fn draft_text_encoding_is_scope_specific() {
        let mut state = state("", "", &[]);
        state
            .add_variable(Scope::System, "A", "hello world")
            .unwrap();
        state.add_variable(Scope::User, "A", "hello world").unwrap();
        assert_eq!(state.draft_text(Scope::System).unwrap(), "A=hello world\n");
        assert_eq!(
            state.draft_text(Scope::User).unwrap(),
            "A=\"hello world\"\n"
        );
    }

    #[test]
    fn page_titles_and_editable_scopes_are_stable() {
        assert_eq!(Page::Overview.editable_scope(), None);
        assert_eq!(Page::System.editable_scope(), Some(Scope::System));
        assert_eq!(Page::User.editable_scope(), Some(Scope::User));
        assert_eq!(Page::Session.editable_scope(), None);
        assert_eq!(scope_index_for(Scope::User), 1);
        assert!(Page::System.title().contains("System"));
        assert_eq!(RowOrigin::User.label(), "User");
    }
}
