# Drivyn

**Drivyn** is a lightweight driver and software updater for Windows. It checks Windows Update and your hardware vendors for driver updates, asks `winget` for program updates, and installs only what you select — with a driver backup and a System Restore point before any driver is touched.

- Small native app: Rust + Tauri 2, uses the WebView2 runtime that ships with Windows.
- Drivers: Windows Update (official WUA API), NVIDIA (GeForce / RTX), AMD (Radeon + chipset), Intel (graphics, Wi-Fi, Bluetooth).
- Programs: everything `winget` can upgrade.
- Shows both available updates and what is already up to date (installed vs. latest version): vendor-checked GPUs/packages, third-party hardware drivers that Windows Update has nothing newer for (audio, network, Bluetooth, …), and winget-managed programs. A search box filters the list by name, version, category or source.
- Asks for a restart only when an update that was just installed actually needs one.
- Safe by default: driver export with `pnputil`, best-effort restore point, SHA-1 and Authenticode checks before a vendor installer runs, downloads only from allowlisted vendor hosts.
- Settings dialog: theme (System / Light / Dark) and language (Auto / English / Русский), applied immediately and remembered locally.
- English and Russian UI (the default “Auto” follows the Windows display language: Russian → Russian, everything else → English), no telemetry.

## Download

- **GitHub Releases** (recommended): download `Drivyn_<version>_x64-setup.exe` from the [latest release](https://github.com/korovagg/drivyn/releases/latest) and run it.
- **winget** (after the first manifest is merged into `microsoft/winget-pkgs`):

  ```powershell
  winget install Korowin.Drivyn
  ```

The installer is per-machine: Drivyn is installed to `Program Files\Drivyn` for all users, so the installer and the app ask for administrator rights (UAC). This is required because driver and machine-wide program updates need elevation.

> **SmartScreen:** v1 installers are not signed with an Authenticode certificate yet, so Windows SmartScreen may show “Windows protected your PC” on first launch. Choose **More info → Run anyway**. Installing via winget avoids the browser download path. Self-updates are still verified with the Tauri updater signature.

### Requirements

- Windows 10 (1809 or newer) or Windows 11, 64-bit (x64).
- WebView2 runtime (already present on Windows 11 and up-to-date Windows 10; the installer downloads it if missing).
- `winget` (App Installer) for program updates. Without it, the Drivers tab still works and the Software tab explains what is missing.
- Internet access to the vendor endpoints listed below.

## How it works

| Tab | Source | What is checked |
|---|---|---|
| Drivers | Windows Update | Driver updates offered by Windows Update (`IsInstalled=0 and IsHidden=0 and Type='Driver'`), installed through the Windows Update Agent. Third-party hardware devices without a dedicated adapter (Realtek audio/LAN, Bluetooth adapters, card readers, …) are listed as up to date when the search succeeded and no Windows Update driver is pending for them. |
| Drivers | NVIDIA | GPU name → product id → newest WHQL DCH driver (`lookupValueSearch.aspx`, `AjaxDriverService.php`). Silent install with `-s -noreboot`. |
| Drivers | AMD | Adrenalin version from `amd.com` compared with the installed Radeon Software version; AMD Chipset Software compared with the uninstall entry version. Opens the AMD installer. |
| Drivers | Intel | Packages from the Intel DSA data feed that match your hardware ids and are newer than the installed driver: graphics, Wi-Fi, Bluetooth. Opens the Intel installer. |
| Software | winget | `winget list --upgrade-available`, upgraded one by one with `winget upgrade --id <id> -e --silent`. |

Before the first driver install of a job Drivyn:

1. exports all third-party drivers to `<Drivyn folder>\driver-backups\<timestamp>` (for the installer that is `C:\Program Files\Drivyn\driver-backups\<timestamp>`) with `pnputil /export-driver * <folder>` (the three newest snapshots are kept);
2. tries to create a System Restore point with `Checkpoint-Computer`.

If the driver export fails, driver items are skipped (program updates still run). A failed restore point is only a warning.

### Restoring a driver from the backup

```powershell
pnputil /add-driver "C:\Program Files\Drivyn\driver-backups\<timestamp>\*.inf" /subdirs /install
```

Or open Device Manager → the device → **Update driver** → **Browse** → the backup folder.

### Where Drivyn keeps its files

Everything Drivyn writes stays inside the folder the program is installed in (next to `drivyn.exe`; for the installer that is `C:\Program Files\Drivyn\`). Nothing is written to `%ProgramData%`; the only system-wide record is the standard uninstall entry created by the installer.

- `logs\drivyn.log` — log (rotated to `drivyn.log.1` at 5 MB).
- `downloads\` — downloaded vendor installers (removed after installation).
- `driver-backups\` — the last three driver snapshots.

> Earlier builds kept this data in `C:\ProgramData\Drivyn`. That folder is no longer used and can be deleted manually.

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
| App updates | `github.com` (and GitHub release asset hosts) — `releases/latest/download/latest.json` |
| Links opened in your browser (only when you click “Details”, license or privacy) | `www.nvidia.com`, `www.amd.com`, `www.intel.com`, `github.com`, `korowin.win` |

Windows Update is performed by the Windows Update Agent (Microsoft endpoints managed by Windows). `winget` talks to its own Microsoft sources when Drivyn runs it. Both tools run with the settings already configured on your PC; Drivyn does not change Windows Update policies and does not register Microsoft Update.

The user agent sent to vendor servers is `Drivyn/<version> (+https://github.com/korovagg/drivyn)`.
The only exception is `www.amd.com`: its bot protection rejects non-browser agents, so AMD pages
are requested with a Chrome-compatible agent that still ends with `Drivyn/<version>`.

## Safety notes

- Vendor installers are downloaded only over HTTPS from the host allowlist above, checked against the SHA-1 from the vendor feed when one is published, and must have a valid Authenticode signature whose `CN` or `O` attribute exactly equals the expected vendor's legal name (`NVIDIA Corporation`, `Advanced Micro Devices, Inc.`, `Intel Corporation`) before they are started.
- Windows Update drivers are downloaded and installed by the Windows Update Agent itself.
- Driver updates can still go wrong (as with any driver update). That is what the backup and restore point are for. The software is provided “as is”, without warranty — see [LICENSE](LICENSE).
- Drivyn is not affiliated with NVIDIA, AMD, Intel or Microsoft. All trademarks belong to their owners.
- NVIDIA, AMD and Intel lookup endpoints are public but not officially documented APIs; they can change at any time. If one of them fails, Drivyn reports that the vendor could not be checked and keeps working with the other sources.

## Testing status and known limitations

Drivyn 0.1.x was developed and tested on **one physical machine**. No virtual machines, clean Windows installs, other GPUs or other hardware were available, so the list below is deliberately explicit about what was and was not verified.

**Test machine:** Windows 11 x64 (build 26100, Russian display language), AMD Ryzen 5 5600 on an AM4 B550 board, NVIDIA GeForce GTX 1060 6GB (driver 582.78), 30 third-party device drivers, `winget` v1.30.320.

**Verified on that machine:**
- Scanning in the real app: Windows Update driver search (no pending driver updates there), NVIDIA adapter (GTX 1060 reported as up to date, 582.78 → 582.78), AMD adapter (live AMD Chipset Software offer 7.09.23.2230 → 8.11.26.148 with the AM4 B550 details link), Intel DSA feed parsing against the live feed (no Intel devices are present), winget scan and inventory (29 available upgrades, 94 winget-managed packages), the “up to date” device list (Realtek High Definition Audio, TP-Link Bluetooth USB Adapter, Realtek PCIe GbE).
- Updating a program through the UI: WizTree 4.34 → 4.35 via `winget upgrade`; the item moved to “Up to date” without a re-scan.
- Real driver update attempt in 0.1.0 (AMD Chipset 8.11.26.148): driver export with `pnputil` (`C:\ProgramData\Drivyn\driver-backups\20261227-173524`, 79 packages) and the System Restore point were created; the download then failed because AMD's CDN redirected to a “Download-Incomplete” page without a `Referer`. 0.1.1 fixed the download headers (`Referer` + browser user agent) and moved all data next to the executable.
- Real driver update in 0.1.1 (AMD Chipset Software 8.11.26.148): safety step (`D:\Program Files\Drivyn\driver-backups\20261227-181332`, 79 packages, restore point created), download (82,193,808 bytes), Authenticode check (`CN=Advanced Micro Devices, O=Advanced Micro Devices`), and the AMD installer wizard completed; Windows/AMD report `AMD Chipset Software` and `AMD_Chipset_Drivers` 8.11.26.148 installed. Drivyn 0.1.1 wrongly showed an error for this install; 0.1.2 fixes that (next bullet).
- AMD chipset launcher (0.1.2 fix): the downloaded `amd_chipset_software_<version>.exe` is an NSIS wrapper that extracts the Qt installer, starts `QT_Dependencies\setup.exe` via `Exec` without waiting, and exits with code **2** after ~23 s while the real “AMD Chipset Software Installer” window keeps running for ~2 more minutes. 0.1.1 treated exit code 2 as failure. 0.1.2 puts the installer in a Windows Job Object, waits for every process it started, and verifies the result by re-reading the installed version from the registry; a cancelled wizard now reports “update was not applied” (`installed`/`available` versions) instead of a false error. The launcher wait is covered by a Windows test that runs a wrapper-like script (spawns a detached process and exits with code 2); the AMD package was not installed a second time on 0.1.2 because the chipset is already at 8.11.26.148.
- 0.1.1 UX fixes from the 0.1.0 feedback: clipped Russian search placeholder, language “Auto” (default), Settings dialog with System/Light/Dark and Auto/English/Русский without hint texts, expanded “Up to date” driver list, ✕ dismiss buttons centered in banners, and detailed installer logging in the log drawer. These were exercised on the test machine while updating the chipset in 0.1.1.
- Interface: English, Russian and Auto language modes, System/Light/Dark theme and language in the Settings dialog, search, log drawer.
- Local builds: NSIS installer and updater signature (`.sig`); the exe and installer embed the `requireAdministrator` manifest.
- Release pipeline: GitHub Actions `CI` (push to `main`) and `Release` (tags `v0.1.0`, `v0.1.1`, `v0.1.2`) passed; each published release contains the NSIS installer, its `.sig` and `latest.json`; `https://github.com/korovagg/drivyn/releases/latest/download/latest.json` responds with version `0.1.2`, and the asset link inside it returns the installer (`Accept: application/octet-stream`).

**Not verified (use with care):**
- Installing on a clean machine, uninstalling, and running on Windows 10: 0.1.1 was installed and started on the test machine (`D:\Program Files\Drivyn`, uninstall entry 0.1.1) with its data in the program folder; uninstall, a clean install and Windows 10 were not tested.
- The in-app self-update flow (download → verify → install → relaunch) as a separately observed event: 0.1.1 was installed and running on the test machine after 0.1.0, but it was not recorded whether that was done through the in-app updater or the published installer; the release artifacts, `.sig` files and `latest.json` are in place and reachable.
- Installing drivers through Windows Update: no pending Windows Update drivers were available on the test machine, so the `IUpdateInstaller` path was not executed.
- Vendor driver installation in 0.1.2: AMD Chipset Software 8.11.26.148 installed through 0.1.1 (see above), but the 0.1.2 launcher-wait/version-verification change was not exercised by a second real AMD update (the package is already current); NVIDIA's silent flags (`-s -noreboot`) were not exercised against a real installer; Intel installers and AMD Radeon/Adrenalin were not tested (no such hardware).
- A failed `winget` update while the target program is running: the failure itself was seen during testing, but the specific “program is running” message was added afterwards and not re-checked by reproducing that case.
- Other hardware and Windows builds: laptops/OEM drivers, other GPUs/audio/network chips, Windows 10, ARM64, corporate WSUS/policy environments.
- The winget manifest was validated by `wingetcreate` and submitted as [microsoft/winget-pkgs#518904](https://github.com/microsoft/winget-pkgs/pull/518904) (updated to version 0.1.2, installer SHA-256 `45E7BDC061BBF1D8734590FFD6D78E16AACCDA7559415A4920B7577C7D6F45D3`); it was still open (not merged) at the time of writing, so `winget install Korowin.Drivyn` has not been run yet.

If something goes wrong in one of the unverified areas, please open an issue with the relevant lines from `logs\drivyn.log` in the Drivyn folder (for the installer: `C:\Program Files\Drivyn\logs\drivyn.log`).

## Build from source

Prerequisites: Windows 10/11 x64, [Node.js](https://nodejs.org) 24+, [pnpm](https://pnpm.io) 12+, Rust stable (MSVC toolchain) and Visual Studio Build Tools with the “Desktop development with C++” workload, WebView2 runtime.

```powershell
pnpm install
pnpm tauri dev      # run the app (asks for administrator rights because of the manifest)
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

The Tauri binary embeds a `requireAdministrator` manifest, so its own test harness cannot run from a
normal shell; every piece of logic is therefore in the `drivyn-core` crate and tested there.

Release builds produce updater artifacts and therefore need the updater signing key:

```powershell
$env:TAURI_SIGNING_PRIVATE_KEY = "C:\path\to\drivyn.key"   # or the key content
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = ""                # if the key has a password
pnpm tauri build
```

Useful environment variables for development:

- `DRIVYN_DATA_DIR` — override the data root (logs, downloads, backups); by default they live in the folder that contains the executable.
- `DRIVYN_SIGNATURE_PATH` — used internally by the PowerShell signature check.
- `DRIVYN_WINGET_PATH` — override the `winget.exe` location.
- `RUST_LOG` — log filter (default `info`).

Some Rust tests are marked `#[ignore]` because they query live services and WMI on the host machine, for example:

```powershell
cargo test --manifest-path crates/drivyn-core/Cargo.toml --lib -- --ignored --nocapture
```

## Project layout

```
src/                  React + TypeScript UI (tabs, table, banners, i18n dictionaries)
crates/drivyn-core/   Rust core: Windows Update Agent, winget runner/parser, WMI hardware
                      inventory, vendor adapters (NVIDIA / AMD / Intel), installer engine,
                      safety (driver export, restore point), restart detection
crates/drivyn-core/tests/fixtures/  Captured responses and tables used by the unit tests
src-tauri/            Tauri shell: commands, events, admin manifest, per-machine NSIS bundle
docs/                 Source notes, release runbook, winget guide
packaging/winget/     winget manifest templates
scripts/              Icon generation, i18n and version checks
.github/workflows/    CI and release pipelines
```

## Contributing

Bug reports, adapter fixes, new translations and documentation improvements are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md). For security issues please follow [SECURITY.md](SECURITY.md) instead of opening a public issue.

## License

[MIT](LICENSE) © 2026 Korowin
