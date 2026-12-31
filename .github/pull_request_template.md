## Summary

<!-- What changes and why? -->

## Testing

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [ ] `cargo test --workspace --locked`
- [ ] GUI smoke test under Xvfb (`target/debug/sysenv-editor --smoke-test`)
- [ ] `python3 scripts/package.py --no-build` and `.deb` inspection (if packaging changed)
- [ ] Manual desktop/Xvfb check (describe below) for UI changes

## Checklist

- [ ] Application logic and tests are Rust only; no Python outside `scripts/`
- [ ] Comments/raw line preservation is covered by tests for parser/serializer changes
- [ ] `Cargo.toml`, AppStream `<release>` and `CHANGELOG.md` versions agree
- [ ] Docs/README updated for behavior, storage or security changes
- [ ] No secrets or real environment files are included
