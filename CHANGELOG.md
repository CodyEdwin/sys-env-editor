# Changelog

All notable changes to SysEnv Editor are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] - 2026-12-31

### Added

- Native GTK4 and libadwaita desktop application for managing Linux environment
  variables.
- **Overview**, **System**, **User** and read-only **Current session** pages
  with live search.
- Add, edit and delete workflows with variable-name and value validation.
- Reviewable change summary, before/after preview, revert and
  asynchronous apply.
- System variables persisted in `/etc/environment` through a small Rust helper
  invoked with `pkexec`, with SHA-256 conflict detection, backups and atomic
  writes.
- User variables persisted in
  `~/.config/environment.d/90-sysenv-editor.conf` without elevation.
- Comment-preserving parsers for `pam_env` and `environment.d` files, plus
  literal value encoding per target format.
- Debian package, relocatable release tarball and SHA-256 checksums built by
  stdlib-only Python packaging scripts.
- GitHub Actions CI and tag-driven release workflow for `v*` tags.

[Unreleased]: https://github.com/CodyEdwin/sys-env-editor/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/CodyEdwin/sys-env-editor/releases/tag/v0.1.0
