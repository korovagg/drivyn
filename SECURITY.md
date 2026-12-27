# Security Policy

Drivyn runs with administrator rights and starts vendor installers on your PC, so security reports are taken seriously.

## Reporting a vulnerability

Please **do not open a public issue** for security problems. Use GitHub's private vulnerability reporting:

1. Open the [Security tab](https://github.com/korovagg/drivyn/security) of this repository.
2. Click **Report a vulnerability** and describe the problem, the affected version and steps to reproduce (a proof of concept is welcome).

You can expect an initial response within a few days. Once the issue is confirmed and fixed, a new release is published and the advisory is disclosed with credit (unless you prefer to stay anonymous).

## Scope

In scope:

- bypassing the URL allowlist, the SHA-1 check or the Authenticode vendor check before an installer runs;
- remote code execution, privilege escalation or unintended driver/program installation caused by Drivyn;
- vulnerabilities in how Drivyn invokes `winget`, `pnputil`, PowerShell or vendor installers (argument injection, path issues, unsafe temporary files);
- integrity of the self-update flow (update signature verification, update endpoint handling).

Out of scope:

- issues that require an attacker to already have administrator rights or write access to the Drivyn installation folder (e.g. `C:\Program Files\Drivyn`, where logs, downloads and driver backups are stored);
- vulnerabilities in Windows Update, `winget`, vendor installers or vendor servers themselves — report those to Microsoft, NVIDIA, AMD or Intel;
- SmartScreen warnings: the installers are not Authenticode-signed yet (see the README);
- missing hardening headers on GitHub-hosted pages.

## Supported versions

| Version | Supported |
|---|---|
| latest release | yes |
| older releases | no — update to the latest release |

## How Drivyn reduces risk

- Downloads use HTTPS only and every host (including each redirect hop) must be on the adapter's allowlist.
- Vendor installers are checked against the vendor's SHA-1 (when published) and must carry a valid Authenticode signature whose `CN` or `O` attribute exactly equals the expected vendor's legal name (`NVIDIA Corporation`, `Advanced Micro Devices, Inc.` / `Advanced Micro Devices`, `Intel Corporation`); substring matches are rejected.
- The UI runs without administrator rights. Privileged actions (installing updates, restoring a driver backup, restarting) are executed by a short-lived elevated helper started through UAC over a random named pipe.
- Windows Update drivers are downloaded and installed by the Windows Update Agent, not by Drivyn.
- Self-updates are verified by the Tauri updater with the minisign public key embedded in the app.
- Drivers are exported and a System Restore point is attempted before driver installs.
- No telemetry; network endpoints are listed in the README.
