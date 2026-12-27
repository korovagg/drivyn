# AMD pages notes

AMD does not publish a driver API. The adapters read official amd.com pages and the registry.
Snippets of real pages are stored in `crates/drivyn-core/tests/fixtures/`.

## User-Agent for amd.com

`www.amd.com` is behind bot protection: requests with the default
`Drivyn/<version> (+https://…)` agent, `curl/…`, or a short `Mozilla/5.0 … Drivyn/<version>` agent
hang until the request timeout or are reset. AMD page requests therefore use a Chrome-compatible
agent ending with the version token (`PAGE_USER_AGENT`):

```
Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Drivyn/<version>
```

Do not append anything after the version token: a `(+https://…)` suffix is rejected. All other
requests keep the plain `Drivyn/<version> (+https://github.com/korovagg/drivyn)` agent.

## Radeon graphics (Adrenalin)

Source page: `https://www.amd.com/en/support/download/drivers.html`

The “Windows 10/11 Drivers” block links the auto-detect installer:

```
https://drivers.amd.com/drivers/installer/26.20/whql/amd-software-adrenalin-edition-26.12.1-minimalsetup-261214_web.exe
```

`parse_adrenalin_page` extracts the first link matching
`drivers.amd.com/.../amd-software-adrenalin-edition-<version>-minimalsetup...exe`; the version is
`26.12.1`.

Installed version (`installed_adrenalin_version`):

1. `HKLM\SOFTWARE\AMD\CN` value `RadeonSoftwareVersion`;
2. otherwise the display class key
   `HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\NNNN`
   value `RadeonSoftwareVersion`.

If neither value exists (driver installed without Radeon Software, or a very old package), no AMD
GPU offer is made: comparing `DriverVersion` (`32.0.x.x`) with the Adrenalin version is meaningless.
Versions are compared as numeric tuples (`26.12.1` > `26.9.1`).

The installer is started without arguments (vendor wizard): the auto-detect installer picks the
right package for the detected GPU and Ryzen chipset. The Authenticode signer certificate's `CN` or
`O` attribute must exactly equal `Advanced Micro Devices, Inc.` or `Advanced Micro Devices`
(substring matches are rejected; see `subject_matches_vendor` in `install.rs`).

## Download requests to drivers.amd.com

The download CDN (Akamai) redirects requests without a same-site `Referer` to
`https://www.amd.com/en/resources/support-articles/faqs/Download-Incomplete.html` (HTTP 302),
regardless of the User-Agent. With `Referer: https://www.amd.com/` it serves the installer itself
(`200`, `Content-Type: application/octet-stream`). Drivyn sends that Referer plus the
Chrome-compatible AMD user agent for AMD downloads only (`DownloadHeaders` in `http.rs`,
`DOWNLOAD_REFERER` in `vendors/amd.rs`). `download_to_file` rejects `text/html` responses instead
of saving an HTML page as an installer.

## Ryzen chipset

The chipset package is the same across chipsets of a platform, so the "Details" link is chosen from
the CPU model (`chipset_page_for_cpu`):

| CPU (WMI `Win32_Processor.Name`) | Page |
|---|---|
| Ryzen 1000–5000 (model number 1xxx–5xxx), Athlon | `https://www.amd.com/en/support/downloads/drivers.html/chipsets/am4/b550.html` |
| Ryzen 7000/9000 (7xxx/9xxx) | `https://www.amd.com/en/support/downloads/drivers.html/chipsets/am5/b650.html` |
| Threadripper, unknown names | fallback to the AM5 B650 page |

The AM4 and AM5 pages currently link the same package (`amd_chipset_software_<version>.exe`); the
page is used to read the latest version and is stored as the item's `details_url`.

`parse_chipset_page` extracts the link and version, e.g. `8.11.26.148`.

Installed version (`installed_chipset_version`): the Apps & Features entry — uninstall keys under
`HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall` (64-bit and 32-bit views, plus the
explicit `WOW6432Node` path); `DisplayName` contains `AMD Chipset` or `AMD_Chipset`, the value is
`DisplayVersion`. The package version is what AMD publishes as the chipset driver revision.

The chipset offer is shown when the machine looks like an AMD platform (AMD CPU or an AMD PnP
device) and an installed chipset package version is found. The chipset installer is started without
arguments.

## Chipset installer launcher

`amd_chipset_software_<version>.exe` is an NSIS wrapper (`7z e … "[NSIS].nsi"` exposes the
script). It extracts the Qt Installer Framework payload, starts the real GUI installer without
waiting (`Exec "$INSTDIR\QT_Dependencies\setup.exe"`, window “AMD Chipset Software Installer”),
focuses that window and quits with exit code **2**. The Qt installer keeps running and performs the
installation.

The Qt installer and its child processes stay in the Windows job object Drivyn assigns to the
launched installer (the wrapper runs elevated with Drivyn and does not break away). Drivyn waits
until the whole process tree has finished, then re-reads the installed version: a version equal to
or newer than the offered one counts as success even though the launcher exit code was non-zero; an
unchanged version reports `UpdateNotApplied` with `installed`/`available` params (for example a
cancelled wizard). The same version check applies to `amd:gpu` via
`installed_adrenalin_version()`; NVIDIA and Intel items have no registry post-install check and rely
on the installer exit code.

## Limitations

- HTML scraping is fragile: a redesign of amd.com breaks parsing. The adapter then returns
  `VendorUnavailable` (“Could not check AMD”) and the rest of the scan keeps working.
- The chipset page is chosen from a small CPU-to-platform map; future platforms may need a new
  entry.
- Radeon GPU/Adrenalin parsing and version comparison are covered by fixture tests; the Adrenalin
  installer path has not been tested on AMD graphics hardware.
