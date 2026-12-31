//! Modal dialogs and message windows.

use std::cell::RefCell;

use adw::prelude::*;
use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use sysenv_core::{validate_name, validate_value, ChangeKind, CoreError, Scope, ValueChange};

use crate::backend::EnvironmentBackend;
use crate::state::AppState;

use super::scope_path_label;

fn weak<T: glib::object::ObjectType>(object: &T) -> glib::WeakRef<T> {
    let weak = glib::WeakRef::new();
    weak.set(Some(object));
    weak
}

/// Makes Escape close a custom `adw::Window` dialog. AdwWindow does not install
/// a default close-on-Escape binding, so the controller runs in the capture
/// phase and stops the key from reaching the focused entry first.
fn close_on_escape(dialog: &adw::Window) {
    let controller = gtk::EventControllerKey::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let dialog_weak = weak(dialog);
    controller.connect_key_pressed(move |_, keyval, _keycode, _state| {
        if keyval == gtk::gdk::Key::Escape {
            if let Some(dialog) = dialog_weak.upgrade() {
                dialog.close();
            }
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    dialog.add_controller(controller);
}

fn value_label(value: Option<&str>) -> String {
    match value {
        Some("") => "(empty value)".to_owned(),
        Some(text) => text.to_owned(),
        None => "(not set)".to_owned(),
    }
}

/// Small informational message dialog.
pub fn show_info(parent: &impl IsA<gtk::Window>, heading: &str, body: &str) {
    let dialog = adw::MessageDialog::new(Some(parent), Some(heading), Some(body));
    dialog.add_response("close", "Close");
    dialog.set_default_response(Some("close"));
    dialog.set_close_response("close");
    dialog.present();
}

/// Error message dialog with a single Close button.
pub fn show_error(parent: &impl IsA<gtk::Window>, heading: &str, body: &str) {
    show_info(parent, heading, body);
}

/// Confirmation dialog. `on_confirm` runs only when the user picks the
/// confirm button.
pub fn confirm(
    parent: &impl IsA<gtk::Window>,
    heading: &str,
    body: &str,
    confirm_label: &str,
    destructive: bool,
    on_confirm: impl FnOnce() + 'static,
) {
    let dialog = adw::MessageDialog::new(Some(parent), Some(heading), Some(body));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("confirm", confirm_label);
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some(if destructive { "cancel" } else { "confirm" }));
    dialog.set_response_appearance(
        "confirm",
        if destructive {
            adw::ResponseAppearance::Destructive
        } else {
            adw::ResponseAppearance::Suggested
        },
    );
    let callback = RefCell::new(Some(on_confirm));
    dialog.connect_response(None, move |dialog: &adw::MessageDialog, response| {
        if response == "confirm" {
            if let Some(callback) = callback.borrow_mut().take() {
                callback();
            }
        }
        dialog.close();
    });
    dialog.present();
}

/// Shows the libadwaita about window.
pub fn show_about(parent: &impl IsA<gtk::Window>) {
    let about = adw::AboutWindow::new();
    about.set_transient_for(Some(parent));
    about.set_modal(true);
    about.set_application_name("SysEnv Editor");
    about.set_application_icon(crate::APP_ID);
    about.set_developer_name("Cody Edwin");
    about.set_version(env!("CARGO_PKG_VERSION"));
    about.set_website(crate::REPOSITORY_URL);
    about.set_issue_url("https://github.com/CodyEdwin/sys-env-editor/issues");
    about.set_license_type(gtk::License::MitX11);
    about.set_copyright("© 2026 Cody Edwin");
    about.set_comments("Manage Linux environment variables with confidence.");
    about.set_developers(&["Cody Edwin (https://github.com/CodyEdwin)"]);
    about.set_release_notes_version(env!("CARGO_PKG_VERSION"));
    about.set_release_notes(
        "• Manage System (/etc/environment) and User (environment.d) variables\n\
         • Reviewable change summary with before/after preview\n\
         • Literal value encoding and comment-preserving edits\n\
         • Privileged helper with conflict detection, backups and atomic writes\n\
         • Debian package and release bundle",
    );
    about.present();
}

/// Opens the add/edit variable dialog.
///
/// Name and scope-specific value validation happen here. Collision checks and
/// draft mutation happen in `on_save`, which may return an error to display
/// inline without closing the dialog. `on_saved` is called once after success.
pub fn show_variable_dialog<F, G>(
    parent: &impl IsA<gtk::Window>,
    scope: Scope,
    editing: Option<(&str, &str)>,
    path_display: &str,
    on_save: F,
    on_saved: G,
) where
    F: Fn(String, String) -> Result<(), CoreError> + 'static,
    G: FnOnce(&str, &str) + 'static,
{
    let is_edit = editing.is_some();
    let title = if is_edit {
        "Edit variable"
    } else {
        "Add variable"
    };
    let save_label = if is_edit {
        "Save changes"
    } else {
        "Add variable"
    };

    let dialog = adw::Window::new();
    dialog.set_transient_for(Some(parent));
    dialog.set_modal(true);
    dialog.set_title(Some(title));
    dialog.set_default_size(560, -1);
    dialog.set_icon_name(Some(crate::APP_ID));
    close_on_escape(&dialog);

    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&adw::WindowTitle::new(title, scope.display_name())));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    content.add_css_class("dialog-form");

    let scope_summary = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    scope_summary.add_css_class("scope-summary");
    let scope_icon = gtk::Image::from_icon_name(match scope {
        Scope::System => "preferences-system-symbolic",
        Scope::User => "avatar-default-symbolic",
    });
    scope_icon.set_pixel_size(18);
    scope_icon.set_valign(gtk::Align::Center);
    let scope_text = gtk::Label::new(Some(&format!(
        "{} scope  ·  {path_display}",
        scope.display_name()
    )));
    scope_text.add_css_class("scope-summary-text");
    scope_text.set_xalign(0.0);
    scope_text.set_hexpand(true);
    scope_text.set_wrap(true);
    scope_text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    scope_summary.append(&scope_icon);
    scope_summary.append(&scope_text);
    content.append(&scope_summary);

    let name_label = gtk::Label::new(Some("Name"));
    name_label.add_css_class("field-label");
    name_label.set_xalign(0.0);
    name_label.set_margin_top(6);
    let name_entry = gtk::Entry::new();
    name_entry.set_placeholder_text(Some("e.g. JAVA_HOME"));
    name_entry.set_max_length(sysenv_core::MAX_NAME_BYTES as i32);
    name_entry.set_activates_default(true);
    name_entry.set_hexpand(true);
    let name_hint = gtk::Label::new(Some(
        "Letters, digits and underscores; cannot start with a digit.",
    ));
    name_hint.add_css_class("hint-label");
    name_hint.set_xalign(0.0);
    name_hint.set_wrap(true);
    name_hint.set_wrap_mode(gtk::pango::WrapMode::WordChar);

    let value_label = gtk::Label::new(Some("Value"));
    value_label.add_css_class("field-label");
    value_label.set_xalign(0.0);
    value_label.set_margin_top(8);
    let value_entry = gtk::Entry::new();
    value_entry.set_placeholder_text(Some("Value (leave empty for an empty value)"));
    value_entry.set_activates_default(true);
    value_entry.set_hexpand(true);
    let (value_hint_text, scope_note) = match scope {
        Scope::System => (
            "Stored literally in /etc/environment. pam_env treats '#' as a comment and strips wrapping quotes, so those values are rejected here.",
            "Applying System changes opens an administrator authentication prompt.",
        ),
        Scope::User => (
            "Stored literally in environment.d. Quotes, backslashes and '$' are escaped automatically so the value is not expanded.",
            "User variables are read by systemd user services. Log in again for them to take effect.",
        ),
    };
    let value_hint = gtk::Label::new(Some(value_hint_text));
    value_hint.add_css_class("hint-label");
    value_hint.set_xalign(0.0);
    value_hint.set_wrap(true);
    value_hint.set_wrap_mode(gtk::pango::WrapMode::WordChar);

    let error_label = gtk::Label::new(None);
    error_label.add_css_class("error-label");
    error_label.add_css_class("error");
    error_label.set_xalign(0.0);
    error_label.set_wrap(true);
    error_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    error_label.set_visible(false);

    let note_label = gtk::Label::new(Some(scope_note));
    note_label.add_css_class("hint-label");
    note_label.set_xalign(0.0);
    note_label.set_wrap(true);
    note_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    note_label.set_margin_top(6);

    content.append(&name_label);
    content.append(&name_entry);
    content.append(&name_hint);
    content.append(&value_label);
    content.append(&value_entry);
    content.append(&value_hint);
    content.append(&error_label);
    content.append(&note_label);

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    footer.add_css_class("dialog-footer");
    footer.set_halign(gtk::Align::End);
    footer.set_hexpand(true);
    let cancel_button = gtk::Button::with_label("Cancel");
    let save_button = gtk::Button::with_label(save_label);
    save_button.add_css_class("suggested-action");
    footer.append(&cancel_button);
    footer.append(&save_button);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));
    toolbar.add_bottom_bar(&footer);
    dialog.set_content(Some(&toolbar));

    let dialog_weak = weak(&dialog);
    let dialog_weak_cancel = dialog_weak.clone();
    cancel_button.connect_clicked(move |_| {
        if let Some(dialog) = dialog_weak_cancel.upgrade() {
            dialog.close();
        }
    });

    let name_weak = weak(&name_entry);
    let value_weak = weak(&value_entry);
    let error_weak = weak(&error_label);
    let clear_name_error = {
        let error_weak = error_weak.clone();
        move |_: &gtk::Entry| {
            if let Some(label) = error_weak.upgrade() {
                label.set_visible(false);
            }
        }
    };
    let error_weak_value = error_weak.clone();
    let clear_value_error = move |_: &gtk::Entry| {
        if let Some(label) = error_weak_value.upgrade() {
            label.set_visible(false);
        }
    };
    name_entry.connect_changed(clear_name_error);
    value_entry.connect_changed(clear_value_error);

    let saved_callback = RefCell::new(Some(on_saved));
    save_button.connect_clicked(move |_| {
        let (Some(dialog), Some(name_entry), Some(value_entry), Some(error_label)) = (
            dialog_weak.upgrade(),
            name_weak.upgrade(),
            value_weak.upgrade(),
            error_weak.upgrade(),
        ) else {
            return;
        };
        let name = name_entry.text().trim().to_owned();
        let value = value_entry.text().to_string();
        let result = validate_name(&name)
            .and_then(|()| validate_value(scope, &value))
            .and_then(|()| on_save(name.clone(), value.clone()));
        match result {
            Ok(()) => {
                dialog.close();
                if let Some(callback) = saved_callback.borrow_mut().take() {
                    callback(&name, &value);
                }
            }
            Err(error) => {
                error_label.set_label(&error.to_string());
                error_label.set_visible(true);
                if name.is_empty() {
                    name_entry.grab_focus();
                } else {
                    value_entry.grab_focus();
                }
            }
        }
    });

    if let Some((key, value)) = editing {
        name_entry.set_text(key);
        value_entry.set_text(value);
    }
    dialog.set_default_widget(Some(&save_button));
    dialog.present();
    if is_edit {
        value_entry.select_region(0, -1);
        value_entry.grab_focus();
    } else {
        name_entry.grab_focus();
    }
}

