//! Main application window: layout, state rendering and event wiring.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::gio;
use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use sysenv_core::{ApplyOutcome, ChangeKind, CoreError, Scope};

use crate::apply::{plan_jobs, run_jobs};
use crate::backend::EnvironmentBackend;
use crate::state::{AppState, Page, RowOrigin, VariableRow};

use super::dialogs;
use super::scope_path_label;

const APPLY_POLL_INTERVAL: Duration = Duration::from_millis(40);

fn scope_icon(scope: Scope) -> &'static str {
    match scope {
        Scope::System => "preferences-system-symbolic",
        Scope::User => "avatar-default-symbolic",
    }
}

fn page_icon(page: Page) -> &'static str {
    match page {
        Page::Overview => "view-grid-symbolic",
        Page::System => "preferences-system-symbolic",
        Page::User => "avatar-default-symbolic",
        Page::Session => "utilities-terminal-symbolic",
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

fn icon_button(icon_name: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon_name);
    button.add_css_class("flat");
    button.set_tooltip_text(Some(tooltip));
    button.set_valign(gtk::Align::Center);
    button
}

fn plural(count: usize, singular: &str, plural_form: &str) -> String {
    format!(
        "{count} {}",
        if count == 1 { singular } else { plural_form }
    )
}

/// The main window controller.
///
/// Widgets are stored so refresh can update text/counts without rebuilding the
/// shell. Event closures hold only a `Weak` reference to this controller to
/// avoid reference cycles; a thread-local strong reference (set in `app.rs`)
/// keeps the controller alive while the window exists.
pub struct MainWindow {
    pub window: adw::ApplicationWindow,
    backend: Arc<dyn EnvironmentBackend>,
    state: AppState,
    self_weak: Weak<RefCell<MainWindow>>,
    applying: bool,
    applying_label: String,

    toolbar: adw::ToolbarView,
    toast_overlay: adw::ToastOverlay,
    refresh_button: gtk::Button,
    sidebar_list: gtk::ListBox,
    nav_counts: Vec<gtk::Label>,
    sidebar_status: gtk::Label,
    page_title: gtk::Label,
    page_subtitle: gtk::Label,
    meta_label: gtk::Label,
    search_entry: gtk::SearchEntry,
    add_button: gtk::Button,
    list_area: gtk::Box,

    pending_bar: gtk::Box,
    pending_spinner: gtk::Spinner,
    pending_label: gtk::Label,
    revert_button: gtk::Button,
    apply_button: gtk::Button,
}

impl MainWindow {
    /// Builds the complete window, wires events and renders initial state.
    #[must_use]
    pub fn create(
        app: &adw::Application,
        backend: Arc<dyn EnvironmentBackend>,
        state: AppState,
    ) -> Rc<RefCell<Self>> {
        let window_controller = Rc::new(RefCell::new(Self::build(app, backend, state)));
        let weak = Rc::downgrade(&window_controller);
        window_controller.borrow_mut().self_weak = weak;
        window_controller.borrow().wire_events();
        {
            let controller = window_controller.borrow();
            controller.select_page_row(controller.state.page);
            controller.refresh();
        }
        window_controller
    }

