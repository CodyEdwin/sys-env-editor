//! Application setup: styling, icons, lifecycle and entry point.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::gio;
use gtk::glib;
use gtk4 as gtk;
use libadwaita as adw;
use sysenv_core::{CoreError, Scope};

use crate::backend::{
    BackendPaths, EnvironmentBackend, FilesystemBackend, PkexecLauncher, RETAIN_BACKUPS,
};
use crate::state::AppState;
use crate::ui::{window, MainWindow};

/// Reverse-DNS application identifier used by GTK, desktop entry and AppStream.
pub const APP_ID: &str = "io.github.codyedwin.SysEnvEditor";
/// Public project URL.
pub const REPOSITORY_URL: &str = env!("CARGO_PKG_REPOSITORY");

/// Command-line options that affect GUI startup.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunOptions {
    /// Render the real window, print a summary and exit (for Xvfb/CI smoke tests).
    pub smoke_test: bool,
}

thread_local! {
    /// Keeps the window controller alive for the lifetime of the GTK main loop.
    /// Event closures only hold `Weak` references, so there are no reference cycles.
    static ACTIVE_WINDOW: RefCell<Option<Rc<RefCell<MainWindow>>>> = const { RefCell::new(None) };
}

/// Runs the GTK application and returns its exit code.
pub fn run(options: RunOptions) -> glib::ExitCode {
    // The smoke test must always be an independent process so it can never
    // attach to (or be blocked by) a user's already-running instance.
    let flags = if options.smoke_test {
        gio::ApplicationFlags::NON_UNIQUE
    } else {
        gio::ApplicationFlags::empty()
    };
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(flags)
        .build();
    app.connect_activate(move |app| {
        activate(app, options);
    });
    // Command-line flags are handled in main.rs; pass only argv[0] so GTK's
    // option parser does not reject flags it does not know about.
    let program = std::env::args_os()
        .next()
        .and_then(|arg| arg.into_string().ok())
        .unwrap_or_else(|| "sysenv-editor".to_owned());
    app.run_with_args(&[program.as_str()])
}

fn install_css() {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("../resources/style.css"));
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn install_icons() {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let theme = gtk::IconTheme::for_display(&display);
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin_dir) = exe.parent() {
            // Development checkout: target/debug/sysenv-editor -> data/icons.
            candidates.push(bin_dir.join("../../data/icons"));
            // Relocatable release tarball: bin/sysenv-editor -> ../share/icons.
            candidates.push(bin_dir.join("../share/icons"));
            candidates.push(bin_dir.join("share/icons"));
        }
    }
    for path in candidates {
        if path.is_dir() {
            theme.add_search_path(path);
        }
    }
}

fn install_app_actions(app: &adw::Application) {
    if app.lookup_action("quit").is_none() {
        let action = gio::SimpleAction::new("quit", None);
        let app_weak = glib::WeakRef::new();
        app_weak.set(Some(app));
        action.connect_activate(move |_, _| {
            if let Some(app) = app_weak.upgrade() {
                app.quit();
            }
        });
        app.add_action(&action);
    }
    app.set_accels_for_action("app.quit", &["<Control>q"]);
    for (action, accelerators) in window::ACCELERATORS {
        app.set_accels_for_action(action, accelerators);
    }
}

fn load_state(backend: &dyn EnvironmentBackend) -> Result<AppState, CoreError> {
    let system = backend.load(Scope::System)?;
    let user = backend.load(Scope::User)?;
    let runtime = backend.runtime_environment();
    Ok(AppState::new(system, user, runtime))
}

const SMOKE_SYSTEM_ENV: &str = "\
# Sample system environment used by the SysEnv Editor smoke test.
PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
LANG=en_US.UTF-8
EDITOR=vim
";

const SMOKE_USER_ENV: &str = "\
# Sample user environment used by the SysEnv Editor smoke test.
EDITOR=\"nvim\"
JAVA_HOME=\"/usr/lib/jvm/java-21-openjdk\"
";

