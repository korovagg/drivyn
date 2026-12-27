# Drivyn v1 — Implementation Plan

## 1. Goal and definition of done

Drivyn is a lightweight Windows app (Tauri 2: Rust backend + React/TS frontend) that finds and installs updates for **drivers** (Windows Update + NVIDIA / AMD / Intel) and **software** (winget). It is a public open-source project on GitHub (MIT), released to a worldwide audience.

Done means, on clean Windows 10 22H2 and Windows 11:
- the exe starts with a single UAC prompt (`requireAdministrator`) and opens a window with "Drivers" and "Software" tabs and a "Check for updates" button;
- **Drivers**: driver updates are found from Windows Update and from the installed vendor hardware (NVIDIA GPU; AMD GPU + chipset; Intel GPU + Wi-Fi/Bluetooth + chipset); each item shows installed and available versions;
- **Software**: updates are found via `winget`; selected items install;
- before the first driver install of a job, Drivyn exports drivers (`pnputil /export-driver`) and makes a best-effort System Restore point, and shows the outcome to the user;
- installs run sequentially with per-item progress; one item failing does not abort the rest; at the end a reboot banner appears if a restart is needed;
- every operation is written to the log; errors are localized via error codes;
- **i18n works**: English (default/fallback) and Russian ship in v1, the system language is auto-detected, the language can be switched in the UI; log messages stay English;
- **self-update works**: a published newer GitHub Release is offered on startup / on manual check, verified with the Tauri updater signature, installed and the app relaunches;
- **distribution works**: the NSIS installer is attached to a GitHub Release with updater artifacts (`latest.json`, `.sig`), the release is built by GitHub Actions on a `v*` tag, and a winget manifest is prepared and submitted to `microsoft/winget-pkgs`;
- the repo is launch-ready: MIT `LICENSE`, English `README.md` (features, download, privacy/network endpoints, build instructions, disclaimer), `SECURITY.md`, `CONTRIBUTING.md`, issue/PR templates, CI workflow; no telemetry of any kind.

## 2. Out of scope for v1

- Tray, scheduled/background checks, notifications, autostart.
- Settings screen: exclusions, "WHQL only", cache cleanup, backup count — constants in code. (A compact language selector in the footer is the only "setting".)
- Microsoft Store apps, Chocolatey/Scoop, Realtek and other vendors, firmware/BIOS.
- Elevate-on-demand (single model: the whole exe always runs elevated).
- A "roll back driver" button in the UI: backups are made and the path is shown; restore is documented in README (`pnputil /add-driver <dir>\*.inf /install`).
- Telemetry, analytics, crash reporting — none, not even opt-in.
- Authenticode code signing in v1 (CI hook is prepared, signing is added later).
- Locales other than English and Russian in v1 (community PRs add them); README translations.
- Installers other than NSIS x64 (no MSI, portable zip, ARM64, Windows 7/8.1).

## 3. Key decisions

