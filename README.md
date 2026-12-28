<div align="center">
  <img src="src-tauri/icons/128x128.png" alt="Drivyn" width="96" height="96">
  <h1>Drivyn</h1>
  <p><strong>A lightweight driver and software updater for Windows.</strong></p>
  <p>
    <a href="https://github.com/korovagg/drivyn/releases/latest"><img src="https://img.shields.io/github/v/release/korovagg/drivyn?style=flat-square&label=release" alt="Latest release"></a>
    <a href="LICENSE"><img src="https://img.shields.io/github/license/korovagg/drivyn?style=flat-square" alt="License: MIT"></a>
    <img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4?style=flat-square" alt="Windows 10 and 11">
    <img src="https://img.shields.io/badge/Rust%20%C2%B7%20Tauri%202-000000?style=flat-square&logo=tauri&logoColor=FFC131" alt="Rust and Tauri 2">
    <img src="https://img.shields.io/badge/telemetry-none-16a34a?style=flat-square" alt="No telemetry">
  </p>
</div>

**Drivyn** checks Windows Update, the Microsoft Update Catalog and hardware vendors for driver updates, asks `winget` for program updates, and installs only what you select — with a driver backup and a System Restore point before any driver is touched.

![Drivyn main window](docs/assets/drivyn.png)

## Features