fn smoke_backend() -> Result<FilesystemBackend, std::io::Error> {
    let base = std::env::temp_dir().join(format!("sysenv-editor-smoke-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let system_env = base.join("etc/environment");
    let user_env = base.join("home/.config/environment.d/90-sysenv-editor.conf");
    if let Some(parent) = system_env.parent() {
        fs::create_dir_all(parent)?;
    }
    if let Some(parent) = user_env.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&system_env, SMOKE_SYSTEM_ENV)?;
    fs::write(&user_env, SMOKE_USER_ENV)?;

    let paths = BackendPaths {
        system_env,
        user_env,
        helper: base.join("sysenv-helper"),
        system_backups: base.join("backups/system"),
        user_backups: base.join("backups/user"),
    };
    // The smoke test never applies changes, so the launcher is never invoked.
    Ok(FilesystemBackend::with_launcher(
        paths,
        Box::new(PkexecLauncher::new("pkexec")),
        RETAIN_BACKUPS,
    ))
}

fn show_fatal_error(app: &adw::Application, detail: &str) {
    let dialog = adw::MessageDialog::new(
        None::<&gtk::Window>,
        Some("SysEnv Editor couldn't start"),
        Some(detail),
    );
    dialog.set_application(Some(app));
    dialog.add_response("close", "Close");
    dialog.set_default_response(Some("close"));
    dialog.set_close_response("close");
    let app_weak = glib::WeakRef::new();
    app_weak.set(Some(app));
    dialog.connect_response(None, move |dialog: &adw::MessageDialog, _| {
        dialog.close();
        if let Some(app) = app_weak.upgrade() {
            app.quit();
        }
    });
    dialog.present();
}

fn schedule_smoke_exit(controller: Rc<RefCell<MainWindow>>) {
    let weak = Rc::downgrade(&controller);
    glib::timeout_add_local(Duration::from_millis(900), move || {
        let Some(this) = weak.upgrade() else {
            println!("SYSENV_SMOKE_FAIL window-missing");
            return glib::ControlFlow::Break;
        };
        let (rows, pending, overview) = {
            let controller = this.borrow();
            controller.smoke_summary()
        };
        let window = this.borrow().window.clone();
        println!(
            "SYSENV_SMOKE_OK rows={rows} pending={pending} overview={overview} app_id={APP_ID}"
        );
        window.close();
        glib::ControlFlow::Break
    });
}

fn activate(app: &adw::Application, options: RunOptions) {
    // A GtkApplication can emit `activate` again when the user launches the
    // app a second time (D-Bus single-instance activation). Present the
    // existing window instead of replacing the controller and orphaning the
    // old window's Weak-based event handlers.
    let existing = ACTIVE_WINDOW.with(|slot| slot.borrow().clone());
    if let Some(existing) = existing {
        if let Ok(controller) = existing.try_borrow() {
            controller.present();
        }
        return;
    }

    install_css();
    install_icons();
    install_app_actions(app);
    gtk::Window::set_default_icon_name(APP_ID);

    let backend: Arc<dyn EnvironmentBackend> = if options.smoke_test {
        match smoke_backend() {
            Ok(backend) => Arc::new(backend),
            Err(error) => {
                show_fatal_error(
                    app,
                    &format!("The smoke-test environment could not be created: {error}"),
                );
                return;
            }
        }
    } else {
        Arc::new(FilesystemBackend::system())
    };

    let state = match load_state(backend.as_ref()) {
        Ok(state) => state,
        Err(error) => {
            show_fatal_error(
                app,
                &format!(
                    "{error}\n\nCheck that the environment files are valid UTF-8 and readable, then start SysEnv Editor again. No files were modified."
                ),
            );
            return;
        }
    };

    let controller = MainWindow::create(app, backend, state);
    controller.borrow().present();
    ACTIVE_WINDOW.with(|slot| {
        *slot.borrow_mut() = Some(Rc::clone(&controller));
    });

    if options.smoke_test {
        schedule_smoke_exit(controller);
    }
}

/// Helper used by the smoke-test path to keep icon lookup testable.
#[must_use]
pub fn dev_icon_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/icons")
}