| Decision | Choice | Why |
|---|---|---|
| Driver sources | Windows Update Agent API + vendor adapters | The only official driver channel plus fresh vendor packages |
| Vendors in v1 | NVIDIA, AMD (GPU, chipset), Intel (GPU, Wi-Fi/BT, chipset) | Covers mainstream hardware; each vendor is an isolated adapter |
| Vendor install | Download from official URL → verify Authenticode → silent flag if documented (NVIDIA/Intel), otherwise vendor wizard (AMD expected) | Safe and does not depend on guessing magic switches |
| Software | `winget` CLI + own table parser | No usable machine-readable API from Rust: winget JSON output is still a draft (PR #6346), COM/WinRT API is awkward from Rust |
| Stack | Rust + Tauri 2 + React 19/TS (Vite, pnpm) | Lightest option with a decent UI: installer ~10 MB, WebView2 already in Windows |
| Privileges | `requireAdministrator` in the app manifest | Simplest for v1; no IPC between non-elevated and elevated parts |
| Install scope | NSIS `installMode: "perMachine"` → `%ProgramFiles%\Drivyn` + HKLM metadata | Matches `requireAdministrator` and winget `Scope: machine`; Tauri's default `currentUser` would silently install per-user into `%LOCALAPPDATA%` / `HKCU` |
| Driver safety | `pnputil` export + best-effort `Checkpoint-Computer`, keep last 3 snapshots | Fast, reliable, familiar to users |
| License | MIT | Permissive, simple, lowest friction for users and contributors |
| Languages | i18n from day one: English default/fallback + Russian; community adds more | Worldwide audience; user decision 2026-12-26 |
| Distribution | GitHub Releases (NSIS) + Tauri updater self-update + winget manifest | Zero infrastructure; fixes reach users quickly |
| Code signing | No Authenticode in v1; conditional signing step in CI | Free; SmartScreen reputation grows with downloads; hook is ready for later |
| Telemetry | None | Trust for an admin-level tool; README lists every network endpoint |

## 4. Architecture

### 4.1 Repository layout

```
src/                          # React + TS (Vite)
  lib/ipc.ts                  # typed invoke/listen wrappers; AppError code + params
  components/                 # table, tabs, log drawer, reboot banner, update banner, footer
  locales/en.json             # source of truth for all UI strings
  locales/ru.json             # Russian translation
  i18n.ts                     # i18next init, language detection, persisted choice
  lib/format.ts               # Intl-based size/date formatting
src-tauri/
  app.manifest                # requireAdministrator + Common-Controls v6
  build.rs                    # tauri_build::WindowsAttributes::new().app_manifest(include_str!("app.manifest"))
  tauri.conf.json             # identifier, window, CSP, bundle, plugins.updater
  capabilities/default.json   # core, updater:default, process:allow-restart
  src/
    main.rs, lib.rs           # Tauri setup, commands, events
    model.rs                  # UpdateItem, ItemKind, Source, InstallKind, results
    errors.rs                 # AppError { code: ErrorCode, params } — codes, not prose
    state.rs                  # AppState: last scan cache, job lock
    wua.rs                    # Windows Update Agent (COM)
    winget/{mod.rs, runner.rs, parse.rs}
    hardware.rs               # WMI: devices and installed versions
    vendors/{mod.rs, nvidia.rs, amd.rs, intel.rs}
    install.rs                # download, signature check, installer runner
    safety.rs                 # pnputil, restore point, retention
    reboot.rs                 # pending reboot detection
    paths.rs, log.rs
    tests/fixtures/           # real winget output, vendor JSON/HTML
scripts/                      # check-i18n.mjs, check-version.mjs
docs/                         # intel-dsa-feed.md, amd-pages.md, nvidia-lookup.md, winget-output.md,
                              # releasing.md, winget.md
packaging/winget/             # manifest templates (Korowin.Drivyn*.yaml)
.github/
  workflows/ci.yml            # lint + tests on PR/push
  workflows/release.yml       # tag v* -> draft GitHub Release + updater artifacts
  ISSUE_TEMPLATE/{bug_report.yml, feature_request.yml, config.yml}
  pull_request_template.md
LICENSE                       # MIT
README.md                     # English
SECURITY.md, CONTRIBUTING.md
```

### 4.2 Domain model and IPC contract

```rust
enum ItemKind { Driver, Software }
enum Source { WindowsUpdate, Nvidia, Amd, Intel, Winget }
enum InstallKind { WuaUpdate, Winget, VendorInstaller { interactive: bool } }

struct UpdateItem {
  id: String,                    // "wu:<UpdateID>:<Revision>" | "winget:<PackageId>"
                                 // | "nvidia:gpu" | "amd:gpu" | "amd:chipset" | "intel:<packageId>"
  kind: ItemKind,
  source: Source,                // serialized snake_case; translated via sources.<code>
  category: String,              // "gpu" | "wifi" | "bluetooth" | "chipset" | "software"; translated via categories.<code>
  name: String,                  // "NVIDIA GeForce RTX 4070", "Mozilla Firefox" — not translated
  installed_version: Option<String>,
  available_version: String,
  release_date: Option<String>,  // YYYY-MM-DD
  size_bytes: Option<u64>,
  details_url: Option<String>,
  install_kind: InstallKind,
}
```

Errors (Rust → frontend) are **codes, not sentences**:
```rust
#[derive(Serialize)]
struct AppError { code: ErrorCode, params: BTreeMap<String, String>, detail: Option<String> }

#[derive(Serialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum ErrorCode { WingetNotFound, WingetSpawnFailed, WuaNoNetwork, WuaServiceDisabled, WuaSearchFailed,
                 SourceUnavailable, DownloadFailed, SignatureInvalid, PnputilFailed, /* … */ }
```
Commands return `Result<T, AppError>`; the frontend renders `t('errors.' + code, params)` and, when present, appends `detail` (raw tool text such as winget output or an HRESULT — never translated). Rust `Display` for errors is English and used only in logs.

Commands:
- `check_updates(kind: Option<ItemKind>) -> ScanResult { items, source_errors: Vec<{source, error: AppError}> }` — sources are queried in parallel; one failing source does not fail the scan. Found items are stored in the `AppState` cache (id → descriptor: `IUpdate` for WUA, `PackageId` for winget, URL + args for vendors).
- `install_items(ids: Vec<String>) -> InstallSummary { results, reboot_required }` — resolves ids from the scan cache; never trusts frontend-supplied payloads.
- `reboot_now()`, `open_url(url)` (https + host allowlist only).

Events: `scan-progress { source, state }`, `job-progress { id, phase, percent?, code?, params?, detail? }` with phases `preparing | downloading | verifying | installing | done | failed | skipped`, `item-finished { id, status, error?: AppError }`. No localized text in events — only codes and params.

### 4.3 Flows

**Scan:** `check_updates` → `hardware.rs` (WMI) → in parallel `wua::search`, vendor adapters whose hardware is present, `winget list --upgrade-available` → normalize into `UpdateItem` → cache.

**Install** (one job at a time, `Mutex` in `AppState`; scanning and installing are mutually exclusive):
1. If any selected item is a driver — `safety.rs` once per job: export drivers, then System Restore point.
2. Items install sequentially (never two winget processes; drivers sequentially so nothing installs on top of a pending reboot).
3. After an item that reports a reboot requirement, the driver part of the job stops and `InstallSummary.reboot_required = true`.
4. At the end — `reboot.rs::pending_reboot()` check.

**Self-update:** on startup (after the window is shown, ~5 s delay, non-blocking) and from the footer "Check for updates" button, the frontend calls the Tauri updater plugin: `check()` → if a newer version exists, a non-modal banner "Drivyn X.Y.Z is available" with "Install and restart" / "Later". "Install and restart" → `downloadAndInstall(onProgress)` → `relaunch()`. Never installs silently; startup failures are logged only, manual-check failures are shown. Only stable releases are served (`releases/latest` ignores drafts and prereleases).

### 4.4 Directories

`%ProgramData%\Drivyn\`:
- `logs\drivyn.log` — rolling log (`tracing`), English, mirrored into the UI log drawer as raw text;
- `downloads\` — installer cache, cleaned after a successful install;
- `driver-backups\<yyyyMMdd-HHmmss>\` — `pnputil` export; keep the last 3 (`BACKUPS_TO_KEEP = 3`).

Frontend preferences (language choice): `localStorage` in the WebView2 profile.

### 4.5 Privileges and build

- `build.rs`: `tauri_build::try_build(Attributes::new().windows_attributes(WindowsAttributes::new().app_manifest(include_str!("app.manifest"))))`; the manifest contains `<trustInfo>` with `requireAdministrator` **and** the `Microsoft.Windows.Common-Controls` v6 dependency (dialogs break without it; "duplicate resource" is known when the manifest is stripped).
- `tauri.conf.json`: productName `Drivyn`, version 0.1.0, identifier `win.korowin.drivyn`, publisher `Korowin`, copyright `Copyright © 2026 Korowin`, window ~920×640 (min 760×520), CSP `default-src 'self'` (plus `ipc: http://ipc.localhost`), no network from the webview — all HTTP lives in Rust and the updater plugin.
- **Installer scope is per-machine.** Tauri's NSIS default is `currentUser` (installs into `%LOCALAPPDATA%`, metadata in `HKCU`), which contradicts the `requireAdministrator` exe and the machine-scope winget manifest. Set it explicitly:
  ```json
  "bundle": {
    "targets": ["nsis"],
    "windows": { "nsis": { "installMode": "perMachine" } }
  }
  ```
  `perMachine` compiles the installer with `RequestExecutionLevel admin`, installs to `%ProgramFiles%\Drivyn` (`$PROGRAMFILES64\Drivyn` on x64) and writes installer/uninstall metadata under `HKLM` (uninstall entry under `HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\*`), matching winget `Scope: machine`. `both` is not used (it adds a per-user choice that conflicts with the elevated model). The updater ships the same per-machine NSIS installer, so self-updates keep the machine-wide install.
- Capabilities: `core:default`, `updater:default`, `process:allow-restart`.
- Plugins: `tauri-plugin-updater`, `tauri-plugin-process` (for `relaunch`), `tauri-plugin-opener` or a custom `open_url` command (https allowlist).
- Basic keyboard/focus handling and `aria` for tabs and the table.

## 5. Source contracts

### 5.1 Windows Update Agent (`wua.rs`)

- Crate `windows`, features `Win32_System_UpdateAgent`, `Win32_System_Com`; COM initialized in the same thread (`spawn_blocking` + `CoInitializeEx` STA).
- `CoCreateInstance(UpdateSession)` → `CreateUpdateSearcher()`; `ClientApplicationID = "Drivyn"`, `Online = true`, **leave ServerSelection at default** (do not touch WU policies and do not silently register Microsoft Update); criteria `IsInstalled=0 and IsHidden=0 and Type='Driver'`.
- `IUpdate` mapping: `Title` → name, `DriverClass` → category, `DriverManufacturer`/`DriverProvider`/`DriverModel`, `DriverVerDate` (OLE date → date), `MaxDownloadSize`; id = `wu:` + `Identity.UpdateID` + `:` + `Identity.RevisionNumber`. Keep the `IUpdate` object in the cache.
- Install: `IUpdateCollection` → `CreateUpdateDownloader().Download()` (`ResultCode == 2`), then `CreateUpdateInstaller().Install()` → `GetUpdateResult(i)` (`ResultCode`, `HResult`, `RebootRequired`) plus the installer-level `IUpdateInstaller::RebootRequired`.
- All HRESULT errors map to `ErrorCode` values in one place (no network, service disabled by policy, indexing in progress, etc.).

### 5.2 winget (`winget/`)

- Locate: `%LOCALAPPDATA%\Microsoft\WindowsApps\winget.exe`, fallback `Get-Command winget`. Missing → `WingetNotFound`; the Software tab shows the localized message (needs App Installer, Windows 10 1809+).
- Scan: `winget list --upgrade-available --disable-interactivity --accept-source-agreements`; every `Process` uses `CREATE_NO_WINDOW`. Capture output **as bytes** and detect the encoding (UTF-8 / UTF-16LE / OEM cp866) — verify on ru-RU. The host system locale is independent of the Drivyn UI language.
- `parse.rs`: find the separator line (`---`), derive column boundaries from it; use headers only as a hint for known locales (en, ru). Expected columns: Name, Id, Version, Available, [Source]. Log unparsed lines; never swallow them. Fixtures: ru-RU, en-US, empty output, "No installed package found", pinned/`Unknown` rows.
- Install: `winget upgrade --id <Id> -e --source winget --silent --accept-package-agreements --accept-source-agreements --disable-interactivity`; stdout/stderr streamed line by line into the log and into `detail`; exit code 0 = success; "already upgraded / no applicable update / pinned" codes → `skipped`, anything else → `failed` with the exit-code table in one place.

### 5.3 Vendor adapters (`vendors/`)

```rust
trait VendorSource: Send + Sync {
    fn id(&self) -> Source;
    async fn detect(&self, hw: &Hardware, http: &Http) -> Vec<DetectedDevice>;
    async fn offers(&self, device: &DetectedDevice, http: &Http) -> Result<Vec<Offer>, AppError>;
    fn host_allowlist(&self) -> &'static [&'static str];
}

struct Offer {
    category: String, name: String,
    installed_version: Option<String>, available_version: String,
    download_url: String, size_bytes: Option<u64>, details_url: Option<String>,
    sha1: Option<String>,                 // when the feed provides it
    silent_args: Option<Vec<String>>,     // only documented by vendor / present in feed
    interactive: bool,                    // vendor wizard expected
}
```

- **NVIDIA.** `lookupValueSearch.aspx` (GPU name → `psid`/`pfid`) → `AjaxDriverService.php?func=DriverManualLookup&psid=…&pfid=…&osID=57&languageCode=1033&isWHQL=1&dch=1&sort1=0&numberOfResults=1` → `IDS[0].downloadInfo.{Version, DownloadURL, ReleaseDateTime, DownloadURLFileSize}`. Installed version: `Win32_VideoController.DriverVersion` (e.g. `32.0.15.6094` → marketing `560.94`) via a dedicated normalization function with tests. WHQL/DCH only. Hosts: `*.nvidia.com`, `gfwsl.geforce.com`; download host `us.download.nvidia.com` (send Referer if required).
- **Intel.** `GET https://dsadata.intel.com/data/en` → zip (`X-DSA-Version`, `X-DSA-Hash` headers — cache the extracted data by hash) → `software-configurations.json`. **Spike first**: document the schema in `docs/intel-dsa-feed.md` and keep a trimmed fixture. Match hardware via DSA `DetectionValues` (GPU / Wi-Fi / Bluetooth / chipset); packages on `downloadmirror.intel.com`, SHA1 and install arguments from the feed. Do not naively compare package version (e.g. Wi-Fi `24.80.0`) with device driver version (`24.90.0.3`) — follow the feed's own compatibility data.
- **AMD GPU.** Scrape `https://www.amd.com/en/support/download/drivers.html` → link `drivers.amd.com/…/amd-software-adrenalin-edition-<ver>-minimalsetup-…exe` (version from URL). Installed version: `RadeonSoftwareVersion` in the display class key, fallback `HKLM\SOFTWARE\AMD\CN`, then `DriverVersion`. Numeric tuple comparison. Install is expected to be interactive (`interactive: true`).
- **AMD chipset.** Scrape the AMD product/release-notes page; spike: find a stable URL and how to read the installed chipset version from the registry. If the installed version cannot be determined — do not list the item.
- Any adapter returns `ErrorCode::SourceUnavailable` (+ `detail`) on an unrecognized page/response; the UI shows "Could not check <vendor>" and the rest works.
- Be polite to vendor sites: a scan makes one request per needed page per adapter (in-memory cache within a scan), 15 s timeout, identifying `User-Agent: Drivyn/<version> (+https://github.com/korovagg/drivyn)`.

### 5.4 Hardware (`hardware.rs`)

Through the `wmi` crate, selecting only needed fields:
- `Win32_VideoController` (Name, DriverVersion, DriverDate, PNPDeviceID);
- `Win32_PnPSignedDriver` (DeviceName, DeviceClass, DriverProviderName, DriverVersion, DriverDate, InfName, HardwareID) for `Net`/`Bluetooth`/`System`/`Display`;
- `Win32_Processor.Manufacturer` — AMD/Intel platform.

Result: `Hardware { gpus, wifi, bluetooth, chipset }`, used by adapters and for installed versions.

### 5.5 Download and install (`install.rs`)

- https only, hosts from the adapter's `host_allowlist`; redirects only within the allowlist.
- Save to `downloads\<id>.exe`; check size; verify SHA1 when the feed provides one; delete after a successful install.
- **Authenticode**: `WinVerifyTrust` (`Win32_Security_WinTrust`) + certificate subject must contain the expected vendor (`NVIDIA Corporation`, `Advanced Micro Devices, Inc.`, `Intel Corporation`). Failure → `SignatureInvalid`, installer never started.
- Run: `CREATE_NO_WINDOW`; exit codes 0 → success, 3010/1641 → success + reboot, anything else → `failed` with the code. NVIDIA — `-s -noreboot` (verify with the real installer); Intel — arguments from the feed; AMD — `interactive: true`: the UI shows a localized message that the vendor installer was launched and waits for process exit.

### 5.6 Safety (`safety.rs`)

- `pnputil /export-driver * <dir>`; dir = `driver-backups\<ts>`; on success rotate to 3. **Export failure cancels the driver part of the job** (`PnputilFailed`; software still installs).
- `powershell.exe -NoProfile -NonInteractive -Command "Checkpoint-Computer -Description 'Drivyn' -RestorePointType MODIFY_SETTINGS"`; failure (System Protection off, 24-hour throttle) is non-fatal: the reason goes into `SafetyReport.warnings` as codes and is shown in the UI.
- `SafetyReport { backup_dir, restore_point: Created | AlreadyExists | Failed(code), warnings }`.

### 5.7 Reboot (`reboot.rs`)

`pending_reboot()`: `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending`, `…\WindowsUpdate\Auto Update\RebootRequired`, `…\Session Manager\PendingFileRenameOperations` + flags from install results.

## 6. Internationalization (i18n)

- Libraries: `i18next` + `react-i18next`. Dictionaries: `src/locales/en.json` (source of truth) and `src/locales/ru.json`; one file per locale, nested namespaces `common`, `tabs`, `scan`, `items`, `categories`, `sources`, `install`, `safety`, `reboot`, `updater`, `errors`.
- Language selection: saved choice in `localStorage['drivyn.lang']` → `navigator.language` (first two letters; WebView2 reports the Windows display language) → `en`; `fallbackLng: 'en'`; `supportedLngs: ['en', 'ru']`. A compact language selector (`English`, `Русский`) lives in the footer and persists the choice immediately.
- No concatenated sentences and no user-facing string literals in components or Rust: UI text only via `t('…')`; Rust only returns `ErrorCode` + params. Logs stay English regardless of UI language.
- Plurals via i18next (`_one`/`_few`/`_many`/`_other` where needed); sizes/dates via `Intl` in `src/lib/format.ts` (tested for `en` and `ru`).
- `scripts/check-i18n.mjs` (run in `pnpm test` and CI): recursive key parity between `en.json` and `ru.json`, no empty values, valid JSON, no unused keys in `en.json`.
- Community translations: `CONTRIBUTING.md` → "Translations": copy `en.json` to `<lang>.json`, register the locale in `src/i18n.ts`, pass the parity test.
- Not translated: vendor/product names, versions, raw tool output (`detail`), log lines.

## 7. Release, distribution and open-source hygiene

### 7.1 GitHub repository and naming

Naming (decided 2026-12-26; availability checked the same day — GitHub user `korovagg` exists and has no `drivyn` repo; `manifests/k/Korowin` is free in `microsoft/winget-pkgs`):
- GitHub owner/repo: **`korovagg/drivyn`** → `https://github.com/korovagg/drivyn`.
- Tauri bundle identifier: **`win.korowin.drivyn`** — reverse-DNS of the owned domain `korowin.win`, the same namespace as the author's `win.korowin.*` packages. Deliberately independent of the GitHub handle (a GitHub username can change; the domain is the author's stable namespace), and `io.github.<owner>.*` would be misleading because the GitHub handle is `korovagg`, not `korowin`.
- winget: PackageIdentifier **`Korowin.Drivyn`**, `Publisher: Korowin` in the locale manifest.
- Product metadata: `bundle.publisher: "Korowin"`, `bundle.copyright: "Copyright © 2026 Korowin"`, homepage/support = the GitHub repo.