fn change_badge(kind: ChangeKind) -> gtk::Label {
    let label = gtk::Label::new(Some(kind.label()));
    label.add_css_class("badge");
    match kind {
        ChangeKind::Added | ChangeKind::Modified => label.add_css_class("badge-accent"),
        ChangeKind::Removed => label.add_css_class("badge-error"),
    }
    label.set_valign(gtk::Align::Center);
    label
}

fn diff_line(text: String, after: bool) -> gtk::Widget {
    let label = gtk::Label::new(Some(&text));
    label.add_css_class("monospace");
    label.add_css_class("diff-line");
    if after {
        label.add_css_class("diff-after");
        label.add_css_class("success");
    } else {
        label.add_css_class("diff-before");
        label.add_css_class("error");
    }
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_selectable(true);
    label.upcast()
}

fn build_diff_card(change: &ValueChange) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
    card.add_css_class("diff-card");

    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let key_label = gtk::Label::new(Some(&change.key));
    key_label.add_css_class("monospace");
    key_label.add_css_class("diff-key");
    key_label.set_xalign(0.0);
    key_label.set_hexpand(true);
    key_label.set_selectable(true);
    header.append(&key_label);
    header.append(&change_badge(change.kind()));
    card.append(&header);

    if let Some(before) = &change.before {
        card.append(&diff_line(
            format!("−  {}", value_label(Some(before))),
            false,
        ));
    }
    if let Some(after) = &change.after {
        card.append(&diff_line(format!("+  {}", value_label(Some(after))), true));
    }
    card
}

