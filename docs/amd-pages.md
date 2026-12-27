# AMD pages notes

AMD does not publish a driver API. The adapters read official amd.com pages (HTML, ~180–830 KB) and
the registry. Snippets of the real pages are stored in `crates/drivyn-core/tests/fixtures/`.

## User-Agent for amd.com

`www.amd.com` is behind bot protection. During development, requests with the default
`Drivyn/<version> (+https://…)` agent, with `curl/…`, or with a short `Mozilla/5.0 … Drivyn/<version>`
agent either hung until the 60 s request timeout or were reset. Accepted:
`Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0
Safari/537.36 Drivyn/<version>` (a `(+https://…)` suffix after the version token was rejected again).
AMD page requests therefore use this browser-compatible agent (`PAGE_USER_AGENT`); all other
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

The download CDN (Akamai) redirects requests **without a same-site `Referer`** to
`https://www.amd.com/en/resources/support-articles/faqs/Download-Incomplete.html` (HTTP 302), whatever
the User-Agent (a real 0.1.0 bug: the AMD chipset download ended on that FAQ page). With
`Referer: https://www.amd.com/` the CDN serves the installer itself — `200`, `Content-Type:
application/octet-stream`, `Content-Length: 82193808` for the 8.11.26.148 chipset package. Drivyn sends
that Referer plus the browser-compatible AMD user agent for AMD downloads only (`DownloadHeaders` in
`http.rs`, `DOWNLOAD_REFERER` in `vendors/amd.rs`). As a safety net, `download_to_file` rejects
`text/html` responses instead of saving an HTML page as an installer.

## Ryzen chipset

The chipset package is the same across chipsets of a platform, so the "Details" link is chosen from
the CPU model (`chipset_page_for_cpu`):

| CPU (WMI `Win32_Processor.Name`) | Page |
|---|---|
| Ryzen 1000–5000 (model number 1xxx–5xxx), Athlon | `https://www.amd.com/en/support/downloads/drivers.html/chipsets/am4/b550.html` |
| Ryzen 7000/9000 (7xxx/9xxx) | `https://www.amd.com/en/support/downloads/drivers.html/chipsets/am5/b650.html` |
| Threadripper, unknown names | fallback to the AM5 B650 page |

On 2026-12-26 the AM4 pages (`am4/b550.html`, `am4/x570.html`) and the AM5 page (`am5/b650.html`)
all served the same package, `amd_chipset_software_8.11.26.148.exe`; the page is used to read the
latest version and is also stored as the item's `details_url`.

```
https://drivers.amd.com/drivers/amd_chipset_software_8.11.26.148.exe
```

`parse_chipset_page` extracts the link and version `8.11.26.148`.

Installed version (`installed_chipset_version`): the Apps & Features entry — uninstall keys under
`HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall` (64-bit and 32-bit views, plus the
explicit `WOW6432Node` path); `DisplayName` contains `AMD Chipset` or `AMD_Chipset`, the value is
`DisplayVersion` (e.g. `8.09.28.1124`). The package version is what AMD publishes as the chipset
driver revision.

The chipset offer is shown when the machine looks like an AMD platform (AMD CPU or an AMD PnP device)
and an installed chipset package version is found. The chipset installer is started without arguments.

## Chipset installer launcher (exit code 2)

`amd_chipset_software_<version>.exe` is an NSIS wrapper (`7z e ... "[NSIS].nsi"` exposes the
script). In the interactive path it extracts the Qt Installer Framework payload, starts the real
GUI installer without waiting (`Exec "$INSTDIR\QT_Dependencies\setup.exe"`, window title “AMD
Chipset Software Installer”), focuses that window and quits. In the 0.1.1 run on 2026-12-27 the
launched process exited with code **2** about 23 s after start, while the Qt installer kept running
for another ~2 minutes and installed `8.11.26.148` successfully (MSI log status 0, uninstall entry
`AMD Chipset Software` 8.11.26.148, `AMD_Chipset_Drivers` 8.11.26.148).

The Qt installer and the processes it starts stay in the Windows job object that Drivyn assigns to
the launched installer (the wrapper is elevated together with Drivyn and does not break away).
Drivyn therefore waits until the whole installer process tree has finished (for every vendor
installer), then re-reads `installed_chipset_version()` and compares it with the offered version:
a satisfying version turns the non-zero launcher exit code into success; an unchanged version
reports `UpdateNotApplied` with `installed`/`available` params (e.g. a cancelled wizard). The same
version check applies to `amd:gpu` via `installed_adrenalin_version()`; NVIDIA and Intel items have
no registry post-install check and rely on the installer exit code.

## Limitations

- HTML scraping is fragile by nature: a redesign of amd.com breaks parsing. The adapter then returns
  `VendorUnavailable` (“Could not check AMD”), and the rest of the scan keeps working.
- Chipsets whose pages are not covered by the canonical AM5 page in the future would need a page map;
  today AM4 and AM5 share the same chipset package version.
- Radeon GPU and Adrenalin were not exercised on live AMD graphics hardware during development (the
  development machine has an NVIDIA GPU); parsing and version comparison are covered by fixture
  tests. The chipset path was verified live on a Ryzen machine: installed package `7.09.23.2230`
  (read from the uninstall entry) vs. `8.11.26.148` on the chipset page produced the expected
  `amd:chipset` offer with the `drivers.amd.com` download URL.
- The interactive chipset installer was executed through Drivyn 0.1.1 (2026-12-27) and installed
  8.11.26.148; the 0.1.2 launcher-wait fix was verified with a synthetic wrapper test, not by a
  second AMD package install (the package was already current).