- Public repo `https://github.com/korovagg/drivyn`. `git init` in Phase 0; default branch `main`.
- `LICENSE`: MIT, `Copyright (c) 2026 Korowin`.
- `README.md` (English): what Drivyn is, screenshots, features, download (GitHub Releases; winget after manifest merge), system requirements, how it works, **Privacy & network endpoints** (complete list: `dsadata.intel.com`, `downloadmirror.intel.com`, `www.amd.com`, `drivers.amd.com`, `www.nvidia.com`/`gfwsl.geforce.com`, `us.download.nvidia.com`, `github.com`/`githubusercontent.com` for updates; plus note that `winget` and Windows Update use their own Microsoft endpoints; no telemetry, no accounts), safety notes (backups, restore point, how to restore a driver from backup), build-from-source, contributing link, disclaimer ("not affiliated with NVIDIA, AMD, Intel or Microsoft; drivers are installed at your own risk; MIT, no warranty"), license.
- `SECURITY.md`: report vulnerabilities via GitHub Security Advisories (private), supported versions, scope.
- `CONTRIBUTING.md`: dev setup, checks (`pnpm typecheck`, `pnpm test`, `cargo test`, `cargo clippy`), how to add a vendor adapter, how to add a translation, PR expectations.
- `.github/ISSUE_TEMPLATE/bug_report.yml` (asks for Windows version, Drivyn version, vendor hardware, log excerpt from `%ProgramData%\Drivyn\logs\drivyn.log`), `feature_request.yml`, `config.yml`; `pull_request_template.md`.
- `.gitignore` (node_modules, dist, target, .env, keys), `.gitattributes` (LF).

### 7.2 CI (`.github/workflows/ci.yml`)

- Triggers: `pull_request`, `push` to `main`. Runner `windows-latest`.
- Steps: checkout; setup pnpm + Node LTS + Rust stable (with cargo/pnpm caches); `pnpm install --frozen-lockfile`; `pnpm typecheck`; `pnpm test` (vitest + `check-i18n` + `check-version`); `cargo fmt --check`; `cargo clippy --all-targets -- -D warnings`; `cargo test` (unit tests only; no admin/network needed).

### 7.3 Self-update configuration

- `tauri.conf.json`: `bundle.createUpdaterArtifacts: true`; `bundle.windows.nsis.installMode: "perMachine"` (same per-machine installer as the regular release, so updates keep `%ProgramFiles%\Drivyn` + HKLM metadata); `plugins.updater.pubkey` = content of the generated public key; `plugins.updater.endpoints` = `["https://github.com/korovagg/drivyn/releases/latest/download/latest.json"]`.
- Keys: generated once with `pnpm tauri signer generate -w <path>`; private key → GitHub secret `TAURI_SIGNING_PRIVATE_KEY` (+ `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`), offline backup of the private key (losing it means installed copies cannot verify future updates); public key committed in config.
- JS: `@tauri-apps/plugin-updater` (`check()`, `downloadAndInstall(cb)`) + `@tauri-apps/plugin-process` (`relaunch()`).

### 7.4 Release workflow (`.github/workflows/release.yml`)