    #[allow(clippy::too_many_lines)]
    fn build(
        app: &adw::Application,
        backend: Arc<dyn EnvironmentBackend>,
        state: AppState,
    ) -> Self {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("SysEnv Editor")
            .default_width(1120)
            .default_height(740)
            .width_request(900)
            .height_request(580)
            .build();
        window.set_icon_name(Some(crate::APP_ID));

        // ---- Header bar -------------------------------------------------
        let header = adw::HeaderBar::new();
        header.set_title_widget(Some(&adw::WindowTitle::new(
            "SysEnv Editor",
            "Environment variables for Linux",
        )));
        let refresh_button = icon_button("view-refresh-symbolic", "Reload from disk (F5)");
        let menu = gio::Menu::new();
        let menu_section = gio::Menu::new();
        menu_section.append(Some("_Reload from Disk"), Some("win.refresh"));
        menu_section.append(Some("_Keyboard Shortcuts"), Some("win.shortcuts"));
        menu_section.append(Some("_About SysEnv Editor"), Some("win.about"));
        menu.append_section(None, &menu_section);
        let menu_button = gtk::MenuButton::new();
        menu_button.set_icon_name("open-menu-symbolic");
        menu_button.set_menu_model(Some(&menu));
        menu_button.set_primary(true);
        menu_button.set_tooltip_text(Some("Main menu"));
        menu_button.set_valign(gtk::Align::Center);
        header.pack_end(&menu_button);
        header.pack_end(&refresh_button);

        // ---- Sidebar ----------------------------------------------------
        let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sidebar.add_css_class("sidebar-pane");
        sidebar.set_size_request(252, -1);

        let brand = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        brand.add_css_class("sidebar-header");
        let brand_icon = gtk::Image::from_icon_name(crate::APP_ID);
        brand_icon.set_pixel_size(38);
        brand_icon.set_valign(gtk::Align::Center);
        let brand_text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        brand_text.set_valign(gtk::Align::Center);
        let brand_title = gtk::Label::new(Some("SysEnv Editor"));
        brand_title.add_css_class("sidebar-title");
        brand_title.set_xalign(0.0);
        let brand_subtitle = gtk::Label::new(Some("Environment variables"));
        brand_subtitle.add_css_class("sidebar-subtitle");
        brand_subtitle.set_xalign(0.0);
        brand_text.append(&brand_title);
        brand_text.append(&brand_subtitle);
        brand.append(&brand_icon);
        brand.append(&brand_text);
        sidebar.append(&brand);

        let section_label = gtk::Label::new(Some("LIBRARY"));
        section_label.add_css_class("sidebar-section-label");
        section_label.set_xalign(0.0);
        sidebar.append(&section_label);

        let sidebar_list = gtk::ListBox::new();
        sidebar_list.add_css_class("navigation-sidebar");
        sidebar_list.set_selection_mode(gtk::SelectionMode::Single);
        sidebar_list.set_show_separators(false);
        sidebar_list.set_activate_on_single_click(true);
        let mut nav_counts = Vec::with_capacity(Page::ALL.len());
        for page in Page::ALL {
            let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row_box.add_css_class("nav-row");
            let icon = gtk::Image::from_icon_name(page_icon(page));
            icon.set_pixel_size(16);
            icon.add_css_class("nav-row-icon");
            let label = gtk::Label::new(Some(page.title()));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            let count = gtk::Label::new(Some("0"));
            count.add_css_class("nav-count");
            count.set_valign(gtk::Align::Center);
            row_box.append(&icon);
            row_box.append(&label);
            row_box.append(&count);
            nav_counts.push(count);
            let row = gtk::ListBoxRow::new();
            row.set_child(Some(&row_box));
            sidebar_list.append(&row);
        }
        sidebar.append(&sidebar_list);

        let nav_hint = gtk::Label::new(Some(
            "Overview shows the effective values. Edit variables on the System or User page.",
        ));
        nav_hint.add_css_class("nav-hint");
        nav_hint.set_xalign(0.0);
        nav_hint.set_wrap(true);
        nav_hint.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        nav_hint.set_max_width_chars(30);
        sidebar.append(&nav_hint);

        let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        spacer.set_vexpand(true);
        sidebar.append(&spacer);

        let sidebar_footer = gtk::Box::new(gtk::Orientation::Vertical, 4);
        sidebar_footer.add_css_class("sidebar-footer");
        let sidebar_status = gtk::Label::new(Some("All changes saved"));
        sidebar_status.add_css_class("sidebar-status");
        sidebar_status.set_xalign(0.0);
        sidebar_status.set_hexpand(true);
        sidebar_status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let footer_note = gtk::Label::new(Some("System edits use polkit authentication."));
        footer_note.add_css_class("sidebar-footer-note");
        footer_note.set_xalign(0.0);
        footer_note.set_wrap(true);
        footer_note.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        sidebar_footer.append(&sidebar_status);
        sidebar_footer.append(&footer_note);
        sidebar.append(&sidebar_footer);

        // ---- Content ----------------------------------------------------
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.set_hexpand(true);
        content.set_vexpand(true);

        let page_header = gtk::Box::new(gtk::Orientation::Vertical, 10);
        page_header.add_css_class("page-header");
        let header_row = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 4);
        titles.set_hexpand(true);
        let page_title = gtk::Label::new(Some("All variables"));
        page_title.add_css_class("page-title");
        page_title.set_xalign(0.0);
        page_title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let page_subtitle = gtk::Label::new(None);
        page_subtitle.add_css_class("page-subtitle");
        page_subtitle.set_xalign(0.0);
        page_subtitle.set_wrap(true);
        page_subtitle.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        page_subtitle.set_max_width_chars(78);
        titles.append(&page_title);
        titles.append(&page_subtitle);

        let search_entry = gtk::SearchEntry::new();
        search_entry.set_placeholder_text(Some("Search variables"));
        search_entry.set_width_request(230);
        search_entry.set_valign(gtk::Align::Center);
        search_entry.set_tooltip_text(Some("Search by variable name or value (Ctrl+F)"));

        let add_button = gtk::Button::new();
        add_button.add_css_class("suggested-action");
        add_button.set_valign(gtk::Align::Center);
        add_button.set_tooltip_text(Some("Add a new variable (Ctrl+N)"));
        let add_content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let add_icon = gtk::Image::from_icon_name("list-add-symbolic");
        add_icon.set_pixel_size(16);
        let add_label = gtk::Label::new(Some("Add variable"));
        add_content.append(&add_icon);
        add_content.append(&add_label);
        add_button.set_child(Some(&add_content));

        header_row.append(&titles);
        header_row.append(&search_entry);
        header_row.append(&add_button);

        let meta_label = gtk::Label::new(None);
        meta_label.add_css_class("meta-label");
        meta_label.set_xalign(0.0);
        page_header.append(&header_row);
        page_header.append(&meta_label);
        content.append(&page_header);
        content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        let scrolled = gtk::ScrolledWindow::new();
        scrolled.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scrolled.set_hexpand(true);
        scrolled.set_vexpand(true);
        let list_area = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list_area.add_css_class("list-area");
        list_area.set_hexpand(true);
        list_area.set_vexpand(true);
        scrolled.set_child(Some(&list_area));
        content.append(&scrolled);

        let main_area = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        main_area.set_hexpand(true);
        main_area.set_vexpand(true);
        main_area.append(&sidebar);
        main_area.append(&content);

