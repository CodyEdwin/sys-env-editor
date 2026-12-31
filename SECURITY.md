# Security Policy

## Supported versions

| Version | Supported |
| --- | --- |
| 0.1.x | Yes |
| < 0.1.0 | Not released |

## Reporting a vulnerability

Please do **not** open a public issue for a suspected security vulnerability.

Use GitHub's private vulnerability reporting:

1. Go to <https://github.com/CodyEdwin/sys-env-editor/security/advisories/new>.
2. Describe the issue, the affected version, the environment (distribution,
   GTK/libadwaita/polkit versions), reproduction steps and any suggested fix.
3. Do not attach real secrets, private environment files or credentials; use
   redacted examples.

You can expect an initial acknowledgement within a few days. Once the report is
triaged, fixes and a coordinated advisory/release will be prepared as
appropriate. Please give a reasonable window for a fix before public disclosure.

## Security model

SysEnv Editor edits environment files that are read at login. The design keeps
the privileged surface small and reviewable:

### Privilege boundary

- `/usr/bin/sysenv-editor` runs as the desktop user and never writes
  `/etc/environment` directly.
- `sysenv-helper` (`/usr/lib/sysenv-editor/sysenv-helper`) is an ordinary
  executable, **not** setuid and **not** a daemon. The app starts it through
  `pkexec`; polkit handles authentication.
- As a defence in depth, the helper checks its effective UID from
  `/proc/self/status`. When running as root it always targets
  `/etc/environment` and `/var/backups/sysenv-editor`, ignoring all path
  overrides. A non-root invocation is refused before stdin is read unless one
  of the explicit test overrides below is present; such a caller can only write
  files its own account already controls.
- `pkexec` clears the environment before executing the helper, and the helper
  ignores `SYSENV_HELPER_ENV_FILE` and `SYSENV_HELPER_BACKUP_DIR` whenever it
  runs as root. Test overrides therefore cannot redirect a privileged write
  even if an environment variable somehow leaked through authentication.
- Release builds ignore `SYSENV_HELPER_PATH` and `SYSENV_PKEXEC_PATH`; those
  development overrides are honored only by debug builds. Release builds prefer
  a sibling `sysenv-helper` next to the executable (tarball/development layout),
  otherwise `/usr/lib/sysenv-editor/sysenv-helper`, and invoke the absolute
  `/usr/bin/pkexec` rather than searching `PATH`.

### Helper input and validation

The helper takes no command-line arguments for normal operation and reads one
JSON object from stdin:

```json
{
  "version": 1,
  "expected_sha256": "<64 hex characters>",
  "content": "<complete proposed /etc/environment>"
}
```

Before writing, it enforces:

- protocol version `1` and no unknown JSON fields;
- stdin is at most 3x the 1 MiB file limit + 64 KiB, which covers worst-case
  JSON escaping (at most 2x for newlines, tabs, quotes and backslashes) plus
  request overhead;
- the proposed content is at most 1 MiB, valid UTF-8 via JSON, has no NUL,
  CR or control characters other than tab, and contains only blank lines,
  `#` comments or parseable `KEY=VALUE` lines (optional `export ` prefix is
  accepted on existing lines for `pam_env` compatibility);
- the target is always `/etc/environment`; there is no user-controlled path;
- `expected_sha256` must match the current bytes of `/etc/environment` or the
  request fails with a conflict, catching edits made since the app loaded the
  file (the check and rename are separate operations, so a simultaneous second
  writer starting from the same snapshot could still race; cross-process locking
  is not part of 0.1.0);
- a private backup is created before replacement; directories and backups are
  `0700`/`0600` under `/var/backups/sysenv-editor/`;
- the new file is written to a temporary file in the same directory, fsynced,
  assigned the existing mode (or `0644`), renamed into place and the directory
  is fsynced.

Failures return a single JSON response and a distinct exit code (`2` invalid,
`3` conflict, `4` I/O, `5` permission). Stdout/stderr diagnostics never include
the contents of the environment file.

### Test-path overrides

- The GTK app accepts `SYSENV_SYSTEM_ENV_PATH` to read a fixture for smoke
  tests. Because the installed helper still writes `/etc/environment`, the
  production backend refuses System apply while this override points anywhere
  other than `/etc/environment`.
- The helper accepts `SYSENV_HELPER_ENV_FILE` and
  `SYSENV_HELPER_BACKUP_DIR` only when it is **not** running as root, so its
  CLI tests can work against temporary files. An unprivileged caller using
  these overrides can only write files it already has permission to write;
  root invocations ignore them and `pkexec` strips them.

### User scope

User variables are written directly by the desktop app to
`~/.config/environment.d/90-sysenv-editor.conf` (or
`$XDG_CONFIG_HOME/environment.d/...`) using the same validated-content,
SHA-256 conflict check, private backup, temp-file, fsync and atomic-rename
steps. Only the owning user's file is touched.

### Data handling and secrets

- Environment variables often contain credentials. SysEnv Editor is **not** a
  secret manager: `/etc/environment` and the user `environment.d` file are
  world-readable by default (the user file is under the user's home; the
  system file is `0644`).
- Backups are private (`0600` in a `0700` directory) but unencrypted. They are
  retained ten per scope. Remove old backups if you rotate credentials.
- The app does not send environment data over the network and has no telemetry.
- The Current session page reads `std::env::vars_os`; non-UTF-8 values are
  shown lossily.
- Clipboard copying is initiated only by an explicit button on the Current
  session page.

### Out of scope / known limitations

- `/etc/environment` is parsed according to `pam_env`'s documented simple
  format. Values containing `#`, starting with quotes or having boundary
  whitespace cannot be created through the UI because PAM's interpretation is
  ambiguous; manually crafted values using those features are preserved while
  untouched.
- If an administrator manually replaces `/etc/environment` with a non-regular
  file (symlink, FIFO, device), atomic rename semantics replace the link rather
  than following it. Only root can modify `/etc`; review unusual system layouts
  before applying.
- The application does not sandbox the GTK stack or the loaded icon theme; it
  relies on distribution-provided GTK, libadwaita, polkit and icon packages.
- AppImage, Flatpak and Snap packaging are not provided in 0.1.0. A Flatpak
  build would need a different privilege-escalation design.

## Release and supply-chain practices

- Release artifacts are built in GitHub Actions on `ubuntu-24.04` from the
  tagged commit after formatting, lint, unit, smoke and packaging checks pass.
- Dependencies are pinned by the committed `Cargo.lock`; builds use
  `--locked`.
- `SHA256SUMS` is published with each release. Verify downloaded artifacts
  before installing them.
- The Debian package installs no setuid binary and no background service.