- Trigger: push of tags `v*`; `permissions: contents: write`.
- Steps: checkout; setup toolchains; `pnpm install --frozen-lockfile`; `node scripts/check-version.mjs` (tag == `package.json` == `tauri.conf.json` == `Cargo.toml`); the same checks as CI; optional Authenticode hook — runs only when `secrets.WINDOWS_CERTIFICATE` / `WINDOWS_CERTIFICATE_PASSWORD` are configured (decode pfx, sign app exe and NSIS installer; documented in `docs/releasing.md`, disabled in v1); `tauri-apps/tauri-action` with `tagName: v__VERSION__`, `releaseName: Drivyn v__VERSION__`, `releaseDraft: true`, `prerelease: false`, env `GITHUB_TOKEN`, `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
- Output of a run: draft GitHub Release with `Drivyn_<ver>_x64-setup.exe`, its `.sig`, and `latest.json` (generated by tauri-action). Publishing the draft is manual (runbook `docs/releasing.md`: verify artifacts, publish, confirm `latest.json` is reachable at `releases/latest/download/latest.json`, update winget).
- Versioning: SemVer `MAJOR.MINOR.PATCH`, tag `vX.Y.Z`.

### 7.5 winget manifest

- Package identifier `Korowin.Drivyn` (publisher segment `Korowin`, free in `microsoft/winget-pkgs` as of 2026-12-26; re-check right before the first submission), `Publisher: Korowin`; InstallerType `nullsoft`; InstallerUrl = the GitHub release asset; InstallerSha256 from the release; `Scope: machine` — consistent with the `perMachine` NSIS installer the URL points to (Program Files + HKLM metadata; the machine-scope install runs elevated and shows UAC); default NSIS silent switches; manifest schema v1.10 (or current); locale `en-US`.
- `packaging/winget/` holds templates; `docs/winget.md` explains how to generate/validate (`wingetcreate validate`, `winget install --manifest`) and submit a PR to `microsoft/winget-pkgs` (via `wingetcreate submit`/Komac). First submission right after the first public release; each later release updates the manifest (manual per runbook; automation optional later).

## 8. Tasks in order

**Phase 0. Skeleton and repository**
1. `git init`; `LICENSE` (MIT), `.gitignore`, `.gitattributes`, README skeleton. — Verify: repo initializes, `LICENSE` present.
2. Scaffold pnpm + Vite + React + TS in `src/`, `src-tauri/` (Tauri 2); `tauri.conf.json` with `bundle.targets: ["nsis"]` and `bundle.windows.nsis.installMode: "perMachine"`. — Verify: `pnpm tauri dev` opens the window; `pnpm tauri build` produces the NSIS installer; installing it on a VM lands in `%ProgramFiles%\Drivyn` and writes the uninstall entry under `HKLM` (nothing for Drivyn under `%LOCALAPPDATA%\Programs` or `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\*`).
3. `build.rs` + `app.manifest` (requireAdministrator + Common-Controls). — Verify: launching the exe triggers UAC; without elevation it does not start.
4. `paths.rs`, `log.rs`, `errors.rs` (`AppError`, `ErrorCode` skeleton). — Verify: the log file is created with a startup record.
5. i18n base: `i18next`/`react-i18next` init, `en.json`/`ru.json` skeletons, language detection + selector stub in the footer, `scripts/check-i18n.mjs` test. — Verify: switching EN/RU changes UI labels; parity test fails on a missing key.
6. Check scripts: `pnpm typecheck`, `pnpm test` (vitest + i18n parity + version check), `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`; `.github/workflows/ci.yml`. — Verify: CI green on the first push.

**Phase 1. Contract and UI skeleton**
1. `model.rs`, `state.rs`, `check_updates` command (stub), events (codes only).
2. `ipc.ts`, tabs, table, checkboxes, per-row progress, log drawer, reboot banner, footer (version, language selector, "Check for updates" placeholder). — Verify: with mock data the UI renders and updates item statuses; all labels via `t()`.

**Phase 2. Software (winget) — first end-to-end slice**
1. `winget/runner.rs`: locate, run with flags, decode output, timeout, exit code.
2. `winget/parse.rs` + fixtures (ru/en/empty/errors). — Verify: `cargo test winget`.
3. Software scan + `WingetNotFound` state.
4. Install: `winget upgrade`, stream lines to log/`detail`, exit-code mapping to `ErrorCode`/`skipped`. — Verify: update a real package (e.g. 7-Zip) on the test machine; UI shows localized statuses in EN and RU.

**Phase 3. Windows Update drivers**
1. `wua::search` → `UpdateItem`, keep `IUpdate` in the cache.
2. `wua::install`: download → install → results and `RebootRequired`.
3. HRESULT → `ErrorCode` mapping. — Verify: on a machine with an optional driver update from WU, the scan lists it, install succeeds, statuses and reboot flag are correct.

**Phase 4. Hardware and safety**
1. `hardware.rs`. — Verify: GPU/Wi-Fi/BT/chipset list and versions match `Get-CimInstance Win32_PnPSignedDriver` / `Win32_VideoController`.
2. `safety.rs`. — Verify: backup folder contains `.inf` files, report is correct; with System Protection off — a warning, no crash.
3. `install.rs`: downloader (allowlist, size, SHA1), signature check, installer runner; unit tests for URL validation and exit-code parsing.
4. Driver job orchestration: safety once → sequential installs → `reboot.rs`.

**Phase 5. Vendor adapters**
1. Spikes (results in `docs/`, responses saved as fixtures): `intel-dsa-feed.md`, `amd-pages.md`, `nvidia-lookup.md`.
2. NVIDIA: lookup + offers + version normalization; tests.
3. Intel: feed → offers for GPU/Wi-Fi/BT/chipset via `DetectionValues`; tests.
4. AMD GPU: scrape + registry version; tests.
5. AMD chipset: scrape + installed version; tests; skip when undetectable.
6. Combine all sources in `check_updates` (parallel, partial errors). In v1 overlapping WU/vendor items are both shown with a source badge (nothing hidden).
7. Interactive AMD install: UI message (localized) and wait for process exit.

**Phase 6. UI integration, full i18n, self-update UI**
1. Real data; states "scanning / empty / source error / no winget" — all localized.
2. Reboot banner + "Restart now" button.
3. `open_url` with https allowlist for "Details" and release-notes links.
4. i18n completion: every UI string via `t()`; complete `ru.json`; every `ErrorCode` has `errors.<code>` in both locales; parity test green; `format.ts` tests for en/ru.
5. Updater UI: startup check (~5 s after show, silent on failure), update banner (version, "Install and restart", "Later", download progress), footer "Check for updates" (shows "up to date" / localized error), release-notes link.
6. Keyboard/focus basics, `aria` for tabs and the table; footer with version, license link, language selector.

**Phase 7. Release engineering and launch prep**
1. Updater config: `pnpm tauri signer generate`, public key into `tauri.conf.json`, endpoint, `createUpdaterArtifacts: true`; keep `bundle.windows.nsis.installMode: "perMachine"` (the updater artifact is the same per-machine installer); capabilities `updater:default` + `process:allow-restart`. — Verify: `pnpm tauri build` with `TAURI_SIGNING_PRIVATE_KEY` emits `.sig` and updater artifacts.
2. `.github/workflows/release.yml` (tag trigger, version check, checks, conditional Authenticode hook, tauri-action draft release). — Verify: pushing a test tag produces a draft with exe + `.sig` + `latest.json`; the release installer installs per-machine (`%ProgramFiles%\Drivyn`, HKLM uninstall entry).
3. Repo docs & templates: full `README.md` (including Privacy & network endpoints, restore-from-backup, disclaimer), `SECURITY.md`, `CONTRIBUTING.md` (incl. translations), issue templates, PR template.
4. `docs/releasing.md` runbook (bump version in 3 files, tag, verify draft, publish, winget update); `docs/winget.md` + `packaging/winget/` templates; submit the manifest to `microsoft/winget-pkgs` after the first public release. — Verify: `winget install <PackageIdentifier>` works on a clean VM.
5. Update-path E2E: publish v0.1.0 → install on a VM → bump to v0.1.1 → publish → installed 0.1.0 offers the update, verifies the signature, updates and relaunches; the updated install is still in `%ProgramFiles%\Drivyn` with the HKLM uninstall entry (machine scope preserved).
6. Pre-launch checks: re-check the "Drivyn" name/trademark; confirm the naming values (`korovagg/drivyn`, `win.korowin.drivyn`, `Korowin.Drivyn`, copyright holder `Korowin`) are unchanged and available (GitHub repo name, winget `manifests/k/Korowin`).

**Phase 8. Acceptance**
1. CI green: `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, `pnpm typecheck`, `pnpm test` (incl. i18n parity, version check).
2. Clean VM matrix: Win10 22H2 and Win11; English and Russian Windows display languages (UI auto-detects language; winget output parsed under both system locales); scan → install winget package → install WU or vendor driver → backup + restore point → reboot banner.
3. Install scope, both paths: the published GitHub Release installer (SmartScreen warning expected and documented) and `winget install <PackageIdentifier>` each install per-machine — files in `%ProgramFiles%\Drivyn`, uninstall entry under `HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\*`, nothing for Drivyn in `%LOCALAPPDATA%\Programs` or `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\*`; `winget list` shows Drivyn as installed, `winget uninstall` removes it cleanly.
4. Tag `v0.1.0` → release workflow → publish draft → `latest.json` reachable from `releases/latest/download/`.

## 9. Validation

