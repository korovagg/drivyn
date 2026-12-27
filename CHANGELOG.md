# Changelog

All notable changes to Drivyn are documented in this file. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/).

## [Unreleased]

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