        // ---- Pending-change bottom bar ---------------------------------
        let pending_bar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        pending_bar.add_css_class("pending-bar");
        pending_bar.set_hexpand(true);
        let pending_spinner = gtk::Spinner::new();
        pending_spinner.set_visible(false);
        pending_spinner.set_valign(gtk::Align::Center);
        let pending_label = gtk::Label::new(None);
        pending_label.add_css_class("pending-label");
        pending_label.set_xalign(0.0);
        pending_label.set_hexpand(true);
        pending_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let revert_button = gtk::Button::with_label("Revert");
        revert_button.set_valign(gtk::Align::Center);
        revert_button.set_tooltip_text(Some("Discard all pending changes (draft only)"));
        let apply_button = gtk::Button::with_label("Review & Apply…");
        apply_button.add_css_class("suggested-action");
        apply_button.set_valign(gtk::Align::Center);
        apply_button.set_tooltip_text(Some("Review and apply pending changes (Ctrl+Enter)"));
        pending_bar.append(&pending_spinner);
        pending_bar.append(&pending_label);
        pending_bar.append(&revert_button);
        pending_bar.append(&apply_button);

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&main_area));
        toolbar.add_bottom_bar(&pending_bar);

        let toast_overlay = adw::ToastOverlay::new();
        toast_overlay.set_child(Some(&toolbar));
        window.set_content(Some(&toast_overlay));

        Self {
            window,
            backend,
            state,
            self_weak: Weak::new(),
            applying: false,
            applying_label: String::new(),
            toolbar,
            toast_overlay,
            refresh_button,
            sidebar_list,
            nav_counts,
            sidebar_status,
            page_title,
            page_subtitle,
            meta_label,
            search_entry,
            add_button,
            list_area,
            pending_bar,
            pending_spinner,
            pending_label,
            revert_button,
            apply_button,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn wire_events(&self) {
        // Sidebar navigation.
        let weak = self.self_weak.clone();
        self.sidebar_list.connect_row_selected(move |_, row| {
            let Some(row) = row else {
                return;
            };
            let Ok(index) = usize::try_from(row.index()) else {
                return;
            };
            let Some(page) = Page::ALL.get(index).copied() else {
                return;
            };
            if let Some(this) = weak.upgrade() {
                // try_borrow avoids re-entrancy panic when go_to_page updates
                // the sidebar selection programmatically.
                if let Ok(mut controller) = this.try_borrow_mut() {
                    if controller.state.page != page && !controller.applying {
                        controller.state.page = page;
                        controller.refresh();
                    }
                }
            }
        });

        // Search.
        let weak = self.self_weak.clone();
        self.search_entry.connect_search_changed(move |entry| {
            if let Some(this) = weak.upgrade() {
                if let Ok(mut controller) = this.try_borrow_mut() {
                    let query = entry.text().to_string();
                    if controller.state.query != query {
                        controller.state.query = query;
                        controller.refresh();
                    }
                }
            }
        });

        // Header refresh and add button.
        let weak = self.self_weak.clone();
        self.refresh_button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                if let Ok(controller) = this.try_borrow() {
                    controller.request_reload();
                }
            }
        });
        let weak = self.self_weak.clone();
        self.add_button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                if let Ok(controller) = this.try_borrow() {
                    controller.open_add_dialog();
                }
            }
        });

        // Pending bar.
        let weak = self.self_weak.clone();
        self.revert_button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                if let Ok(mut controller) = this.try_borrow_mut() {
                    controller.revert_all_clicked();
                }
            }
        });
        let weak = self.self_weak.clone();
        self.apply_button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                if let Ok(controller) = this.try_borrow() {
                    controller.open_diff_dialog();
                }
            }
        });

        // Window actions (also used by menu items and accelerators).
        self.install_action("refresh", MainWindow::request_reload);
        self.install_action("add-variable", |controller| {
            if !controller.applying {
                controller.open_add_dialog();
            }
        });
        self.install_action("search", {
            let search_entry = self.search_entry.clone();
            move |_controller| {
                search_entry.grab_focus();
            }
        });
        self.install_action("apply", |controller| controller.open_diff_dialog());
        self.install_action("shortcuts", |controller| {
            dialogs::show_info(
                &controller.window,
                "Keyboard shortcuts",
                "Ctrl+N — Add variable\n\
                 Ctrl+F — Search variables\n\
                 Ctrl+R or F5 — Reload from disk\n\
                 Ctrl+Enter — Review and apply pending changes\n\
                 Ctrl+Q — Quit\n\
                 Escape — Close the active dialog",
            );
        });
        self.install_action("about", |controller| {
            dialogs::show_about(&controller.window);
        });
    }

    fn install_action<F>(&self, name: &str, handler: F)
    where
        F: Fn(&MainWindow) + 'static,
    {
        let action = gio::SimpleAction::new(name, None);
        let weak = self.self_weak.clone();
        action.connect_activate(move |_, _| {
            if let Some(this) = weak.upgrade() {
                if let Ok(controller) = this.try_borrow() {
                    handler(&controller);
                }
            }
        });
        self.window.add_action(&action);
    }

    // ---- Rendering ------------------------------------------------------

    fn subtitle_for(&self, page: Page) -> String {
        match page {
            Page::Overview => {
                "Combined view of System and User variables. User values take precedence over System values."
                    .to_owned()
            }
            Page::System => format!(
                "{}  ·  Read by pam_env at login. Applying changes requires administrator authentication.",
                scope_path_label(Scope::System, self.backend.as_ref())
            ),
            Page::User => format!(
                "{}  ·  Read by systemd user services at next login.",
                scope_path_label(Scope::User, self.backend.as_ref())
            ),
            Page::Session => {
                "Read-only snapshot of this process's environment. Log in again to load newly applied values."
                    .to_owned()
            }
        }
    }

    fn count_text(&self, visible: usize, total: usize) -> String {
        let plural_form = if total == 1 { "variable" } else { "variables" };
        let mut text = if self.state.query.trim().is_empty() || visible == total {
            format!("{total} {plural_form}")
        } else {
            format!("{visible} of {total} {plural_form}")
        };
        if let Some(scope) = self.state.page.editable_scope() {
            let pending = self.state.change_count(scope);
            if pending > 0 {
                text.push_str(&format!(
                    "  ·  {} pending",
                    plural(pending, "change", "changes")
                ));
            }
        } else if self.state.page == Page::Overview {
            let pending = self.state.total_changes();
            if pending > 0 {
                text.push_str(&format!(
                    "  ·  {} pending",
                    plural(pending, "change", "changes")
                ));
            }
        }
        text
    }

    fn refresh(&self) {
        let page = self.state.page;
        self.page_title.set_label(page.title());
        self.page_subtitle.set_label(&self.subtitle_for(page));
        self.meta_label.set_label(
            &self.count_text(page_count_visible(&self.state), self.state.page_count(page)),
        );
        self.add_button.set_visible(page.editable_scope().is_some());
        self.add_button.set_sensitive(!self.applying);
        self.search_entry.set_sensitive(!self.applying);
        self.refresh_button.set_sensitive(!self.applying);
        self.sidebar_list.set_sensitive(!self.applying);

        for (index, page) in Page::ALL.into_iter().enumerate() {
            if let Some(label) = self.nav_counts.get(index) {
                label.set_label(&self.state.page_count(page).to_string());
            }
        }

        self.refresh_pending_bar();
        self.refresh_status();
        self.rebuild_rows(self.state.filtered_rows(), page);
    }

    fn refresh_pending_bar(&self) {
        let total = self.state.total_changes();
        let visible = self.applying || total > 0;
        self.pending_bar.set_visible(visible);
        self.toolbar.set_reveal_bottom_bars(visible);

        if self.applying {
            self.pending_spinner.set_visible(true);
            self.pending_spinner.start();
            self.pending_label.set_label(&self.applying_label);
            self.revert_button.set_sensitive(false);
            self.apply_button.set_sensitive(false);
        } else if total == 0 {
            self.pending_spinner.stop();
            self.pending_spinner.set_visible(false);
            self.pending_label.set_label("");
        } else {
            self.pending_spinner.stop();
            self.pending_spinner.set_visible(false);
            let summary = self.state.change_set().summary();
            let text = if self.state.is_dirty(Scope::System) {
                format!("{summary}  ·  System changes require administrator authentication")
            } else {
                format!("{summary}  ·  Review before applying")
            };
            self.pending_label.set_tooltip_text(Some(&text));
            self.pending_label.set_label(&text);
            self.revert_button.set_sensitive(true);
            self.apply_button.set_sensitive(true);
        }
    }

    fn refresh_status(&self) {
        let total = self.state.total_changes();
        if self.applying {
            self.sidebar_status.set_label("Applying changes…");
            self.sidebar_status.remove_css_class("accent");
        } else if total > 0 {
            self.sidebar_status
                .set_label(&format!("{} pending", plural(total, "change", "changes")));
            self.sidebar_status.add_css_class("accent");
        } else {
            self.sidebar_status.set_label("All changes saved");
            self.sidebar_status.remove_css_class("accent");
        }
    }

    fn clear_list_area(&self) {
        while let Some(child) = self.list_area.first_child() {
            self.list_area.remove(&child);
        }
    }

    fn rebuild_rows(&self, rows: Vec<VariableRow>, page: Page) {
        self.clear_list_area();
        if rows.is_empty() {
            let empty = self.build_empty_state();
            self.list_area.append(&empty);
            return;
        }
        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("variable-card");
        card.set_overflow(gtk::Overflow::Hidden);
        for (index, row) in rows.iter().enumerate() {
            let widget = self.build_row(row, index > 0, page);
            card.append(&widget);
        }
        self.list_area.append(&card);
    }

    fn build_row(&self, row: &VariableRow, separated: bool, page: Page) -> gtk::Widget {
        let outer = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        outer.add_css_class("variable-row");
        if separated {
            outer.add_css_class("separated");
        }

        let text_box = gtk::Box::new(gtk::Orientation::Vertical, 3);
        text_box.set_hexpand(true);
        text_box.set_valign(gtk::Align::Center);

        let key_line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let key_label = gtk::Label::new(Some(&row.key));
        key_label.add_css_class("monospace");
        key_label.add_css_class("variable-key");
        key_label.set_xalign(0.0);
        key_label.set_hexpand(true);
        key_label.set_halign(gtk::Align::Fill);
        key_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        key_label.set_max_width_chars(1);
        key_label.set_tooltip_text(Some(&row.key));
        key_line.append(&key_label);
        if let Some(change) = row.change {
            key_line.append(&change_badge(change));
        }
        if page == Page::Overview {
            let origin = gtk::Label::new(Some(row.origin.label()));
            origin.add_css_class("badge");
            origin.add_css_class("badge-origin");
            origin.set_valign(gtk::Align::Center);
            key_line.append(&origin);
        }
        text_box.append(&key_line);

        let value_text = if row.value.is_empty() {
            "Empty value".to_owned()
        } else {
            row.value.clone()
        };
        let value_label = gtk::Label::new(Some(&value_text));
        value_label.add_css_class("variable-value");
        if row.value.is_empty() {
            value_label.add_css_class("empty-value");
        }
        value_label.set_xalign(0.0);
        value_label.set_hexpand(true);
        value_label.set_halign(gtk::Align::Fill);
        value_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        value_label.set_max_width_chars(1);
        value_label.set_tooltip_text(Some(if row.value.is_empty() {
            "Empty value"
        } else {
            &row.value
        }));
        text_box.append(&value_label);

        if let Some(detail) = &row.detail {
            let detail_label = gtk::Label::new(Some(detail));
            detail_label.add_css_class("row-detail");
            detail_label.set_xalign(0.0);
            detail_label.set_hexpand(true);
            detail_label.set_halign(gtk::Align::Fill);
            detail_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            detail_label.set_max_width_chars(1);
            detail_label.set_tooltip_text(Some(detail));
            text_box.append(&detail_label);
        }

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        actions.add_css_class("row-actions");
        actions.set_valign(gtk::Align::Center);

        if let Some(scope) = page.editable_scope() {
            let edit_button = icon_button("document-edit-symbolic", &format!("Edit {}", row.key));
            let delete_button = icon_button("user-trash-symbolic", &format!("Delete {}", row.key));
            edit_button.set_sensitive(!self.applying);
            delete_button.set_sensitive(!self.applying);

            let weak = self.self_weak.clone();
            let edit_key = row.key.clone();
            let edit_value = row.value.clone();
            edit_button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    if let Ok(controller) = this.try_borrow() {
                        controller.open_edit_dialog(scope, &edit_key, &edit_value);
                    }
                }
            });

            let weak = self.self_weak.clone();
            let delete_key = row.key.clone();
            delete_button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    if let Ok(controller) = this.try_borrow() {
                        controller.confirm_delete(scope, &delete_key);
                    }
                }
            });

            actions.append(&edit_button);
            actions.append(&delete_button);
        } else if page == Page::Session {
            let copy_button = icon_button("edit-copy-symbolic", &format!("Copy {}", row.key));
            copy_button.set_sensitive(!self.applying);
            let weak = self.self_weak.clone();
            let key = row.key.clone();
            let value = row.value.clone();
            copy_button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    if let Ok(controller) = this.try_borrow() {
                        controller.copy_value(&key, &value);
                    }
                }
            });
            actions.append(&copy_button);
        } else if page == Page::Overview {
            let target = match row.origin {
                RowOrigin::System => Page::System,
                RowOrigin::User => Page::User,
                RowOrigin::Session => Page::Session,
            };
            let jump_button = icon_button(
                "go-next-symbolic",
                &format!("Open {} variables", row.origin.label()),
            );
            jump_button.set_sensitive(!self.applying);
            let weak = self.self_weak.clone();
            jump_button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    if let Ok(mut controller) = this.try_borrow_mut() {
                        controller.go_to_page(target);
                    }
                }
            });
            actions.append(&jump_button);
        }

        outer.append(&text_box);
        if actions.first_child().is_some() {
            outer.append(&actions);
        }
        outer.upcast()
    }

    #[allow(clippy::too_many_lines)]
    fn build_empty_state(&self) -> gtk::Widget {
        let page = self.state.page;
        let query = self.state.query.trim().to_owned();

        let outer = gtk::Box::new(gtk::Orientation::Vertical, 10);
        outer.add_css_class("empty-state");
        outer.set_halign(gtk::Align::Center);
        outer.set_valign(gtk::Align::Center);
        outer.set_vexpand(true);
        outer.set_hexpand(true);

        let action_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        action_row.set_halign(gtk::Align::Center);
        action_row.set_margin_top(8);

        let (icon_name, title, body) = if !query.is_empty() {
            let clear_button = gtk::Button::with_label("Clear search");
            clear_button.add_css_class("pill");
            clear_button.set_sensitive(!self.applying);
            let weak = self.self_weak.clone();
            clear_button.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    if let Ok(mut controller) = this.try_borrow_mut() {
                        controller.clear_search();
                    }
                }
            });
            action_row.append(&clear_button);
            (
                "system-search-symbolic",
                format!("No matches for “{query}”"),
                "Try a different variable name or value, or clear the search to see everything on this page."
                    .to_owned(),
            )
        } else {
            match page {
                Page::System | Page::User => {
                    let scope = page.editable_scope().unwrap_or(Scope::User);
                    let add = gtk::Button::with_label(&format!(
                        "Add {} variable",
                        scope.display_name().to_lowercase()
                    ));
                    add.add_css_class("pill");
                    add.add_css_class("suggested-action");
                    add.set_sensitive(!self.applying);
                    let weak = self.self_weak.clone();
                    add.connect_clicked(move |_| {
                        if let Some(this) = weak.upgrade() {
                            if let Ok(controller) = this.try_borrow() {
                                controller.open_add_dialog();
                            }
                        }
                    });
                    action_row.append(&add);
                    let (title, body) = match scope {
                        Scope::System => (
                            "No system variables yet",
                            "Variables here are written to /etc/environment and read by pam_env for every user at login. Add one, review the change, then apply it with administrator authentication.",
                        ),
                        Scope::User => (
                            "No user variables yet",
                            "Variables here are written to ~/.config/environment.d and read by systemd user services for your account. They need no administrator rights.",
                        ),
                    };
                    (scope_icon(scope), title.to_owned(), body.to_owned())
                }
                Page::Overview => {
                    let add_user = gtk::Button::with_label("Add user variable");
                    add_user.add_css_class("pill");
                    add_user.add_css_class("suggested-action");
                    add_user.set_sensitive(!self.applying);
                    let weak = self.self_weak.clone();
                    add_user.connect_clicked(move |_| {
                        if let Some(this) = weak.upgrade() {
                            if let Ok(mut controller) = this.try_borrow_mut() {
                                controller.go_to_page(Page::User);
                                controller.open_add_dialog();
                            }
                        }
                    });
                    let open_system = gtk::Button::with_label("Open System variables");
                    open_system.add_css_class("pill");
                    open_system.set_sensitive(!self.applying);
                    let weak = self.self_weak.clone();
                    open_system.connect_clicked(move |_| {
                        if let Some(this) = weak.upgrade() {
                            if let Ok(mut controller) = this.try_borrow_mut() {
                                controller.go_to_page(Page::System);
                            }
                        }
                    });
                    action_row.append(&add_user);
                    action_row.append(&open_system);
                    (
                        "view-grid-symbolic",
                        "No persistent variables yet".to_owned(),
                        "Add variables in the System or User scope and they appear here as one merged view. User values take precedence over System values."
                            .to_owned(),
                    )
                }
                Page::Session => (
                    "utilities-terminal-symbolic",
                    "No environment variables found".to_owned(),
                    "The current process reported an empty environment.".to_owned(),
                ),
            }
        };

        let icon = gtk::Image::from_icon_name(icon_name);
        icon.set_pixel_size(56);
        icon.set_halign(gtk::Align::Center);
        icon.add_css_class("empty-icon");

        let title_label = gtk::Label::new(Some(&title));
        title_label.add_css_class("empty-title");
        title_label.set_halign(gtk::Align::Center);
        title_label.set_justify(gtk::Justification::Center);
        title_label.set_wrap(true);
        title_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        title_label.set_max_width_chars(48);

        let body_label = gtk::Label::new(Some(&body));
        body_label.add_css_class("empty-subtitle");
        body_label.set_halign(gtk::Align::Center);
        body_label.set_justify(gtk::Justification::Center);
        body_label.set_wrap(true);
        body_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        body_label.set_max_width_chars(56);

        outer.append(&icon);
        outer.append(&title_label);
        outer.append(&body_label);
        if action_row.first_child().is_some() {
            outer.append(&action_row);
        }
        outer.upcast()
    }

    // ---- Navigation and search -----------------------------------------

    fn select_page_row(&self, page: Page) {
        if let Some(index) = Page::ALL.iter().position(|item| *item == page) {
            let Ok(index) = i32::try_from(index) else {
                return;
            };
            if let Some(row) = self.sidebar_list.row_at_index(index) {
                // The row-selected handler sees the page already changed (or
                // skips because we hold a borrow), so this never double-refreshes.
                self.sidebar_list.select_row(Some(&row));
            }
        }
    }

    fn go_to_page(&mut self, page: Page) {
        if self.state.page == page {
            return;
        }
        self.state.page = page;
        self.select_page_row(page);
        self.refresh();
    }

    fn clear_search(&mut self) {
        self.search_entry.set_text("");
        self.state.query.clear();
        self.refresh();
    }

    fn copy_value(&self, key: &str, value: &str) {
        if let Some(display) = gtk::gdk::Display::default() {
            display.clipboard().set_text(value);
            self.show_toast(&format!("Copied {key} to the clipboard"));
        } else {
            self.show_error_dialog(
                "Clipboard unavailable",
                "No display is available to receive the clipboard contents.",
            );
        }
    }

    // ---- Editing dialogs ------------------------------------------------

    fn open_add_dialog(&self) {
        if self.applying {
            return;
        }
        let Some(scope) = self.state.page.editable_scope() else {
            return;
        };
        let path = scope_path_label(scope, self.backend.as_ref());
        let weak_save = self.self_weak.clone();
        let weak_saved = self.self_weak.clone();
        dialogs::show_variable_dialog(
            &self.window,
            scope,
            None,
            &path,
            move |key, value| {
                let Some(this) = weak_save.upgrade() else {
                    return Err(CoreError::Validation(
                        "The main window is no longer available.".into(),
                    ));
                };
                let Ok(mut controller) = this.try_borrow_mut() else {
                    return Err(CoreError::Validation(
                        "Another operation is in progress. Try again.".into(),
                    ));
                };
                if controller.applying {
                    return Err(CoreError::Validation(
                        "Changes are being applied. Wait for the operation to finish, then add the variable again."
                            .into(),
                    ));
                }
                controller.state.add_variable(scope, &key, &value)
            },
            move |key, _value| {
                if let Some(this) = weak_saved.upgrade() {
                    if let Ok(controller) = this.try_borrow() {
                        controller.variable_saved(&format!("Added {key}"));
                    }
                }
            },
        );
    }

    fn open_edit_dialog(&self, scope: Scope, key: &str, value: &str) {
        if self.applying {
            return;
        }
        let path = scope_path_label(scope, self.backend.as_ref());
        let original = key.to_owned();
        let original_for_save = original.clone();
        let original_for_saved = original.clone();
        let weak_save = self.self_weak.clone();
        let weak_saved = self.self_weak.clone();
        dialogs::show_variable_dialog(
            &self.window,
            scope,
            Some((key, value)),
            &path,
            move |new_key, new_value| {
                let Some(this) = weak_save.upgrade() else {
                    return Err(CoreError::Validation(
                        "The main window is no longer available.".into(),
                    ));
                };
                let Ok(mut controller) = this.try_borrow_mut() else {
                    return Err(CoreError::Validation(
                        "Another operation is in progress. Try again.".into(),
                    ));
                };
                if controller.applying {
                    return Err(CoreError::Validation(
                        "Changes are being applied. Wait for the operation to finish, then edit the variable again."
                            .into(),
                    ));
                }
                controller
                    .state
                    .update_variable(scope, &original_for_save, &new_key, &new_value)
            },
            move |new_key, _value| {
                if let Some(this) = weak_saved.upgrade() {
                    if let Ok(controller) = this.try_borrow() {
                        let message = if new_key == original_for_saved {
                            format!("Updated {new_key}")
                        } else {
                            format!("Renamed {original_for_saved} to {new_key}")
                        };
                        controller.variable_saved(&message);
                    }
                }
            },
        );
    }

    fn variable_saved(&self, message: &str) {
        self.refresh();
        self.show_toast(&format!("{message}. Review and apply when ready."));
    }

    fn confirm_delete(&self, scope: Scope, key: &str) {
        if self.applying {
            return;
        }
        let heading = "Delete variable?";
        let body = format!(
            "Remove {key} from {scope} variables? The change stays in your draft until you review and apply it."
        );
        let weak = self.self_weak.clone();
        let key = key.to_owned();
        dialogs::confirm(&self.window, heading, &body, "Delete", true, move || {
            if let Some(this) = weak.upgrade() {
                if let Ok(mut controller) = this.try_borrow_mut() {
                    controller.delete_variable(scope, &key);
                }
            }
        });
    }

    fn delete_variable(&mut self, scope: Scope, key: &str) {
        if self.applying {
            return;
        }
        if self.state.remove_variable(scope, key) {
            self.refresh();
            self.show_toast(&format!("Removed {key}"));
        }
    }

    fn revert_all_clicked(&mut self) {
        if self.applying || self.state.total_changes() == 0 {
            return;
        }
        self.state.revert_all();
        self.refresh();
        self.show_toast("All pending changes reverted");
    }

    // ---- Reload ---------------------------------------------------------

    fn request_reload(&self) {
        if self.applying {
            return;
        }
        if self.state.total_changes() == 0 {
            // Defer so callers inside an active (immutable) borrow of this
            // controller can trigger a reload safely.
            let weak = self.self_weak.clone();
            glib::timeout_add_local(Duration::from_millis(0), move || {
                if let Some(this) = weak.upgrade() {
                    if let Ok(mut controller) = this.try_borrow_mut() {
                        controller.reload_from_disk();
                    }
                }
                glib::ControlFlow::Break
            });
            return;
        }
        let changes = self.state.total_changes();
        let body = format!(
            "You have {} pending {}. Reloading reads both files from disk again and discards your draft changes.",
            changes,
            if changes == 1 { "change" } else { "changes" }
        );
        let weak = self.self_weak.clone();
        dialogs::confirm(
            &self.window,
            "Reload from disk?",
            &body,
            "Reload and discard",
            true,
            move || {
                if let Some(this) = weak.upgrade() {
                    if let Ok(mut controller) = this.try_borrow_mut() {
                        controller.reload_from_disk();
                    }
                }
            },
        );
    }

    fn reload_from_disk(&mut self) {
        let system = self.backend.load(Scope::System);
        let user = self.backend.load(Scope::User);
        match (system, user) {
            (Ok(system), Ok(user)) => {
                self.state.load_scope(Scope::System, system);
                self.state.load_scope(Scope::User, user);
                self.state.set_runtime(self.backend.runtime_environment());
                self.refresh();
                self.show_toast("Reloaded from disk");
            }
            (system, user) => {
                let mut problems = Vec::new();
                if let Err(error) = system {
                    problems.push(format!("System: {error}"));
                }
                if let Err(error) = user {
                    problems.push(format!("User: {error}"));
                }
                self.refresh();
                self.show_error_dialog(
                    "Couldn't reload from disk",
                    &format!(
                        "{}\n\nYour current drafts were left unchanged.",
                        problems.join("\n")
                    ),
                );
            }
        }
    }

    // ---- Apply ----------------------------------------------------------

    fn open_diff_dialog(&self) {
        if self.applying || self.state.total_changes() == 0 {
            return;
        }
        let weak = self.self_weak.clone();
        dialogs::show_diff_dialog(
            &self.window,
            &self.state,
            self.backend.as_ref(),
            move || {
                if let Some(this) = weak.upgrade() {
                    if let Ok(mut controller) = this.try_borrow_mut() {
                        controller.start_apply();
                    }
                }
            },
        );
    }

    fn start_apply(&mut self) {
        if self.applying {
            return;
        }
        let jobs = match plan_jobs(&self.state) {
            Ok(jobs) => jobs,
            Err(error) => {
                self.show_error_dialog(
                    "Couldn't prepare changes",
                    &format!(
                        "The pending changes could not be written safely:\n\n{error}\n\nIf the file contains unsupported multiline values or lines that are not KEY=VALUE assignments, normalize or remove them manually and use Reload from Disk."
                    ),
                );
                return;
            }
        };
        let Some(first_scope) = jobs.first().map(|job| job.scope) else {
            return;
        };
        let needs_auth = jobs.iter().any(|job| job.scope == Scope::System);
        self.applying = true;
        self.applying_label = if needs_auth {
            "Waiting for administrator authentication…".to_owned()
        } else {
            "Applying changes…".to_owned()
        };
        self.refresh();

        let backend = Arc::clone(&self.backend);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let results = run_jobs(backend.as_ref(), &jobs);
            let _ = sender.send(results);
        });

        let weak = self.self_weak.clone();
        glib::timeout_add_local(APPLY_POLL_INTERVAL, move || match receiver.try_recv() {
            Ok(results) => {
                if let Some(this) = weak.upgrade() {
                    if let Ok(mut controller) = this.try_borrow_mut() {
                        controller.finish_apply(results);
                    }
                }
                glib::ControlFlow::Break
            }
            Err(TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(TryRecvError::Disconnected) => {
                if let Some(this) = weak.upgrade() {
                    if let Ok(mut controller) = this.try_borrow_mut() {
                        controller.finish_apply(vec![(
                            first_scope,
                            Err(CoreError::IoOther(
                                "The background apply task stopped unexpectedly. No further changes were made."
                                    .into(),
                            )),
                        )]);
                    }
                }
                glib::ControlFlow::Break
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    fn finish_apply(&mut self, results: Vec<(Scope, Result<ApplyOutcome, CoreError>)>) {
        self.applying = false;
        self.applying_label.clear();

        let mut applied = Vec::new();
        let mut errors = Vec::new();

        for (scope, result) in results {
            match result {
                Ok(outcome) => {
                    let detail = if !outcome.changed {
                        "file already matched the requested content".to_owned()
                    } else if outcome.backup_path.is_some() {
                        "file updated; previous version backed up".to_owned()
                    } else {
                        "file created".to_owned()
                    };
                    self.state.mark_applied(scope, outcome.sha256);
                    applied.push(format!("{}: {detail}.", scope.display_name()));
                }
                Err(error) if error.is_conflict() => {
                    let mut detail = format!(
                        "{}: {error}. The file changed on disk after it was loaded. Your draft was kept and the latest on-disk version is now the baseline, so review the updated change list and apply again.",
                        scope.display_name()
                    );
                    match self.backend.load(scope) {
                        Ok(loaded) => {
                            self.state.refresh_baseline(scope, loaded);
                            detail.push_str(" The latest content was reloaded.");
                        }
                        Err(load_error) => {
                            detail.push_str(&format!(
                                " The latest content could not be reloaded: {load_error}"
                            ));
                        }
                    }
                    errors.push(detail);
                }
                Err(error) => {
                    errors.push(format!("{}: {error}", scope.display_name()));
                }
            }
        }

        self.refresh();

        if errors.is_empty() {
            let prefix = if applied.len() == 1 {
                applied.pop().unwrap_or_default()
            } else {
                format!("{} scopes updated.", applied.len())
            };
            self.show_toast(&format!(
                "{prefix} Log out and back in to use the new values."
            ));
            return;
        }

        let mut body = String::new();
        if !applied.is_empty() {
            body.push_str("Applied:\n");
            for item in &applied {
                body.push_str("• ");
                body.push_str(item);
                body.push('\n');
            }
            body.push('\n');
        }
        body.push_str("Not applied:\n");
        for item in &errors {
            body.push_str("• ");
            body.push_str(item);
            body.push('\n');
        }
        body.push_str(
            "\nPending changes remain in your draft so you can review, fix or revert them. Changes that were applied successfully stay applied.",
        );
        let heading = if applied.is_empty() {
            "Couldn't apply changes"
        } else {
            "Some changes were applied"
        };
        dialogs::show_error(&self.window, heading, body.trim_end());
    }

    // ---- Notifications --------------------------------------------------

    fn show_toast(&self, message: &str) {
        let toast = adw::Toast::new(message);
        toast.set_timeout(4);
        self.toast_overlay.add_toast(toast);
    }

    fn show_error_dialog(&self, heading: &str, body: &str) {
        dialogs::show_error(&self.window, heading, body);
    }

    /// Smoke-test helper: number of rows on the current page and view state.
    #[must_use]
    pub fn smoke_summary(&self) -> (usize, usize, usize) {
        (
            self.state.rows_for(self.state.page).len(),
            self.state.total_changes(),
            self.state.page_count(Page::Overview),
        )
    }

    /// Presents the main window.
    pub fn present(&self) {
        self.window.present();
    }
}

fn page_count_visible(state: &AppState) -> usize {
    state.filtered_rows().len()
}

/// Sends Ctrl+Enter etc. only; kept here so app setup and tests share names.
pub const ACCELERATORS: &[(&str, &[&str])] = &[
    ("win.add-variable", &["<Control>n"]),
    ("win.search", &["<Control>f"]),
    ("win.refresh", &["<Control>r", "F5"]),
    ("win.apply", &["<Control>Return"]),
];
