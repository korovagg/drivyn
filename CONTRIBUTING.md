# Contributing to Drivyn

Thanks for wanting to help! Bug reports, fixes, new vendor knowledge and translations are all welcome.

## Before you start

- For bugs, open an issue using the bug report template and include your Windows version, Drivyn version, affected hardware/vendor and the relevant lines from `logs\drivyn.log` in the Drivyn folder (for the installer: `C:\Program Files\Drivyn\logs\drivyn.log`).
- For security problems, follow [SECURITY.md](SECURITY.md) instead of opening a public issue.
- For larger changes (new vendor adapter, new UI area), please open an issue first so the approach can be discussed.

## Development setup

Prerequisites: Windows 10/11 x64, Node.js 26 LTS+, pnpm 12+, Rust stable (MSVC toolchain), Visual Studio Build Tools with the “Desktop development with C++” workload.

```powershell
pnpm install
pnpm tauri dev
```

The app UI runs non-elevated (`asInvoker`); privileged operations (installing, restoring a backup, restarting) are delegated to an elevated helper, so a UAC prompt appears only for those actions. For development you can point the app at a scratch data directory:

```powershell
$env:DRIVYN_DATA_DIR = "$env:TEMP\drivyn-dev"
```

## Checks to run before a pull request

```powershell
pnpm check                                             # i18n key parity + version consistency
pnpm typecheck
pnpm test
pnpm build
cargo fmt --manifest-path crates/drivyn-core/Cargo.toml
cargo fmt --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path crates/drivyn-core/Cargo.toml --all-targets -- -D warnings
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path crates/drivyn-core/Cargo.toml --lib
```

All testable logic lives in the `drivyn-core` crate; the Tauri shell is a thin adapter around it
(commands, elevated helper transport, tray).

Live tests (real WMI, Windows Update, vendor endpoints) are ignored by default:

```powershell
cargo test --manifest-path crates/drivyn-core/Cargo.toml --lib -- --ignored --nocapture
```

CI runs the same checks on `windows-latest` for every pull request.

## Project conventions

- **Language:** all code, identifiers, comments, logs, documentation and commit messages are in English. UI text exists only in `src/locales/*.json` and is referenced through `t("...")`; backend errors are structured codes (`ErrorCode` in `crates/drivyn-core/src/errors.rs`) translated by the frontend.
- **Error messages:** never return user-facing prose from Rust. Add an `ErrorCode` variant, use it in code, and add `errors.<snake_case>` to **every** locale — `pnpm check` fails otherwise.
- **Dependencies and network hosts:** new network endpoints must go through `Http` with an explicit host allowlist in the adapter. Never fetch from a host that is not allowlisted.
- **Installer execution:** vendor installers run only after SHA-1 (when available) and Authenticode verification. Do not add a path that skips those checks.
- **Logging:** `tracing` only; never log secrets or full downloaded file contents.
- **Tests:** parser and normalization logic must be covered by unit tests with fixtures in `crates/drivyn-core/tests/fixtures/`. Capture real responses, trim them to the relevant parts and never include personal data.

## Adding or fixing a vendor adapter

Adapters live in `crates/drivyn-core/src/vendors/`:

- `detect` uses the hardware inventory from `hardware.rs` (WMI);
- an adapter makes as few requests as possible, parses responses defensively (missing fields must not panic) and returns `Offer`s;
- unknown pages or changed formats return `ErrorCode::VendorUnavailable`, which the UI shows as “Could not check <vendor>”;
- document the endpoints and anything surprising in `docs/`;
- add fixture-based tests for parsing and version comparison.

When in doubt, prefer hiding an update over offering a wrong or unverifiable one.

## Translations

The UI ships in English, Russian, German, French, Spanish and Polish. To add a language:

1. Copy `src/locales/en.json` to `src/locales/<code>.json` and translate the values (keep the keys, plural suffixes `_one`/`_other` and `{{placeholders}}` intact; set `meta.locale` to your code).
2. Register the language in `src/i18n.ts` (`SUPPORTED_LANGUAGES`, `resources`), in `crates/drivyn-core/src/settings.rs` (`SUPPORTED_LANGUAGES`, `LANGUAGE_SETTINGS`, `language_from_locale`) and in the Rust tray/notification strings in `src-tauri/src/background.rs`.
3. Run `pnpm check` and `pnpm test` — key parity is enforced; also add the locale to `src/i18n.test.ts`.

Keep translations natural; product and vendor names (Drivyn, NVIDIA, AMD, Intel, winget, Windows Update) stay as they are.

## Pull requests

- Keep pull requests focused; describe what changed and how you verified it.
- UI changes: attach a screenshot in light or dark theme.
- By contributing you agree that your contribution is licensed under the MIT License.
