# SysEnv Editor

[![CI](https://github.com/CodyEdwin/sys-env-editor/actions/workflows/ci.yml/badge.svg)](https://github.com/CodyEdwin/sys-env-editor/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/CodyEdwin/sys-env-editor)](https://github.com/CodyEdwin/sys-env-editor/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A native GTK4 and libadwaita desktop application for inspecting and editing Linux
environment variables, written in Rust. Python is used **only** for packaging and
build scripts in [`scripts/`](scripts).

![SysEnv Editor overview](docs/screenshots/overview.png)

## Highlights

- **Four focused views** — a merged **Overview** (User overrides System), the
  editable **System** and **User** scopes, and a read-only **Current session**
  snapshot.
- **Safe editing workflow** — add, rename, edit and delete variables in a draft;
  inspect a before/after review dialog; revert everything; then apply.
- **Least-privilege system changes** — `/etc/environment` is updated by a small
  Rust helper launched through `pkexec`, with strict input validation, SHA-256
  conflict detection, atomic replacement and a private rotating backup.
- **No elevation for user variables** — persisted in
  `~/.config/environment.d/90-sysenv-editor.conf` for systemd user services.
- **Comments and untouched lines are preserved verbatim** — only changed lines
  are rewritten.
- **Live search, inline validation, toasts, keyboard shortcuts** and a native
  libadwaita about window.
- **Packaging that works offline** — `scripts/package.py` builds a Debian `.deb`,
  a relocatable tarball and `SHA256SUMS` using only the Python standard library.

![Review changes dialog](docs/screenshots/review-changes.png)

## Install

Release artifacts are published on the
[GitHub Releases](https://github.com/CodyEdwin/sys-env-editor/releases) page.

### Debian / Ubuntu package

The release `.deb` is built on Ubuntu 24.04 (glibc 2.39, GTK ≥ 4.12,
libadwaita ≥ 1.5):

```bash
curl -LO https://github.com/CodyEdwin/sys-env-editor/releases/download/v0.1.0/sysenv-editor_0.1.0_amd64.deb
curl -LO https://github.com/CodyEdwin/sys-env-editor/releases/download/v0.1.0/SHA256SUMS
sha256sum -c SHA256SUMS --ignore-missing
sudo apt install ./sysenv-editor_0.1.0_amd64.deb
sysenv-editor
```

The package installs:

| Path | Purpose |
| --- | --- |
| `/usr/bin/sysenv-editor` | GTK4 application |
| `/usr/lib/sysenv-editor/sysenv-helper` | Privileged helper (not setuid; run via `pkexec`) |
| `/usr/share/applications/io.github.codyedwin.SysEnvEditor.desktop` | Desktop launcher |
| `/usr/share/metainfo/io.github.codyedwin.SysEnvEditor.metainfo.xml` | AppStream metadata |
| `/usr/share/icons/hicolor/scalable/apps/io.github.codyedwin.SysEnvEditor.svg` | Application icon |
| `/usr/share/doc/sysenv-editor/` | Copyright, README, changelog and security policy |

A running polkit authentication agent (the standard one in GNOME, KDE Plasma,
XFCE, etc.) is required when applying System changes.

### Release tarball

```bash
curl -LO https://github.com/CodyEdwin/sys-env-editor/releases/download/v0.1.0/sysenv-editor-0.1.0-x86_64-linux.tar.gz
tar xzf sysenv-editor-0.1.0-x86_64-linux.tar.gz
cd sysenv-editor-0.1.0-x86_64-linux
./bin/sysenv-editor
```

The tarball is relocatable: the app finds the sibling `bin/sysenv-helper` and
`share/icons` relative to the executable. To add a desktop entry, copy or link
`share/applications/io.github.codyedwin.SysEnvEditor.desktop` into
`~/.local/share/applications/` and adjust its `Exec=` line to the absolute path
of `bin/sysenv-editor`.

### Build from source

Requirements: Rust 1.92 or newer, GTK 4.12+ development files, libadwaita 1.5+
development files and `pkg-config`.

```bash
# Ubuntu / Debian
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev

# Arch Linux
sudo pacman -S --needed base-devel pkgconf gtk4 libadwaita

git clone https://github.com/CodyEdwin/sys-env-editor.git
cd sys-env-editor
cargo build --release --locked --workspace
./target/release/sysenv-editor
```

## Using SysEnv Editor

### Pages

| Page | What it shows | Editing |
| --- | --- | --- |
| **All variables** | Merged view of System and User variables. If both define a key, the User value is shown and the shadowed System value is noted beneath it. | Read-only; use the arrow button to jump to the owning scope. |
| **System variables** | Variables in `/etc/environment`, read by `pam_env` for every user at login. | Add, edit, rename and delete; applying needs polkit authentication. |
| **User variables** | Variables in `~/.config/environment.d/90-sysenv-editor.conf`, read by systemd user services. | Add, edit, rename and delete; no elevation needed. |
| **Current session** | Read-only snapshot of this process's environment. | Copy a value to the clipboard. Launch the app after logging back in to see newly applied values. |

### Editing workflow

1. Open **System variables** or **User variables** and choose **Add variable**
   (or the pencil icon to edit, the trash icon to delete).
2. The dialog validates the name and value immediately. New and modified rows
   get `NEW` / `CHANGED` badges, and the sidebar counts update.
3. **Review & Apply…** opens a before/after summary of every pending change.
   Nothing is written until you confirm there.
4. For System changes, `pkexec` asks for administrator authentication. For User
   changes, the file is written directly. On success, the draft becomes the new
   saved state and a toast confirms the result.
5. Log out and back in to use new values. Neither PAM nor the systemd user
   manager re-reads environment files for already-running sessions.

**Revert** discards all draft changes. **Reload from disk** (toolbar button, F5,
or the main menu) reads both files again and asks before discarding a draft.

If a file changed on disk after it was loaded, the apply step fails with a
conflict instead of overwriting it. The app keeps your draft, reloads the latest
file as the baseline, and shows the updated difference so you can review it
again.

### Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+N` | Add a variable on the current scope page |
| `Ctrl+F` | Focus the search entry |
| `Ctrl+R` / `F5` | Reload both files from disk |
| `Ctrl+Enter` | Open the review-and-apply dialog |
| `Ctrl+Q` | Quit |
| `Esc` | Close the active dialog |

## How variables are stored

| Scope | File | Format | Written by |
| --- | --- | --- | --- |
| System | `/etc/environment` | `pam_env` KEY=VALUE, optional leading `export `, `#` comments | `sysenv-helper` via `pkexec` |
| User | `~/.config/environment.d/90-sysenv-editor.conf` (or `$XDG_CONFIG_HOME/environment.d/`) | `environment.d(5)` assignments with quotes | The app directly |

### Literal values and format limits

Values entered in the editor are **literal strings**. Variable expansion is not
interpreted, and encoding is scope-specific:

- **System:** written as `KEY=value`. `pam_env` treats `#` as the start of a
  comment anywhere on a line (even inside quotes) and strips wrapping quotes.
  The editor therefore rejects System values containing `#`, values that start
  with `'` or `"`, and values with leading or trailing whitespace, explaining
  why in the dialog. Spaces inside the value are fine. Quote those values only
  in the file itself if you are opting into PAM semantics outside this editor.
- **User:** written as `KEY="encoded value"`. Backslashes, double quotes and
  backticks are escaped, and `$` is doubled to `$$` so systemd does not expand
  it. This means any literal single-line value round-trips exactly. Existing
  lines using systemd expansion are left untouched until you edit that variable.

Other preservation rules:

- Comments, blank lines and untouched assignments are emitted byte-for-byte.
  CRLF input is normalized to LF on the next write.
- Lines the editor does not recognize are preserved verbatim, but they are
  **not** silently ignored when saving: before any scope is written, the whole
  file must pass structural validation. Unrecognized non-comment lines (and, in
  0.1.0, valid `environment.d` multiline quoted values or backslash-newline
  continuations) therefore block apply for that scope with a line-numbered
  error. Normalize or remove those lines manually, then use **Reload from
  Disk**. This strict check is also part of the helper's input validation.
- Duplicate assignments for the same key are shown once using the effective
  (last) value. Editing or renaming that key collapses all duplicates into one
  canonical line at the position of the first occurrence. Setting a value to
  the same effective value does nothing, so raw text is preserved.
- Removing a variable removes every assignment for that key in the scope.
- Comment-only edits are not considered pending changes.
- Limits: variable names up to 128 bytes, values up to 32 KiB, files up to
  1 MiB. Names must match `[A-Za-z_][A-Za-z0-9_]*`. Values cannot contain line
  breaks, NUL or control characters other than tab. Unicode is supported.
- The dialog trims surrounding whitespace from variable names before saving.

### Backups, atomic writes and conflicts

- **System:** the helper verifies that the current `/etc/environment` matches
  the SHA-256 digest the app loaded, copies the old file to a root-only backup
  under `/var/backups/sysenv-editor/` (mode `0600`, directory `0700`, ten newest
  kept), then writes a temporary file in `/etc`, fsyncs it, applies the
  original mode (or `0644` for a new file), renames it over `/etc/environment`
  and fsyncs the directory.
- **User:** the same hash check, atomic write and fsync logic runs in-process.
  Backups live in `~/.local/state/sysenv-editor/backups/` (or under
  `$XDG_STATE_HOME`), mode `0600` in a `0700` directory, ten newest kept.
- **No-op writes:** if the content already matches the file byte-for-byte, no
  backup is made and the file is not rewritten.
- **Conflict-check window:** the digest check, backup and rename are separate
  steps. In the rare case of two independent processes applying from the same
  snapshot at the same moment, both could pass the check and the later rename
  would win. Normal use is a single-instance desktop app; cross-process locking
  is planned for a future release.
- **Backups can contain secrets** if your variables do. They are readable only
  by your account (User) or root (System). This app is not a secret vault and
  does not encrypt environment files.

## Security model

- **System helper boundary.** `sysenv-editor` never writes `/etc/environment`
  itself. It launches `/usr/lib/sysenv-editor/sysenv-helper` through `pkexec`
  and sends one versioned JSON request on stdin: expected SHA-256 digest and the
  complete proposed file. Root invocations take no arguments and always target
  `/etc/environment` (non-root runs are refused unless using the test-only path
  overrides below). The helper refuses unexpected flags, caps stdin at three
  times the 1 MiB file limit plus 64 KiB so worst-case JSON escaping of a
  maximum-size file always fits, rejects malformed JSON, unknown fields and
  unsupported protocol versions, validates every line as a blank/comment/valid
  assignment,
  rejects CRLF and control bytes, checks the digest, creates the backup and
  writes atomically.
- **Helper exit codes and response:** `0` success, `2` invalid request/content,
  `3` conflict, `4` I/O error, `5` permission error. Diagnostics are also
  returned as structured JSON when possible. A `pkexec` exit of 126/127 is shown
  as cancelled/unavailable authentication.
- **No setuid binary, no root daemon.** `/usr/lib/sysenv-editor/sysenv-helper`
  is an ordinary executable; `pkexec` performs authentication. The helper also
  checks its effective UID from `/proc/self/status`. Root invocations always
  target `/etc/environment` and `/var/backups/sysenv-editor` and ignore all
  path overrides. Non-root invocations are refused unless a helper test-path
  override is present, and can then only write files that user could already
  write.
- **Test overrides cannot redirect root.** `SYSENV_HELPER_ENV_FILE` and
  `SYSENV_HELPER_BACKUP_DIR` exist so the helper CLI can be tested against
  temporary files. `pkexec` clears the environment, and the helper additionally
  ignores both variables whenever it is running as root. Even if invoked
  directly by an unprivileged user, an override only allows writing files that
  user could already write.
- **Production helper paths ignore environment overrides.** `SYSENV_HELPER_PATH`
  and `SYSENV_PKEXEC_PATH` are honored only by debug builds. Release builds
  first use a sibling `sysenv-helper` next to the executable (tarball and
  development layouts), otherwise `/usr/lib/sysenv-editor/sysenv-helper`, and
  invoke the absolute `/usr/bin/pkexec` rather than searching `PATH`.
- **UI test override guard.** Setting `SYSENV_SYSTEM_ENV_PATH` makes the app
  read a fixture instead of `/etc/environment` (used by the smoke test). Because
  the installed helper still writes `/etc/environment`, the production backend
  refuses System apply while this override is active, so a draft built against
  a fixture can never be written to the real system.
- **No shell.** The app and helper never invoke a shell, never interpolate
  variable names into commands, and pass helper paths as explicit argv entries.
- **Least data.** The app reads only the two managed files and the current
  process environment. It sends nothing over the network.

See [SECURITY.md](SECURITY.md) for reporting and the full threat discussion.

## Development

```bash
# Fast feedback
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Headless GUI smoke test (self-contained sample files; never touches /etc)
xvfb-run -a -s "-screen 0 1280x900x24" \
  env GSK_RENDERER=cairo cargo run -p sysenv-editor -- --smoke-test
# Expected: SYSENV_SMOKE_OK rows=4 pending=0 overview=4 app_id=io.github.codyedwin.SysEnvEditor

# Package with Python (the only Python in the project)
python3 scripts/package.py --self-test
python3 scripts/package.py                    # builds release binaries + dist/
python3 scripts/package.py --no-build         # reuse target/release
dpkg-deb -I dist/sysenv-editor_0.1.0_amd64.deb
dpkg-deb -c dist/sysenv-editor_0.1.0_amd64.deb
```

`scripts/package.py` checks that `Cargo.toml`, the AppStream release entry and
`CHANGELOG.md` all carry the same version. It produces
`dist/sysenv-editor_<version>_<deb-arch>.deb`,
`dist/sysenv-editor-<version>-<machine>-linux.tar.gz` and `dist/SHA256SUMS`.
Set `SOURCE_DATE_EPOCH` for reproducible archive timestamps. Use `--skip-deb`
or `--skip-tar` to build just one artifact.

### Workspace layout

```text
crates/
  sysenv-core/     Pure Rust: parsers, codecs, validation, diff, atomic storage,
                   backups, helper protocol and apply logic. No GTK, no Python.
  sysenv-helper/   Small root helper binary (JSON on stdin/stdout).
  sysenv-editor/   GTK4 + libadwaita app:
    src/state.rs     Observable drafts, baselines, rows and change counts
    src/backend.rs   Filesystem backend, pkexec launcher, helper interpretation
    src/apply.rs     Apply planning/execution (worker-thread friendly)
    src/ui/          Main window, dialogs, CSS, rows and event wiring
data/              Desktop entry, AppStream metainfo, scalable icon
docs/screenshots/  Real screenshots captured from the running app
scripts/package.py Stdlib-only Debian/tarball/checksums builder
```

### Development and test overrides

These variables are read by the unprivileged app and are intended for tests,
the smoke test and local UI experiments:

| Variable | Effect |
| --- | --- |
| `SYSENV_SYSTEM_ENV_PATH` | Read a different file for the System scope. System apply is blocked while this is not `/etc/environment`. |
| `SYSENV_USER_ENV_PATH` | Read/write a different User environment file. |
| `SYSENV_USER_BACKUP_DIR` | Override the User backup directory. |
| `SYSENV_HELPER_PATH` | Debug builds only: use a different helper binary (for a locally built helper). |
| `SYSENV_PKEXEC_PATH` | Debug builds only: use a different `pkexec` program (or a test double). |
| `SYSENV_HELPER_ENV_FILE` | Helper test-only: apply to this file instead of `/etc/environment`. Ignored when the helper is running as root, and not passed by real `pkexec`. |
| `SYSENV_HELPER_BACKUP_DIR` | Helper test-only: backup directory. Ignored when the helper is running as root, and not passed by real `pkexec`. |

`--smoke-test` ignores all of these and builds its own temporary fixture under
`/tmp/sysenv-editor-smoke-<pid>/`.

### Continuous integration and releases

- [`ci.yml`](.github/workflows/ci.yml) runs on Ubuntu 24.04 on every push and
  pull request: checks that no Python exists outside `scripts/`, runs
  `cargo fmt --check`, strict clippy, all workspace tests, the Xvfb smoke test,
  builds the release artifacts, validates desktop/AppStream metadata, inspects
  and installs the `.deb` in CI, verifies `SHA256SUMS`, and uploads artifact
  bundles.
- [`release.yml`](.github/workflows/release.yml) runs for `v*` tags, verifies the
  tag matches `Cargo.toml`, repeats the quality gates, builds the artifacts on
  Ubuntu 24.04 (so the `.deb` links against a release distro glibc), creates a
  GitHub Release and attaches the `.deb`, tarball and `SHA256SUMS`.
- Dependabot keeps Cargo and GitHub Actions dependencies current.

To cut a release: update the version in `Cargo.toml`, the AppStream `<release>`
entry and `CHANGELOG.md`, commit, then push a matching tag (`v0.1.0`). The
release workflow publishes the GitHub Release and assets.

## Known limitations and non-goals for 0.1.0

- Values are literal; there is no UI for `environment.d` expansion syntax
  (`${VAR}`, `$$`) or per-scope shell/profile scripts. Existing raw lines using
  those features are preserved.
- `environment.d` multiline quoted values and backslash-newline continuations
  are not editable in 0.1.0. They are preserved, but (like any unrecognized
  non-comment line) they block apply until normalized or removed manually.
- The SHA-256 conflict check and atomic rename are not a single cross-process
  transaction, so two simultaneous writers starting from the same snapshot can
  race; see "Backups, atomic writes and conflicts" above.
- Only `/etc/environment` and the managed `environment.d` file are edited.
  `/etc/security/pam_env.conf`, `/etc/profile.d/*`, shell rc files and systemd
  unit files are out of scope.
- Changes take effect after a new login/session; running processes are never
  modified live.
- The backup rotation is intentionally simple (ten newest per scope) and there
  is no restore UI yet; backups are plain files that can be copied back
  manually or inspected with a text editor.
- The `.deb` targets Ubuntu 24.04 or newer (glibc 2.39, GTK 4.12+, libadwaita
  1.5+). The release workflow currently publishes x86_64 artifacts; build from
  source or adapt `--arch`/the workflow for other architectures.
- System apply asks for authentication through `pkexec`'s generic polkit action;
  there is no bespoke polkit action/policy file for SysEnv Editor.
- AppStream screenshots are loaded from this repository's `main` branch at the
  URL embedded in the metainfo file.

## License

SysEnv Editor is released under the [MIT License](LICENSE).