- **Unit (no network):** winget parser and encoding; NVIDIA/AMD/Intel version normalization; URL and redirect allowlist; Intel/AMD/NVIDIA feed mapping; `pnputil` and `Checkpoint-Computer` argument construction; `pending_reboot` against fixture keys; i18n key parity and no empty values; version consistency script.
- **Integration (real machine, not in CI):** `winget list` under ru-RU and en-US Windows (encoding, no Id truncation); WUA search; WMI enumeration; `pnputil /export-driver`.
- **Release dry-run:** tag → draft release → artifacts `exe`, `.sig`, `latest.json` present and valid; publish → update offered to an older installed version.
- **Install scope (VM, manual):** direct NSIS install, `winget install` and a self-update all end in `%ProgramFiles%\Drivyn` with an `HKLM` uninstall entry; no per-user (`%LOCALAPPDATA%`, `HKCU`) artifacts remain.
- **Adapter done-criterion:** on a machine with that hardware the item appears if and only if the vendor/DSA considers the version newer; installation succeeds or the vendor wizard opens correctly.
- **Localization done-criterion:** every screen has no hardcoded strings; switching EN↔RU changes all text including errors and banners; logs stay English.

## 10. Risks and mitigations

- **AMD and Intel are unofficial sources** (HTML scraping, undocumented DSA feed) → isolated in adapters, failure yields `SourceUnavailable`, scan continues; spikes and fixtures are mandatory; fallback "open download page" link.
- **Vendor sites rate-limiting or blocking many users** → one request per needed page per scan, in-memory cache, timeouts, identifying User-Agent, no retries storm.
- **winget text output** (locale, encoding, changing columns) → positional parser based on the separator line, fixtures, source error instead of garbage on parse failure.
- **Corporate WU policies (WSUS)** may not offer drivers → show a source error, never change policies.
- **Installer requires a reboot between steps** → the driver part stops after the first item with a reboot flag and offers a reboot.
- **Elevation by a different admin account** → winget would see that admin's packages; accepted assumption (target user is a local administrator).
- **WebView2 missing (LTSC)** → Tauri's default bootstrapper.
- **Antivirus/Defender reacting to driver installs** → signed vendor installers only, Authenticode checked before launch.
- **Unsigned installer → SmartScreen "Windows protected your PC"** → expected in v1; documented in README ("More info → Run anyway"), winget install bypasses the browser path, Authenticode hook ready for later; never advise disabling Defender.
- **Install-scope mismatch** (NSIS defaults to `currentUser` → `%LOCALAPPDATA%`/`HKCU`, while the exe is elevated and the winget manifest says `Scope: machine`) → `bundle.windows.nsis.installMode: "perMachine"` is set explicitly in `tauri.conf.json` from Phase 0 and re-checked in Phases 7–8 on a VM for direct install, `winget install` and self-update (Program Files + HKLM).
- **Losing the updater private key** → existing installs can no longer verify new updates; offline backup of the key, secret restricted to the release environment, rotation procedure in `docs/releasing.md` (new pubkey ships in a manual release).
- **Update check blocked (GitHub unreachable)** → non-fatal; app keeps working; manual download link in README.
- **Translation drift** → parity test in CI; community locale PRs reviewed; English fallback for missing keys.
- **Name/trademark collision** → quick search (2026-12-26) found no existing "Drivyn" app; re-check before launch; disclaimer in README.
- **winget-pkgs validation delay** → README lists GitHub Releases as the primary source; winget is a bonus channel.

## 11. Assumptions and working agreements

- Naming: GitHub `korovagg/drivyn`; Tauri identifier `win.korowin.drivyn` (reverse-DNS of the owned domain `korowin.win`, not derived from the GitHub handle); winget `Korowin.Drivyn` with `Publisher: Korowin`; copyright holder `Korowin`.
- **Language: English is the default for every deliverable** (code, identifiers, docs, README, logs, commit messages, release notes). Russian exists as a UI locale. If a default is unclear, ask the user instead of assuming.
- Windows 10 1809+ / Windows 11, x64; the user is a local administrator and UAC elevates the same user.
- Data lives in `%ProgramData%\Drivyn`; keep the 3 latest driver backups.
- `pnputil` export failure cancels the driver part of the job; a restore-point failure is only a warning.
- Overlapping WU and vendor items are both shown, with a source badge.
- No telemetry or crash reporting in v1, not even opt-in.
- Self-update: stable channel only; checked on startup and manually; the user confirms installation; never silent.
- Install scope: per-machine only (`bundle.windows.nsis.installMode: "perMachine"`): `%ProgramFiles%\Drivyn`, HKLM metadata, matching winget `Scope: machine`. No per-user install mode in v1; self-updates launch the same per-machine installer from the already-elevated app and keep the scope.
- Releases: SemVer `vX.Y.Z` tags; the workflow builds a draft; the maintainer publishes manually.
- No Authenticode signing in v1; the CI signing step is added, documented and dormant until certificate secrets exist.
- Network/antivirus filtering is the host's concern; downloads only from allowlisted official vendor hosts.

## 12. Implementation notes (as built, 2026-12-26)

- **Crate split:** all logic lives in `crates/drivyn-core` (lib `drivyn_core`); `src-tauri` is a thin Tauri shell (`src-tauri/src/commands.rs`, `lib.rs`, `main.rs`). Reason: the Tauri binary embeds the `requireAdministrator` manifest, so its test harness cannot start from a non-elevated shell (`os error 740`). Unit tests run with `cargo test --manifest-path crates/drivyn-core/Cargo.toml --lib` (85 unit tests + 7 live `#[ignore]` tests); clippy/fmt run for both crates.
- **Authenticode signer check (advisor fix):** the certificate `CN`/`O` attributes are parsed from the subject DN and must *exactly* equal the vendor's legal name (`NVIDIA Corporation`; `Advanced Micro Devices, Inc.` or `Advanced Micro Devices`; `Intel Corporation`). Substring aliases like `AMD`/`Intel` are gone — lookalike subjects (`Intellex Systems LLC`, `Amdadul Karimov`, `NVIDIA Corporation Employees`) are rejected by tests.
- **Version check** covers four files: `package.json`, `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml`, `crates/drivyn-core/Cargo.toml` (the core crate owns the `User-Agent` version).
- **winget parser** is a hybrid: header token positions give the tail columns (Version/Available/Source), the prefix before Version is split at its last whitespace into `Name… Id` (ids may contain `+`), and rows that fail validation fall back to cell splitting on 2+ spaces (`docs/winget-output.md`). The real capture is UTF-8; `decode_console_bytes` keeps a UTF-16/OEM fallback.
- **WUA:** `IUpdate` objects are not cached (COM interfaces are `!Send`); the scan cache stores `UpdateID` + `RevisionNumber` and the installer re-runs the same search to pick the update. `IWindowsDriverUpdate.DriverVerDate` is converted to `YYYY-MM-DD`; version is parsed from the title or falls back to the date.
- **Vendor adapters:** NVIDIA (lookup XML + AjaxDriverService JSON; live-verified on the dev machine: GTX 1060 6GB, installed 582.78, up to date); Intel (DSA feed zip; live-parsed: 34 configurations, GFX/Wi-Fi/BT filtered); AMD (page scraping + registry; live-verified chipset offer 7.09.23.2230 → 8.11.26.148). `www.amd.com` rejects non-browser user agents, so AMD pages use `Chrome/131… Safari/537.36 Drivyn/<version>` (`docs/amd-pages.md`).
- **WMI quirk:** `Win32_PnPSignedDriver.HardWareID` can arrive as a single string; deserialization accepts string or array.
- **Updater key:** generated at `%USERPROFILE%\.tauri\drivyn.key` (+ `.pub`); the public key is in `tauri.conf.json`; the private key is NOT in the repository and must be added to GitHub secrets (`TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`) and backed up.
- **i18n:** 111 keys in `en.json`/`ru.json` with a parity test and an ErrorCode-coverage check (`scripts/check-i18n.mjs`); counts are phrased without plural suffixes to keep key parity across languages.
- **Still manual before launch:** push the repo to GitHub (`korovagg/drivyn`), add secrets, test the installer on clean VMs (per-machine check: `%ProgramFiles%\Drivyn` + HKLM uninstall entry, direct install / `winget install` / self-update), submit `Korowin.Drivyn` to `microsoft/winget-pkgs`, tag `v0.1.0`.

## 13. Post-test fixes (user testing, 2026-12-27)

The user ran the app on an AM4 B550 / Ryzen 5 5600 / GTX 1060 machine and reported four issues; all four are fixed:

