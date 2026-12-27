## What changed

<!-- A short description of the change and why it is needed. Link related issues with "Fixes #123". -->

## How it was verified

<!-- Commands you ran, manual scenarios on a real machine, screenshots for UI changes. -->

- [ ] `pnpm check` and `pnpm typecheck`
- [ ] `pnpm test` and `pnpm build`
- [ ] `cargo fmt --manifest-path crates/drivyn-core/Cargo.toml --check` and the same for `src-tauri/Cargo.toml`
- [ ] `cargo clippy --manifest-path crates/drivyn-core/Cargo.toml --all-targets -- -D warnings` and the same for `src-tauri/Cargo.toml`
- [ ] `cargo test --manifest-path crates/drivyn-core/Cargo.toml --lib`

## Checklist

- [ ] All user-facing text goes through `src/locales/*.json`; backend errors use `ErrorCode` values translated by the UI, and new codes exist in every locale.
- [ ] New network hosts are allowlisted and listed in the README (“Privacy and network endpoints”).
- [ ] Installer paths still verify SHA-1 (when available) and the Authenticode signer before running anything.
- [ ] Docs (`README.md`, `docs/`) are updated when behaviour, endpoints or release steps change.
- [ ] Contributions are licensed under the MIT License.
