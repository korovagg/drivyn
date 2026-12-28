# Changelog

All notable changes to Drivyn are documented in this file. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/).

## [0.6.0] - 2026-12-28

### Changed

- The footer link now explicitly says “Check for Drivyn updates” / “Проверить обновления Drivyn”.
- Drivyn now destroys the WebView2 window when closed to the tray and recreates it on demand, so only the lightweight native process stays in the background; background scans, app update checks, tray tooltip and notifications run in Rust, and the last scan result is cached so the reopened window shows results immediately.

## [0.5.0] - 2026-12-28

### Fixed

- The tray tooltip, background “updates available” notification and initial tab selection no longer count updates from the ignored list; the tray tooltip updates immediately when an update is ignored or restored.
- Settings toggle switches respond to clicks on the whole switch, not only on the hidden input.
- Selecting an update no longer makes the bottom bar grow: the selection badge fits the reserved height of the counters row.
- Dialog scrollbars stay inside the rounded modal window; the header stays fixed while only the dialog body scrolls.

### Changed

- Redesigned the interface in both themes: layered dark palette (and a matching light theme), pill tabs with animated counters, search with a `Ctrl+F` shortcut badge and handler (physical key, works in Russian and other non-Latin layouts), equal-height table rows with a hover highlight, left accent bar and "Update available" badge, chip-style Ignore button, glassy sticky bottom bar with counts, Log/Diagnostics links and the install action, grouped settings cards with toggle switches and an inline background interval selector, floating auto-hiding toasts for transient messages, responsive header/search on narrow windows, and visible focus rings for keyboard navigation.
- Polished motion across the app: sliding pill indicator on the tabs, modal open/close animations with backdrop fade, toast enter/exit with an auto-hide progress bar, animated status changes and row reveals in the table, progress-bar shimmer, log drawer slide-in, staggered settings and list items, springy toggle switches and theme segments, search focus micro-interactions, banner entrance and a cross-fade when switching between light and dark themes. All motion is disabled or shortened for users with the reduced-motion preference.

## [0.4.1] - 2026-12-28

### Fixed

- Uninstalling Drivyn now removes the whole program folder (logs, downloads, driver backups and `history.json`) and the WebView2 profile, so no data is left behind.

## [0.4.0] - 2026-12-28

### Added

- Microsoft Update Catalog driver checks for devices not covered by the vendor adapters (Realtek audio/LAN, Bluetooth adapters, peripherals, Intel LAN/ME/storage and other devices): search by hardware id, applicability check on the update details page (supported hardware ids, AMD64, Windows version), real “Up to date” versions from the catalog.
- Installing catalog drivers in the elevated helper: `.cab` download with SHA-256/SHA-1 verification, `expand.exe`, matching INF check, `.cat` Authenticode check and `pnputil /add-driver … /install` with a post-install version check.

### Fixed

- Intel devices outside the Intel DSA scope (LAN, ME, RST, Serial IO, …) are no longer skipped from the device checks, and devices checked in the catalog are not duplicated in the Windows Update “up to date” list.
- PowerShell helpers (Authenticode checks, System Restore point, clipboard) get a clean Windows PowerShell module path, so they keep working when Drivyn is started from a PowerShell 7 session; `Get-AuthenticodeSignature` no longer fails to load `Microsoft.PowerShell.Security`.

### Changed

- Catalog lookups skip OS-generic platform devices (`VEN_PNP`, `VEN_ACPI`, `VEN_MSFT`) and raw NVIDIA/AMD hardware ids even when Windows labels them with generic Microsoft driver names — scans are faster and the “Up to date” list contains only real checked devices.
- Devices running a generic Microsoft inbox driver (`10.0.x`) accept a vendor catalog package even when the vendor version number is lower (e.g. Realtek audio `6.0.x`); packages from Microsoft are still compared numerically so inbox drivers are never downgraded.

## [0.3.1] - 2026-12-28

### Fixed

- Parsing of `winget list` no longer drops rows in compact tables (when a column is separated by a single space), so available updates are detected and the full "Up to date" list is shown.
- Per-user winget packages (installed in the current user scope) are now updated in the non-elevated UI process instead of the elevated helper, where winget rejects them; unrecognized per-user failures are retried without elevation automatically.
- The installer makes `history.json` writable by the non-elevated UI so per-user updates are recorded, and winget installer failures show the installer exit code and mention other apps holding the files.

### Changed

- Polished the main window: failed rows show a proper Retry button in an error card, search and action buttons have icons, the selected count and active tab are highlighted, banners have colored accent borders, and table rows, statuses and spacing are easier to scan.

## [0.3.0] - 2026-12-27

### Added

- Tray icon and background update checks every 1, 3, 6, 12 or 24 hours, with Windows notifications and a tray tooltip. Closing the window keeps Drivyn in the notification area.
- Autostart with Windows (current user's Run key), optionally minimized to the tray.
- Automatic Drivyn update checks on startup and on background checks, with a "What's new" dialog.
- About window with version, project links, developer contacts (`Korowin / @korovagg`), license, support and privacy links.
- Non-elevated UI (`asInvoker`) with a short-lived elevated helper for installing updates, restoring driver backups and restarting; scans work without administrator rights.
- Collapsible "Updates" and "Up to date" sections; column sorting now applies to both sections.
- Update dates for up-to-date drivers and programs, using WMI driver dates, vendor release dates, update history and uninstall registry `InstallDate`.
- "Queued" status for items waiting in the install queue and a summary banner when updated items move to "Up to date".
- New app icon and header logo; themed scrollbars; unified icon buttons in the header.
- README badges, screenshot and restructured sections.

### Changed

- The footer shows the version and "About"; license and privacy links moved to the About window, and the website link is labelled "Developer website".
- Completed updates stay visible with their final status while the job runs, then move to "Up to date" with an update date and the section is revealed automatically.
- Updated the dependency and toolchain stack: Node.js 26 LTS, TypeScript 7.1, pnpm 12.31, sha1 0.11, Rust MSRV 1.89/1.97 and current GitHub Actions majors.

## [0.2.1] - 2026-12-27

### Fixed

- The job slot is now held while restoring a driver backup.
- Modal focus is kept stable when dialogs open and close.

## [0.2.0] - 2026-12-27

### Added

- Startup update checks, retry for failed items, ignored update versions and the Settings dialog.
- Driver backups, restore, local update history, diagnostics copying and the log drawer.
- Sortable updates table and "Up to date" listing.
- More core job tests.
