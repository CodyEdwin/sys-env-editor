# Contributing to SysEnv Editor

Thanks for taking the time to improve SysEnv Editor. Bug reports, documentation
fixes and focused pull requests are welcome.

## Ground rules

- **Rust only for application logic and tests.** GTK widgets, state, file
  parsing, validation, the privileged helper and all tests are Rust.
- **Python only in `scripts/` for packaging/build tasks.** CI fails if any
  `*.py` file exists outside `scripts/` and `scripts/` contains only packaging
  utilities. Do not move application logic into a build script.
- **No new runtime dependencies without discussion.** Prefer the standard
  library plus the existing crates (`gtk4`, `libadwaita`, `serde`,
  `serde_json`, `sha2`, `tempfile`, `thiserror`).
- **Preserve unrelated content.** Parser/serializer changes must prove that
  comments, blank lines, raw assignments and unknown lines survive editing.
- **Never commit real environment files or secrets.** Use temporary fixtures.

## Development setup

```bash
rustup toolchain install stable   # Rust 1.92+ is required by the GTK bindings
cargo build --workspace
cargo test --workspace
```

On Debian/Ubuntu install `build-essential pkg-config libgtk-4-dev
libadwaita-1-dev`; on Arch install `base-devel pkgconf gtk4 libadwaita`.

## Before opening a pull request

Run the same checks as CI:

```bash
cargo fmt --all
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
xvfb-run -a -s "-screen 0 1280x900x24" \
  env GSK_RENDERER=cairo cargo run -p sysenv-editor -- --smoke-test
python3 scripts/package.py --self-test
python3 scripts/package.py --no-build --out-dir dist
desktop-file-validate data/io.github.codyedwin.SysEnvEditor.desktop
appstreamcli validate --no-net data/io.github.codyedwin.SysEnvEditor.metainfo.xml
```

Add unit tests for behavior changes. UI-only changes should be checked under a
real desktop session or Xvfb, and ideally include an updated screenshot in
`docs/screenshots/` (captured from the real app, no mockups).

## Versioning and changelog

SysEnv Editor follows [Semantic Versioning](https://semver.org/). Before a
release, keep these three places in sync:

1. `[workspace.package].version` in `Cargo.toml` (and refresh `Cargo.lock` with
   a build);
2. the newest `<release version="…">` block in
   `data/io.github.codyedwin.SysEnvEditor.metainfo.xml`;
3. the matching `## [x.y.z] - YYYY-MM-DD` section in `CHANGELOG.md`.

`scripts/package.py` refuses to package if they disagree. Add user-facing
changes under `## [Unreleased]` in the changelog and update the README when
behavior, storage or security properties change.

## Architecture notes

- `sysenv-core` is UI-free and owns the `pam_env` / `environment.d` codecs,
  `EnvDocument`, validation, diffing, atomic storage, helper protocol and the
  apply function. Keep it free of GTK and Python.
- `sysenv-helper` is a thin binary around `sysenv_core::helper` and
  `sysenv_core::storage`. Any new request field needs strict validation and
  tests for malformed/oversized/unknown input.
- `sysenv-editor/src/state.rs` owns drafts and baselines; UI code should call
  its methods instead of mutating documents directly.
- `sysenv-editor/src/apply.rs` plans and runs jobs; `ui/window.rs` only handles
  presentation and async result dispatch.
- Helper protocol changes require bumping `HELPER_PROTOCOL_VERSION` and keeping
  old app/helper combinations failing closed.

## Security reports

Do not file public issues for vulnerabilities. Follow [SECURITY.md](SECURITY.md).

## Commit and PR style

- Keep commits small and focused; explain the **why** in the message.
- Update docs/tests in the same pull request as the behavior change.
- Describe manual testing done (desktop environment, Xvfb, packaging) and paste
  relevant command output for packaging/security-sensitive changes.
- By contributing you agree that your contributions are licensed under the MIT
  License.