/// Opens the review-and-apply dialog. `on_apply` runs after the dialog closes
/// when the user confirms.
pub fn show_diff_dialog(
    parent: &impl IsA<gtk::Window>,
    state: &AppState,
    backend: &dyn EnvironmentBackend,
    on_apply: impl FnOnce() + 'static,
) {
    let changes = state.change_set();
    let summary = changes.summary();
    let dialog = adw::Window::new();
    dialog.set_transient_for(Some(parent));
    dialog.set_modal(true);
    dialog.set_title(Some("Review changes"));
    dialog.set_default_size(680, 640);
    dialog.set_icon_name(Some(crate::APP_ID));
    close_on_escape(&dialog);

    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&adw::WindowTitle::new("Review changes", &summary)));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 16);
    content.add_css_class("diff-content");

    let intro = gtk::Label::new(Some("Review before applying"));
    intro.add_css_class("diff-intro");
    intro.set_xalign(0.0);
    content.append(&intro);

    let intro_note = gtk::Label::new(Some(&format!(
        "{} {} ready to be written. Nothing is saved until you choose Apply changes.",
        changes.total_changes(),
        if changes.total_changes() == 1 {
            "change is"
        } else {
            "changes are"
        }
    )));
    intro_note.add_css_class("diff-note");
    intro_note.set_xalign(0.0);
    intro_note.set_wrap(true);
    intro_note.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    content.append(&intro_note);

    for scope_diff in &changes.scopes {
        let section = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let title_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let icon = gtk::Image::from_icon_name(match scope_diff.scope {
            Scope::System => "preferences-system-symbolic",
            Scope::User => "avatar-default-symbolic",
        });
        icon.set_pixel_size(18);
        let title = gtk::Label::new(Some(&format!(
            "{} variables",
            scope_diff.scope.display_name()
        )));
        title.add_css_class("diff-scope-title");
        title.set_xalign(0.0);
        title.set_hexpand(true);
        let count = gtk::Label::new(Some(&format!(
            "{} {}",
            scope_diff.changes.len(),
            if scope_diff.changes.len() == 1 {
                "change"
            } else {
                "changes"
            }
        )));
        count.add_css_class("badge");
        count.add_css_class("badge-origin");
        title_row.append(&icon);
        title_row.append(&title);
        title_row.append(&count);
        section.append(&title_row);

        let (path, note) = match scope_diff.scope {
            Scope::System => (
                scope_path_label(Scope::System, backend),
                "Requires administrator authentication when applied.",
            ),
            Scope::User => (
                scope_path_label(Scope::User, backend),
                "Written directly for your account.",
            ),
        };
        let path_label = gtk::Label::new(Some(&format!("{path}  ·  {note}")));
        path_label.add_css_class("diff-scope-path");
        path_label.set_xalign(0.0);
        path_label.set_wrap(true);
        path_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        section.append(&path_label);

        for change in &scope_diff.changes {
            section.append(&build_diff_card(change));
        }
        content.append(&section);
    }

    let safety_note = gtk::Label::new(Some(
        "System changes are written atomically by a privileged helper after checking that /etc/environment has not changed on disk. A private backup of the previous file is kept automatically. New values take effect after you log out and back in.",
    ));
    safety_note.add_css_class("diff-note");
    safety_note.set_xalign(0.0);
    safety_note.set_wrap(true);
    safety_note.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    content.append(&safety_note);

    let scrolled = gtk::ScrolledWindow::new();
    scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scrolled.set_hexpand(true);
    scrolled.set_vexpand(true);
    scrolled.set_child(Some(&content));

    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    footer.add_css_class("dialog-footer");
    footer.set_halign(gtk::Align::End);
    footer.set_hexpand(true);
    let cancel_button = gtk::Button::with_label("Cancel");
    let apply_button = gtk::Button::with_label("Apply changes");
    apply_button.add_css_class("suggested-action");
    footer.append(&cancel_button);
    footer.append(&apply_button);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&scrolled));
    toolbar.add_bottom_bar(&footer);
    dialog.set_content(Some(&toolbar));

    let dialog_weak = weak(&dialog);
    let dialog_weak_cancel = dialog_weak.clone();
    cancel_button.connect_clicked(move |_| {
        if let Some(dialog) = dialog_weak_cancel.upgrade() {
            dialog.close();
        }
    });
    let callback = RefCell::new(Some(on_apply));
    apply_button.connect_clicked(move |_| {
        if let Some(dialog) = dialog_weak.upgrade() {
            dialog.close();
        }
        if let Some(callback) = callback.borrow_mut().take() {
            callback();
        }
    });
    dialog.set_default_widget(Some(&apply_button));
    dialog.present();
}