- **Small native app** — Rust + Tauri 2, uses the WebView2 runtime that ships with Windows.
- **Drivers** — Windows Update (WUA API), NVIDIA (GeForce / RTX), AMD (Radeon and chipset), Intel (graphics, Wi-Fi, Bluetooth) and the Microsoft Update Catalog (Realtek audio/LAN, Bluetooth adapters, peripherals, Intel LAN/storage and other devices not covered by a vendor source).
- **Programs** — everything `winget` can upgrade, including per-user packages (updated without elevation).
- **Clear lists** — collapsible “Updates” and “Up to date” sections, search, sortable columns, and the update date for current drivers and programs.
- **Background checks** — checks on startup (can be turned off in Settings) and periodically in the background with a selectable interval (1/3/6/12/24 hours; tray icon), including Drivyn's own updates. Closing the window keeps Drivyn in the notification area; background checks notify you when updates are found.
- **Autostart** — start with Windows, optionally minimized to the tray.
- **Least privilege** — the UI runs without administrator rights; a UAC prompt appears only for privileged actions (installing updates, restoring a driver backup, restarting).
- **Safety** — driver export with `pnputil`, a best-effort System Restore point, SHA-1 (when published) and Authenticode checks before a vendor installer runs, downloads only from allowlisted vendor hosts, and a restart banner when Windows needs a restart.
- **After the update** — completed updates move to “Up to date” with a summary and a date; retry a failed item, ignore an update version (manageable in Settings), restore drivers from a backup, review the local update history, and copy diagnostics for a bug report.
- **About window** — version, project links and developer contacts.
- **Settings** — theme (System / Light / Dark), language (Auto / English / Русский), startup and background checks (with interval), automatic Drivyn update checks, autostart/start minimized, and ignored updates — stored locally (autostart lives in the current user's Windows Run key).
- **Languages** — English and Russian UI; the default “Auto” follows the Windows display language (Russian → Russian, everything else → English).
- **Privacy** — no telemetry, analytics, crash reporting or accounts.

## Download

| Source | How to install |
|---|---|
| **GitHub Releases** (recommended) | Download `Drivyn_<version>_x64-setup.exe` from the [latest release](https://github.com/korovagg/drivyn/releases/latest) and run it. |
| **winget** | `winget install Korowin.Drivyn` — the package manifest is in review at [microsoft/winget-pkgs#518904](https://github.com/microsoft/winget-pkgs/pull/518904). |

The installer is per-machine: Drivyn is installed to `C:\Program Files\Drivyn` for all users, so the installer asks for administrator rights (UAC). The app itself runs as a normal user; when you install updates, restore a driver backup or restart the PC, a short-lived helper asks for elevation (UAC).

> **SmartScreen:** the installers are not Authenticode-signed yet, so Windows SmartScreen may show “Windows protected your PC” when you run one. Choose **More info → Run anyway**.

### Requirements

- Windows 10 (1809 or newer) or Windows 11, 64-bit (x64).
- WebView2 runtime (already present on Windows 11 and up-to-date Windows 10; the installer downloads it if missing).
- `winget` (App Installer) for program updates. Without it the Drivers tab still works, and the Software tab explains what is missing.
- Internet access to the vendor endpoints listed in [Privacy and network endpoints](#privacy-and-network-endpoints).

## How it works

| Tab | Source | What is checked |
|---|---|---|
| Drivers | Windows Update | Driver updates offered by Windows Update (`IsInstalled=0 and IsHidden=0 and Type='Driver'`), installed through the Windows Update Agent. Devices not checked by another source are listed as up to date when the Windows Update search succeeded and no driver is pending for them. |
| Drivers | NVIDIA | GPU name → product id → newest WHQL DCH driver (`lookupValueSearch.aspx`, `AjaxDriverService.php`). Silent install with `-s -noreboot`. |
| Drivers | AMD | Adrenalin version from `amd.com` compared with the installed Radeon Software version; AMD Chipset Software compared with the uninstall entry version. Runs the AMD installer wizard. |
| Drivers | Intel | Packages from the Intel DSA data feed that match your hardware ids and are newer than the installed driver: graphics, Wi-Fi, Bluetooth. Runs the Intel installer. |
| Drivers | Microsoft Update Catalog | Real devices not covered by a dedicated adapter (NVIDIA/AMD hardware, devices matched by the Intel feed, devices with a pending Windows Update driver and OS-generic `VEN_PNP`/`VEN_ACPI`/`VEN_MSFT` devices are skipped): search by hardware id, newest `Drivers` package for the current Windows version, applicability checked on the update details page (supported hardware ids, AMD64). Devices on a generic Microsoft inbox driver (`10.0.x`) accept a vendor package even when the vendor version number is lower; Microsoft packages are never downgraded. Install: `.cab` from Microsoft's catalog CDN, SHA-256/SHA-1 check, `expand.exe`, matching INF (`DriverVer` and hardware id), `.cat` Authenticode check, `pnputil /add-driver <inf> /install`, post-install version check. |
| Software | winget | `winget list --upgrade-available`, upgraded one by one with `winget upgrade --id <id> -e --silent`. |

Before the first driver install of a job, Drivyn:

1. exports all third-party drivers to `<Drivyn folder>\driver-backups\<timestamp>` with `pnputil /export-driver * <folder>` (the three newest snapshots are kept);
2. tries to create a System Restore point with `Checkpoint-Computer`.

If the driver export fails, driver items are skipped and program updates still run. A failed restore point is only a warning.

Vendor installers run in their own process tree. Drivyn waits until the installer and every process it started have finished before marking an item done (for AMD drivers it also verifies the installed version from the registry).

### Restoring a driver from the backup

```powershell
pnputil /add-driver "C:\Program Files\Drivyn\driver-backups\<timestamp>\*.inf" /subdirs /install
```

Or open Device Manager → the device → **Update driver** → **Browse** → the backup folder.

### Where Drivyn keeps its files

Drivyn keeps its data next to `drivyn.exe` (for the installer: `C:\Program Files\Drivyn\`):

- `logs\drivyn.log` — log (rotated to `drivyn.log.1` at 5 MB); this folder is writable by all users so the non-elevated UI can write its log.
- `downloads\` — downloaded vendor installers (removed after installation), written only by the elevated helper.
- `driver-backups\` — the last three driver snapshots, written only by the elevated helper.
- `history.json` — local update history (last 200 results), written by the elevated helper.

Uninstalling Drivyn removes this folder together with the WebView2 profile in `%LOCALAPPDATA%\win.korowin.drivyn`; the driver backups are deleted with it.

## Privacy and network endpoints

Drivyn has **no telemetry, no analytics, no crash reporting and no accounts**. It only contacts the endpoints needed for its job:

| Purpose | Hosts |
|---|---|
| NVIDIA driver lookup | `www.nvidia.com`, `gfwsl.geforce.com` |
| NVIDIA driver download | `*.nvidia.com` (e.g. `us.download.nvidia.com`) |
| AMD driver pages | `www.amd.com` |
| AMD driver download | `drivers.amd.com` |
| Intel DSA data feed | `dsadata.intel.com` |
| Intel driver download | `downloadmirror.intel.com` |
| Microsoft Update Catalog lookup | `www.catalog.update.microsoft.com` |
| Microsoft Update Catalog download | `catalog.s.download.windowsupdate.com`, `*.download.windowsupdate.com`, `catalog.sf.dl.delivery.mp.microsoft.com` |
| App updates | `github.com` (and GitHub release asset hosts) — `releases/latest/download/latest.json` |
| Links opened in your browser (only when you click “Details”, license, privacy or support links) | `www.nvidia.com`, `www.amd.com`, `www.intel.com`, `www.catalog.update.microsoft.com`, `github.com`, `korowin.win` |

Windows Update is performed by the Windows Update Agent (Microsoft endpoints managed by Windows). `winget` talks to its own Microsoft sources when Drivyn runs it. Both tools run with the settings already configured on your PC; Drivyn does not change Windows Update policies and does not register Microsoft Update.

Drivyn identifies itself as `Drivyn/<version> (+https://github.com/korovagg/drivyn)`. Requests to `www.amd.com` use a Chrome-compatible agent ending with `Drivyn/<version>`, because AMD's bot protection rejects other agents.

## Safety notes

- Vendor installers are downloaded only over HTTPS from the hosts listed above, checked against the SHA-1 from the vendor feed when one is published, and must have a valid Authenticode signature whose `CN` or `O` attribute exactly equals the vendor's legal name (`NVIDIA Corporation`, `Advanced Micro Devices, Inc.`, `Intel Corporation`) before they are run.
- Windows Update drivers are downloaded and installed by the Windows Update Agent itself.
- Microsoft Update Catalog drivers are downloaded only over HTTPS from the hosts listed above, checked against the SHA-256 (or SHA-1) from the catalog response, and the extracted INF must target the device and match the offered version; all `.cat` files in the package must have a valid Authenticode signature before `pnputil` installs the driver.
- Self-updates are verified with the Tauri updater signature (minisign public key embedded in the app).
- Driver updates can still go wrong, as with any driver update; that is what the backup and restore point are for. The software is provided “as is”, without warranty — see [LICENSE](LICENSE).
- Drivyn is not affiliated with NVIDIA, AMD, Intel or Microsoft. All trademarks belong to their owners.

## Testing status and known limitations

<details>
<summary>Tested configuration and known gaps</summary>

Drivyn has been tested on one physical PC: Windows 11 x64 (build 26100, Russian display language), AMD Ryzen 5 5600 on a B550 board, NVIDIA GeForce GTX 1060 6GB, 30 third-party drivers and `winget` 1.30.320.

Tested on that machine:

- scans from Windows Update, NVIDIA, AMD, the Intel feed, the Microsoft Update Catalog and winget, including the “up to date” list and search;
- clean install and silent uninstall (program folder, shortcuts, uninstall entry and WebView2 profile are removed);
- a program update through winget;
- a failed winget update while the target program is running;
- in-app self-update from one release to another;
- an AMD Chipset Software update: driver backup, System Restore point, download, signature check and the AMD installer;
- English/Russian UI, theme and language settings, search, sorting and the log drawer;
- the release pipeline (NSIS installer, updater signature, `latest.json`).

Not tested yet:

- Windows 10;
- installing drivers through Windows Update (no pending driver updates were available);
- NVIDIA, Intel and AMD Radeon/Adrenalin installers (no applicable update or no such hardware on the test machine);
- installing a Microsoft Update Catalog driver through `pnputil` on real hardware (lookup, `.cab` download, checksum, INF matching and signature checks are covered by unit and live tests);
- the installed-version check after a real AMD update (covered by unit tests only; no newer AMD update was available on the test machine);
- restoring drivers from a backup (covered by unit tests only; restore was not executed against real hardware);
- the elevated helper (UAC prompt), tray/background notifications and Windows sign-in autostart end-to-end: the non-elevated UI, helper protocol, tray, timer, settings and the Run-key round trip are compile- and unit-tested, but a real install/restore through the elevated helper and an actual Windows sign-in still need a manual check;
- other hardware, ARM64 and WSUS/group-policy environments;
- `winget install Korowin.Drivyn` (the manifest is still in review).

If you run into a problem in one of these areas, please open an issue with the relevant lines from `logs\drivyn.log` in the Drivyn folder (for the installer: `C:\Program Files\Drivyn\logs\drivyn.log`).

</details>

## Build from source

Prerequisites: Windows 10/11 x64, [Node.js](https://nodejs.org) 26 LTS+, [pnpm](https://pnpm.io) 12+, Rust stable (MSVC toolchain) and Visual Studio Build Tools with the “Desktop development with C++” workload, WebView2 runtime.

```powershell
pnpm install
pnpm tauri dev      # run the app (UAC appears only when installing/restoring/restarting)
pnpm check          # i18n key parity and version consistency
pnpm typecheck
pnpm test           # frontend unit tests (vitest)
pnpm build          # typecheck + production frontend build
cargo fmt --manifest-path crates/drivyn-core/Cargo.toml --check
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo clippy --manifest-path crates/drivyn-core/Cargo.toml --all-targets -- -D warnings
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path crates/drivyn-core/Cargo.toml --lib   # all unit tests live in drivyn-core
pnpm tauri build    # NSIS installer in src-tauri/target/release/bundle/nsis/
```

The app manifest is `asInvoker`: the UI runs as a normal user and privileged operations are delegated to an elevated helper (the same executable started with `--helper`). All logic that can be tested without elevation lives in the `drivyn-core` crate and is unit-tested there.

Release builds produce updater artifacts and therefore need the updater signing key:

```powershell
$env:TAURI_SIGNING_PRIVATE_KEY = "C:\path\to\drivyn.key"   # or the key content
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = ""                # if the key has a password
pnpm tauri build
```

Useful environment variables for development:

- `DRIVYN_DATA_DIR` — override the data root (logs, downloads, backups); by default they live in the folder that contains the executable.
- `DRIVYN_WINGET_PATH` — override the `winget.exe` location.
- `RUST_LOG` — log filter (default `info`).

Some Rust tests are marked `#[ignore]` because they query live services and WMI on the host machine, for example:

```powershell
cargo test --manifest-path crates/drivyn-core/Cargo.toml --lib -- --ignored --nocapture
```

## Project layout

```
src/                  React + TypeScript UI (tabs, table, banners, i18n dictionaries)
crates/drivyn-core/   Rust core: Windows Update Agent, Microsoft Update Catalog adapter,
                      winget runner/parser, WMI hardware inventory, vendor adapters
                      (NVIDIA / AMD / Intel), installer engine, safety (driver export,
                      restore point), restart detection
crates/drivyn-core/tests/fixtures/  Captured responses and tables used by the unit tests
src-tauri/            Tauri shell: commands, events, admin manifest, per-machine NSIS bundle
docs/                 Source notes, release runbook, winget guide, screenshots
packaging/winget/     winget manifest templates
scripts/              Icon generation, i18n and version checks
.github/workflows/    CI and release pipelines
```

## Contributing

Bug reports, adapter fixes, new translations and documentation improvements are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md). For security issues please follow [SECURITY.md](SECURITY.md) instead of opening a public issue.

## License

[MIT](LICENSE) © 2026 Korowin