1. **AMD chipset "Details" link went to the AM5 B650 page.** `chipset_page_for_cpu` now selects the page from the CPU model: Ryzen 1000–5000 / Athlon → `chipsets/am4/b550.html`, Ryzen 7000/9000 → `chipsets/am5/b650.html`, fallback AM5 (same package on both pages; verified live that the offer's `details_url` is the AM4 page on the development machine).
2. **Winget failure showed no concrete reason and a raw negative code.** Failed exit codes are mapped to specific `ErrorCode`s (`WingetPackageInUse`, `WingetDiskFull`, `WingetNoNetwork`, `WingetBlockedByPolicy`, `WingetRebootBeforeInstall`), the generic `winget_install_failed` carries the code as `0x8A150101`-style hex in `params.code`, the winget output tail is kept in `detail` (1200 chars) and rendered as a readable block under the failed pill.
3. **Restart banner appeared after ordinary program updates (and after failed ones).** Cause: `install_items` OR-ed the job result with `pending_reboot()`, which is true whenever Windows already had any pending restart (`PendingFileRenameOperations`, CBS, WU). Now the banner is driven by explicit per-item restart flags (installer 3010/1641, winget reboot codes, WUA `RebootRequired`), plus a pending-restart state that *newly appears* during the job (`pending_before == false && pending_after == true`). A pre-existing pending restart is logged but not attributed to the update.
4. **Only updatable items were listed.** Added `UpToDateItem` to `ScanResult.upToDate`: vendor adapters return `VendorCheck { offers, up_to_date }` (NVIDIA up-to-date driver, AMD chipset/Adrenalin current, Intel packages matching hardware with installed ≥ feed version) and winget adds a second `winget list` inventory call (`parse_installed_rows`, only `Source = winget` packages not in the updates list). The UI shows an "Up to date · N" section under the updates (disabled checkboxes, installed/latest versions) and moves successfully installed items into it immediately, so an updated package disappears from the update list without a manual re-scan. Tabs keep update counts; the action bar shows "Updates found: N · Up to date: M".

5. **Advisor follow-up (empty `{{code}}`):** `winget_install_failed` and `installer_failed` interpolate `{{code}}`, so every path that returns them must carry `params.code`. `winget_failure_error(Some(code), tail)` sets the hex HRESULT (e.g. `0x8A150101`) and `winget_failure_error(None, tail)` sets `"unknown"`; `install.rs` does the same for a missing installer exit code. Timeouts got dedicated codes instead: `WingetTimeout` and `InstallerTimedOut` with their own localized messages. Covered by the `failure_error_always_carries_a_code_param` test.

Verification after the fixes: `cargo fmt`/`clippy -D warnings` clean on both crates; `drivyn-core` unit tests **93 passed, 0 failed, 8 ignored**; all 8 live ignored tests pass (NVIDIA now returns 1 up-to-date entry 582.78 → 582.78; AMD chipset offer details URL = `.../chipsets/am4/b550.html`; winget inventory 223 installed rows, 94 winget-source; 29 upgradable after the user updated WizTree); `pnpm check` (121 keys, 2 locales), `pnpm typecheck`, `pnpm test` (10), `pnpm build` OK; NSIS installer rebuilt with the updater key.

## 16. Post-0.1.0 user testing → 0.1.1 (2026-12-27)

User tried 0.1.0 (settings dialog, AMD chipset update) and asked for four changes; all shipped in **0.1.1**:

1. **Settings hints removed** (screenshot red boxes): `settings.themeHint` / `settings.languageHint` keys and `setting-hint` paragraphs deleted (134 keys left).
2. **Data moved next to the exe.** `paths::data_dir()` = `DRIVYN_DATA_DIR` override or the folder containing the running executable (`exe_dir()`), not `%ProgramData%\Drivyn`. Installed app: `C:\Program Files\Drivyn\{logs,downloads,driver-backups}\…`; portable/dev runs write next to `drivyn.exe`. Old `C:\ProgramData\Drivyn` is no longer used. README/SECURITY/CONTRIBUTING/issue template updated.
3. **AMD download fix.** The chipset download failed with `Сетевой запрос не удался … Download-Incomplete.html`: `drivers.amd.com` (Akamai) returns `302 → https://www.amd.com/en/resources/support-articles/faqs/Download-Incomplete.html` for every request without a same-site `Referer` (regardless of UA), and `200/206 application/octet-stream` (82,193,808 bytes) with `Referer: https://www.amd.com/`. `http.rs`: `get_following` accepts `referer`, new `DownloadHeaders { user_agent, referer }`, `download_to_file(..., headers, on_progress)` rejects `text/html` responses (`is_html_content_type`) instead of saving an HTML page as an installer. `vendors/amd.rs`: `DOWNLOAD_REFERER = "https://www.amd.com/"`; `commands.rs` applies `DownloadHeaders { PAGE_USER_AGENT, DOWNLOAD_REFERER }` for `Vendor::Amd` downloads only. Live test `live_chipset_download_requires_and_accepts_referer` (reqwest, same TLS stack): 302 without referer, 206 octet-stream with it. The earlier attempt had already proven the safety step works: `pnputil` export + `Checkpoint-Computer` restore point succeeded.
4. **Log drawer more useful.** `emit_log` now also writes: safety results (exported dir, export failure, restore point created/not created), `installing: <name>`, `downloading: <url>`, `downloaded N bytes → path`, `sha1 verified`, `signature verified: <subject>`, `launching installer: <path> (arguments: …)`, `installer finished (restart required: …)`, `done/skipped/failed: <name> …`, `restart required to finish: <name>`, `job finished: …`, WUA phases, winget upgrade start, driver skips with reasons.
5. **Dismiss buttons → ✕ icon.** New `src/components/DismissButton.tsx` (aria-label/title from `actions.dismiss`), used for update-info, safety, scan-error and job-error banners; `.banner { align-items: center; }` + `.banner-dismiss` (28×28 grid, `align-self: center`) so the ✕ sits vertically centered.

Version bumped to **0.1.1** in the four files (locks updated). Checks before the release: `cargo fmt`/`clippy -D warnings` clean both crates; `drivyn-core`: **99 passed, 0 failed, 10 ignored**; live referer test passed; `pnpm check` (134 keys), `pnpm typecheck`, `pnpm test` (23), `pnpm build` OK.

## 20. App icon from the new logo + header logo (2026-12-27, not released yet)

User provided `D:\Desktop\drivyn.svg` (stylised “D” with arrow cutout and three speed bars) and asked for several app icon variants to choose from. Seven candidates were rendered (blue gradient, deep navy, frost light, circle, transparent glyph, midnight ring, mono light); user chose **A · Синий градиент** and replacing the header logo. The failed `question` call was superseded by this choice.

- Final vector source: `src-tauri/icons/icon.svg` (256×256, blue gradient tile #2563eb→#0ea5e9, gloss, thin light border, white logo, logo width 160 = 62.5% of canvas). Temporary `design/icon-variants/` folder removed.
- `scripts/gen-icons.mjs` now rasterizes `icon.svg` with `@resvg/resvg-js` (new devDependency 2.6.2): writes `32x32.png`, `128x128.png`, `128x128@2x.png`, `icon.png` (256) and `icon.ico` with PNG frames 16/24/32/48/64/128/256 (verified frame dimensions and readability of small sizes).
- `src/components/LogoMark.tsx`: inline logo path in `currentColor`; `App.tsx` header `.brand-icon` now renders `<LogoMark width={28} height={23} />` (white on the existing gradient tile) instead of the old down-arrow glyph.
- Checks: `pnpm check` 169 keys, typecheck, 40 tests, build OK; local `pnpm tauri build` OK. Version stays 0.2.1; **no commit tag/release/winget PR update yet** per user request “Не релизь пока”.

## 19. "Improve everything" batch → 0.2.0 (2026-12-27)

User asked to implement the improvement list properly. Shipped in **0.2.0**:

- Startup checks: `src/lib/preferences.ts` (`drivyn.autoScan`, default on), App runs `runScan()` once after event listeners are ready; toggle in Settings.
- Ignore update version: `drivyn.ignoredUpdates` localStorage (`id + version`), "Ignore" link in the row meta; ignored versions are filtered from the list and a newer version is offered again; managed in Settings (show again / clear all).
- Retry failed items: `runInstall(idsOverride?)`; "Retry" in the failed status cell calls `runInstall([id])`.
- Sortable table columns (name/installed/available, numeric-aware versions; `src/lib/sort.ts` + tests).
- Driver backups dialog (header icon): lists snapshots (`backups::list_backups`), opens the folder (`open_data_folder`), restores via `pnputil /add-driver <dir>\*.inf /subdirs /install` with two-step confirmation (`backups::restore_backup`, new `ErrorCode::DriverRestoreFailed`). Unit tests for listing/resolve/args; restore not executed against real hardware.
- Update history: core `history.rs` (`history.json` next to the exe, last 200 entries, newest first, corrupt file ignored), written by the real job runtime (`record_history`); `get_history` + `HistoryDialog.tsx` (header clock icon). Unit tests.
- Logs tools: "Copy diagnostics" (`buildDiagnostics`: version, language, platform UA, last 150 log lines; `copy_to_clipboard` → PowerShell `Set-Clipboard` via env var, 30K char limit) and "Open logs folder" in the log drawer header.
- App update release notes: "What's new" button in the update banner when `update.notes` exists → `Modal` with the release notes.
- Core refactor: install orchestration moved from `src-tauri/src/commands.rs` into `crates/drivyn-core/src/job.rs` (`JobEvents`, `JobRuntime`, `RealRuntime`, `run_item`, `install_items`); `commands.rs` is a thin Tauri adapter (`TauriJobEvents`). Scenario tests with `StubRuntime`/`RecordingEvents`: empty ids rejected, unknown ids, backup failure skips drivers but runs software, driver reboot skips remaining drivers but not software, pending restart only when new, failed items keep error + history code. New shared `Modal.tsx`.
- CI/infra: `.github/dependabot.yml` (npm, both cargo dirs, actions weekly); `.github/workflows/winget.yml` (release published / workflow_dispatch → `wingetcreate update ... --submit` when secret `WINGET_TOKEN` exists, otherwise notice; validated by the v0.2.0 release run `52148302560` which succeeded with the notice).
- README/docs updated (new features, `history.json`, testing status: backup restore covered by unit tests only; `docs/winget.md` "Automatic manifest updates"; `docs/releasing.md` `WINGET_TOKEN`).
- Checks: clippy/fmt clean both crates; drivyn-core **121 passed, 0 failed, 10 ignored**; `pnpm check` 169 keys, typecheck, test 40, build OK; local release build OK.

Release **0.2.0**: commit `f02fbc3`, tag `v0.2.0`; CI and Release run `52146773204` success; v0.2.0 published latest 2026-12-27T17:54:34Z — `Drivyn_0.2.0_x64-setup.exe` (2,674,664 bytes, SHA-256 `1681C7B663D11BFF2C7CF37951959BB2235B47189821B20C915B54E94164AE9F`), `.sig`, `latest.json` 0.2.0 (asset URL 206 `application/octet-stream`). Winget PR #518904 retitled “Add Korowin.Drivyn version 0.2.0”, branch force-updated to `fbcb9e096bb7135a094bab9a77179046dc73325f` (parent upstream master `bdf7c5e8`, base_tree `5f963fed`), 3 files under `manifests/k/Korowin/Drivyn/0.2.0`; still OPEN. Dependabot opened PRs (typescript 7.1.2 CI failed, sha1 0.11.0 CI passed) — not merged.

Not done in this batch (needs decisions/resources): Authenticode signing (no certificate), clean VM/Windows 10 testing, privilege split (non-elevated UI + elevated helper), tray/background mode, msstore source, extra languages; `WINGET_TOKEN` secret not configured yet.

Follow-up **0.2.1** (advisor review fixes): `restore_driver_backup` now takes `State<AppState>` and acquires `state.begin_job()` so a restore cannot run concurrently with a scan/install job; the Backups header button and restore controls are disabled while busy (`BackupsDialog busy` prop); `Modal` keeps `onClose` in a ref and runs focus/Escape setup once per mount so log/progress re-renders no longer steal focus from dialog buttons. Checks: clippy-tauri clean, core check OK, pnpm check 169 keys/typecheck/40 tests/build OK; local tauri build OK. Commit `9e79644`, tag `v0.2.1`; Release run `52149014684` success; v0.2.1 published latest 2026-12-27T18:10:05Z — `Drivyn_0.2.1_x64-setup.exe` (2,674,899 bytes, SHA-256 `F392B36E5C4F9DF4D63439C772418AE058AD259091D6B7F8870DDE5466512E69`), `.sig`, `latest.json` 0.2.1 (asset URL 206 octet-stream). Winget PR #518904 retitled “Add Korowin.Drivyn version 0.2.1”, branch updated to the 0.2.1 manifest; still OPEN.

## 18. Winget running-app failure + error details dialog → 0.1.3 (2026-12-27)

User feedback after 0.1.2: (a) README listed “in-app self-update from one release to another” as untested, but the user had already done the in-app self-update; (b) updating CrystalDiskInfo 9.9.2 → 9.9.6 while it was running failed with `WingetInstallFailed {"code": "0x8A150006"}`: winget output `Installer failed with exit code: 1`, log `CrystalDewWorld.CrystalDiskInfo.9.9.6-26-12-27-18-53-56.log` (Inno Setup 6.2.2 suppressed the “Приложение CrystalDiskInfo уже запущено…” message box, `Got EAbort exception`, exit 1). Winget returns the generic `0x8A150006` (`APPINSTALLER_CLI_ERROR_SHELLEXEC_INSTALL_FAILED`), not one of the in-use codes `0x8A150101/103/111`, so the `WingetPackageInUse` message never appeared.

- `winget/runner.rs`: `ERR_SHELLEXEC_INSTALL_FAILED` (0x8A150006), `ERR_MSI_INSTALL_FAILED` (0x8A150049), `ERR_INSTALL_CUSTOM_ERROR` (0x8A150115) map in `failure_code_for_exit` to new `ErrorCode::WingetInstallerFailed`; locale `errors.winget_installer_failed` EN/RU suggests closing the program if it is running (code param kept); unit tests cover the real 0x8A150006 output. `docs/winget-output.md`: exit-code row + Inno Setup note. README: “in-app self-update” and “a failed winget update while the target program is running” moved from “Not tested yet” to “Tested on that machine”.
- Error details dialog: `ErrorText.tsx` no longer prints `error.detail` inline; a “Details”/“Подробности” button opens a modal (`role="dialog"`, portal to `document.body`, title “Error details”/“Подробности ошибки”, monospace scrollable `<pre>`, close via ✕ / Esc / backdrop, focus moves to the close button and back to the trigger). `App.tsx` `hardwareError` banner now uses `ErrorText`. Locales: `errors.details` is the button label, new `errors.detailsTitle`, `actions.close` (138 keys). New `src/components/ErrorText.test.tsx` (3 tests; manual `cleanup()` because vitest globals are off). Styles: `.error-details-button`, `.error-details-modal`, `.error-details-text`; old `.error-detail` removed.
- Checks: `cargo fmt`/`clippy -D warnings` clean both crates; `drivyn-core` **106 passed, 0 failed, 10 ignored**; `pnpm check` (138 keys), `pnpm typecheck`, `pnpm test` (26), `pnpm build` OK; local release build OK.

Release **0.1.3**: commit `7b55485`, tag `v0.1.3`; CI and Release run `52141757411` passed; v0.1.3 published latest 2026-12-27T17:09:50Z — `Drivyn_0.1.3_x64-setup.exe` (2,652,330 bytes, SHA-256 `52645B7DF6B2842E6B74B8248B80D1D51F191B549CE7DDAB225E7AC0EDFDB792`), `.sig`, `latest.json` (0.1.3; asset URL 206 `application/octet-stream`). Winget PR microsoft/winget-pkgs#518904 retitled “Add Korowin.Drivyn version 0.1.3”, branch force-updated to `e1c18e0416bf4b4eac89fe0abf7fddf59358da29` (parent upstream master `7332fa83`, tree on upstream tree `6184fb7c`), 3 files under `manifests/k/Korowin/Drivyn/0.1.3`; still open awaiting review.

Follow-up **0.1.4**: 0.1.3 displayed the hardware scan error twice in the hardwareError banner (`scan.hardwareFailed` prefix + ErrorText's `hardware_query_failed`). Fixed by rendering only `<ErrorText error={scan.hardwareError} showDetail />` there and merging the wording into `errors.hardware_query_failed` (en: “Could not read the device list of this PC; vendor drivers were not checked.”, ru: “Не удалось получить список устройств компьютера — драйверы производителей не проверялись.”); removed the unused `scan.hardwareFailed` key (137 i18n keys). Checks: `pnpm check` (137 keys), typecheck, 26 tests, build OK. Commit `c8a3323`, tag `v0.1.4`; Release run `52143307678` success; v0.1.4 published latest 2026-12-27T17:21:54Z — `Drivyn_0.1.4_x64-setup.exe` (2,651,319 bytes, SHA-256 `18E1863AB28F94FBA3BF56B5D1519EC9314042EEE1F027AB2DF73443A35B29BF`), `.sig`, `latest.json` (0.1.4; asset URL 206 `application/octet-stream`). Winget PR #518904 retitled “Add Korowin.Drivyn version 0.1.4”, branch force-updated to `3d4a52830bf8ffcacb119f4414a91f4612a47498` (parent upstream master `7332fa83`, base_tree `6184fb7c`), 3 files under `manifests/k/Korowin/Drivyn/0.1.4`; still OPEN.

Docs commits before this release: `f0d5e18` (README/docs rewritten as concise neutral guides without changelog tone and without `wingetcreate validate`), `42aebb6` (README AMD testing wording; submit-only winget steps).

## 17. AMD chipset installer exit code 2 → 0.1.2 (2026-12-27)

User installed **AMD Chipset Software 8.11.26.148** through Drivyn 0.1.1 (installed app in `D:\Program Files\Drivyn`): the AMD wizard ran and installed fine, but Drivyn showed a failure “Установщик завершился с ошибкой (код 2)”. Log: launch 16:14:04, launcher exit code 2 at 16:14:27; the MSI install ran 16:15:12–16:16:01 and the summary was written 16:16:14; registry shows `AMD Chipset Software` and `AMD_Chipset_Drivers` at 8.11.26.148. The safety step of 0.1.1 worked: export `D:\Program Files\Drivyn\driver-backups\20261227-181332` (79 packages) + restore point created.

**Root cause** (extracted `[NSIS].nsi` from the downloadable `amd_chipset_software_8.11.26.148.exe`): the installer is an NSIS wrapper. It extracts the Qt Installer Framework payload, starts the real GUI installer without waiting (`Exec "$INSTDIR\QT_Dependencies\setup.exe"`, window “AMD Chipset Software Installer”), focuses it, and quits — observed exit code **2** while the Qt installer keeps working for ~2 minutes. Drivyn waited only for the wrapper and treated code 2 as failure.

**Fix (0.1.2):**
- `install.rs`: `run_installer` assigns the spawned installer to a Windows Job Object (`Win32_System_JobObjects` + `Win32_Security` features added); children inherit the job. After the launched process exits, Drivyn polls `JobObjectBasicAccountingInformation.ActiveProcesses` until the whole tree finished; on timeout `TerminateJobObject` kills the tree. Returns `InstallerRun { exit_code, waited_for_children, output_tail }`. `resolve_installer_run(run, available_version, installed_after)`: failed launcher + version satisfied → success (`verified_after_failure`); exit 0/3010/1641 but version unchanged → `UpdateNotApplied`; waited + failed + version unchanged → `UpdateNotApplied` (params `installed`/`available`, detail has launcher code); no post-install check (NVIDIA/Intel) → exit code as before. Removed `AppError::detail_mut`.
- New `ErrorCode::UpdateNotApplied` + `errors.update_not_applied` (EN/RU, 135 i18n keys); `version::satisfies_version(installed, available)`.
- `vendors::installed_version_for_item("amd:chipset" | "amd:gpu")` re-reads the registry after the installer; `commands.rs` logs `installer: launcher exited (code 2); waited for the installer process it started`, `installed version after installer: X`, `verified: AMD Chipset Software 8.11.26.148 is now installed`.
- `docs/amd-pages.md` documents the NSIS launcher; the live AMD check test now accepts an offer or the up-to-date entry (machine has 8.11.26.148).
- Tests: **106 passed, 0 failed, 10 ignored**. New: `waits_for_installer_processes_started_by_a_launcher` (Windows test: PowerShell script starts a hidden `ping -n 4` via `Start-Process` and exits 2; asserts `waited_for_children` and elapsed ≥ 1.5 s), 4 `resolve_installer_run` tests, `satisfies_version`. The fix was verified by that synthetic wrapper test; the AMD package was not reinstalled on 0.1.2 because the chipset is already current.

Release **0.1.2**: commit `a56e8ad`, tag `v0.1.2`; CI and Release run `52137803159` passed; v0.1.2 published latest 2026-12-27T16:37:53Z — `Drivyn_0.1.2_x64-setup.exe` (2,651,430 bytes, SHA-256 `45E7BDC061BBF1D8734590FFD6D78E16AACCDA7559415A4920B7577C7D6F45D3`), `.sig`, `latest.json` (version 0.1.2; asset URL 206 `application/octet-stream`). `pnpm check` 135 keys, typecheck, 23 frontend tests, build OK; local release build produced the NSIS bundle. Winget PR microsoft/winget-pkgs#518904 retitled “Add Korowin.Drivyn version 0.1.2”, branch force-updated to commit `51c3b51016d579ed74217f5ecc8be1afd1654f09` (parent = upstream master `d8fff27f`, tree on upstream tree `2308560954`) with 3 files under `manifests/k/Korowin/Drivyn/0.1.2`; still open awaiting upstream review.

## 15. Release 0.1.0 (2026-12-27)

- `git init` → first commit `4cac82a`; GitHub repo **github.com/korovagg/drivyn** created public via `gh` (issues/PR templates, topics, MIT). CI (`ci.yml`) passed on `main` (4m39s).
- Secret `TAURI_SIGNING_PRIVATE_KEY` set from `%USERPROFILE%\.tauri\drivyn.key` (gh secret list confirms; password unset — key has no password).
- First `v0.1.0` Release run failed at `pnpm/action-setup@v6` because both workflow `version: 12` and `package.json#packageManager` were set → removed `version` from both workflows (commit `6645a87`), tag `v0.1.0` force-moved to it. Second Release run passed (11m40s), `tauri-action@v1` created the draft release with `Drivyn_0.1.0_x64-setup.exe` (2,647,611 bytes, CI-built SHA-256 `0340B941D11F3D5C53DA60E4F55F895FE459FE819C1CADC3F6112241AE983D2B`), `.sig` and `latest.json`; release published (`--draft=false --latest`, 2026-12-27T15:06:46Z). `latest.json` is reachable at `releases/latest/download/latest.json` (version 0.1.0); its `url` points to `https://api.github.com/repos/korovagg/drivyn/releases/assets/<id>` (tauri-action behaviour; the Tauri updater sends `Accept: application/octet-stream` and follows the redirect — verified: 206, `application/octet-stream`).
- winget: manifest schema bumped to 1.12.0; `wingetcreate` 1.28.1 installed via winget; `wingetcreate submit` validated the manifest and opened **microsoft/winget-pkgs#518904** (CLA agree comment posted). Merge pending upstream review; `winget install Korowin.Drivyn` not run yet.
- README “Testing status and known limitations” updated with what was actually verified (single physical Win11 26100 machine, Ryzen 5 5600 / B550, GTX 1060, winget 1.30.320) and what was not (clean install/uninstall, Windows 10, WUA driver install, end-to-end vendor driver installs, backup/restore point inside a real job, self-update to a newer release, running-app winget failure message, other hardware, winget merge). Commit `7a68590` pushed.
- Remaining honest gaps: self-update needs a newer release (e.g. 0.1.1) to be exercised end to end; installer was not run; keep signing key backed up.

## 14. Second testing round (2026-12-27): more up-to-date drivers + search

The user reported that the Drivers tab "up to date" section showed only the NVIDIA GPU, and that search was missing.

- **Windows Update device list:** `drivyn-core/src/devices.rs` adds `windows_update_up_to_date(hw, pending_hardware_ids)`. Windows Update only returns *pending* driver updates, so when the WUA search succeeds, installed third-party hardware devices become "up to date" entries (source `windows_update`, installed = latest = installed driver version):
  - only non-Microsoft providers and real hardware buses (`PCI\`, `USB\`, `HDAUDIO\`, `ACPI\`) — virtual/software devices (`ROOT\`, `SWC\`, `*VMnet*`, monitors, audio effects) are skipped;
  - devices of NVIDIA/AMD/Intel are excluded because the dedicated adapters report them (GPU, chipset package, Intel graphics/Wi-Fi/BT);
  - devices targeted by a pending WUA update are excluded via `IWindowsDriverUpdate.DriverHardwareID` (`WuaDescriptor.hardware_id`, collected in `check_updates`);
  - duplicate instances of the same device are merged keeping the highest version; classes map to categories (NET/MODEM → network, BLUETOOTH → bluetooth, SYSTEM/SECURITYDEVICES → chipset, MEDIA → audio, HIDCLASS → input, IMAGE → camera, USB → usb, SCSIADAPTER → storage, PORTS → other).
  - Live result on the development machine: 3 devices from Windows Update (Realtek High Definition Audio 6.0.9618.1, TP-Link Bluetooth USB Adapter 1.9.1038.3023, Realtek PCIe GbE Family Controller 1168.31.603.2026) plus NVIDIA GeForce GTX 1060 6GB (adapter) = 4 rows under "Up to date" next to the AMD chipset update.
- **Search:** a search box in the tab bar (`src/lib/search.ts` `matchesQuery`, tested) filters the current tab's updates and "up to date" rows by name, installed/available version, category label and source label (case-insensitive, works for Cyrillic), shows a "Nothing matches your search" card with a Clear button, and resets on a new scan.
- `PnpDevice` gained `provider` (`DriverProviderName`) for the Microsoft filter; localization grew to 126 keys.
- **Fourth testing round (2026-12-27) — Settings dialog:** the header has a “Settings” (Настройки) button opening a modal dialog (`src/components/SettingsDialog.tsx`, closes on ✕, Escape or backdrop click). It contains **Theme** — System (default) / Light / Dark as a segmented control — and **Language** — Auto (system, default) / English / Русский. Theme logic lives in `src/theme.ts` (`ThemeSetting = "system" | "light" | "dark"`, `normalizeThemeSetting`, `resolveTheme`, `applyThemeSetting`, stored in `localStorage["drivyn.theme"]`); the resolved palette is written to `<html data-theme="light|dark">`, and `styles.css` now keys its dark variables and badge colours off `:root[data-theme="dark"]` instead of `prefers-color-scheme` (the “system” setting listens to `matchMedia` changes live). The language selector moved from the footer into the dialog (footer keeps version, license, privacy, “Check for app updates”); 136 keys. Tests: `src/theme.test.ts` (3) → 23 frontend tests total. README gained a “Testing status and known limitations” section stating honestly that only one physical Windows 11 machine was used and listing verified/unverified areas (no VM/clean-install/Windows 10, no live WUA driver install, no end-to-end vendor driver install, no restore point/pnputil run in a real job, no self-update E2E, no winget-pkgs submission).
- **Third testing round (2026-12-27):** the Russian search placeholder was clipped — shortened to “Поиск по названию или версии…” / “Search by name or version…”, the search box is wider (`flex: 0 1 320px`, `min-width: 200px`) with `text-overflow: ellipsis`. Language selector gained **Auto** (Авто), now the default: `"auto"` follows `navigator.language` (ru* → ru, everything else → en); explicit English/Русский is stored as before; `normalizeLanguageSetting` treats missing/unknown values as `"auto"` (`src/i18n.ts`, tested in `src/i18n.test.ts`). Keys: 127.

Verification: `cargo fmt`/`clippy -D warnings` clean on both crates; `drivyn-core` **97 passed, 0 failed, 9 ignored**; all 9 live ignored tests pass (including the new `live_devices_up_to_date_on_this_machine`); `pnpm check` (126 keys, 2 locales), `pnpm typecheck`, `pnpm test` (15), `pnpm build` OK; NSIS installer and updater `.sig` rebuilt, app relaunched for re-testing.
