# Microsoft Update Catalog notes

The catalog (`https://www.catalog.update.microsoft.com`) has no public API, so Drivyn uses its
HTML/ASP.NET endpoints directly. Parsing lives in `crates/drivyn-core/src/catalog.rs` and is
covered by captured fixtures in `crates/drivyn-core/tests/fixtures/catalog-*`.

## Endpoints

### Search

```
GET https://www.catalog.update.microsoft.com/Search.aspx?q=<token>&scol=DateComputed&sdir=desc[&p=<page>]
```

- `<token>` is the base hardware id without bus prefix, subsystem or revision:
  `VEN_10EC&DEV_8168` (PCI, HDAUDIO, ACPI) or `VID_046D&PID_C539` (USB), URL-encoded
  (`&` → `%26`).
- `scol=DateComputed&sdir=desc` sorts by date, newest first.
- `p` is **zero-based**: the first page has no `p`, page 2 is `&p=1`, page 3 is `&p=2`.
  25 rows per page. Search is a full-text match, so the results contain unrelated packages
  and must be filtered client-side.
- Each result row has `id="<guid>_R<n>"` and cells: title (1), products (2), classification (3),
  last updated `M/D/YYYY` (4), version or `n/a` (5), human size and hidden `originalSize`
  in bytes (6), download input with the update guid as id (7).
- `id="ctl00_catalogBody_updateMatches"` marks the results table;
  `id="ctl00_catalogBody_nextPageLink"` marks a next page;
  `ctl00_catalogBody_noResultText` / "We did not find any results" marks an empty result.

### Update details

```
GET https://www.catalog.update.microsoft.com/ScopedViewInline.aspx?updateid=<guid>
```

Useful fields:

- `id="driverhwIDs"` block: `Supported Hardware IDs`, one `<div>` per id, lower-case with bus
  prefix (`pci\ven_10ec&dev_8168&subsys_…&rev_…`, `usb\vid_046d&pid_c539`).
- `id="archDiv"`: `Architecture:` list (`AMD64`, `ARM64`); only AMD64/X64 packages are offered.
- `span id="ScopedViewHandler_version"`, `ScopedViewHandler_versionDate`,
  `ScopedViewHandler_driverClass`.

### Download link

```
POST https://www.catalog.update.microsoft.com/DownloadDialog.aspx
Content-Type: application/x-www-form-urlencoded
Referer: https://www.catalog.update.microsoft.com/

updateIDs=[{"size":0,"languages":"","uidInfo":"<guid>","updateID":"<guid>"}]
```

The response is JavaScript with `downloadInformation[0].files[N].url`, `.digest` (base64
SHA-1), `.sha256` (base64 SHA-256), `.fileName`. The first file is used. URLs on
`catalog.s.download.windowsupdate.com` are served over HTTPS; older `http://` links are
upgraded to `https://`. Allowlisted download hosts: `catalog.s.download.windowsupdate.com`,
`download.windowsupdate.com`, `*.download.windowsupdate.com`,
`catalog.sf.dl.delivery.mp.microsoft.com`.

## Which devices are looked up

`catalog::candidates` selects real hardware (`is_real_hardware`: PCI/USB/HDAUDIO/ACPI) that is
not owned by a dedicated adapter:

- `Vendor::Nvidia` and `Vendor::Amd` devices are skipped (GPU and chipset adapters own them),
  and so are the raw NVIDIA/AMD hardware ids (`VEN_1002`, `VEN_1022`, `VEN_10DE`, `VEN_12D2`)
  even when Windows labels the device with a generic Microsoft driver name such as
  `PCI standard host CPU bridge`;
- Intel devices matched by an Intel DSA package (the package's hardware ids are returned in
  `VendorCheck.covered_hardware_ids`) are skipped; unmatched Intel devices (LAN, ME, RST,
  Serial IO, …) are checked in the catalog;
- OS-generic platform tokens (`VEN_PNP`, `VEN_ACPI`, `VEN_MSFT`) are skipped: ACPI/PNP pseudo
  devices (power button, timers, PCI standard bridges, Motherboard resources, TPM, …) have no
  driver packages in the catalog (live search returns “We did not find any results”) and are
  updated only through Windows updates;
- devices with a pending Windows Update driver (`wua.rs` hardware id) are skipped;
- devices whose current driver provider is Microsoft are included when they are real
  third-party hardware (a generic Windows driver can be replaced by a vendor package from the
  catalog).

Devices are grouped by their base token (`VEN_…&DEV_…` / `VID_…&PID_…`): several instances are
one catalog lookup with the union of hardware ids and the highest installed version. Devices
without a token are skipped. A candidate remembers whether its installed driver comes from
Microsoft (`provider_is_microsoft`).

## Selecting a package

1. Fetch up to 3 search pages; keep entries with classification `Drivers*`, with a numeric
   version (from the `Version` column or the title parentheses/trailing version when the column
   says `n/a`), deduplicated by update id.
2. Keep entries whose `Products` cell applies to the current Windows:
   - Windows 11: `… Client, version XXH2 and later …` (also the catalog's `Windows - Client,
     version 21H2 and later` spelling) compared with the current `DisplayVersion` (e.g. `24H2`,
     `26H2`) or the build as fallback;
   - Windows 10: `version <label> and later` (`1809`, `1903`, `1909`, `2004`, `20H2`, `21H1`,
     `21H2`, `22H2`), `Vibranium and later` (build ≥ 19041), `Windows 10 Anniversary Update and
     Later …` / `Windows 10 and later drivers` (any supported Windows 10);
   - Windows 8.1/7, Server segments never apply.
3. Order by version (numeric, descending), then date.
4. For the first up-to-5 packages fetch the details page and accept the first one whose
   `Supported Hardware IDs` contain one of the device hardware ids (prefix match at a `&`/`\`
   boundary) and whose architecture includes `AMD64`/`X64` (or is empty).

The device is an update (`should_offer`) when the package version is newer than the installed
driver version (`version::is_newer`). Devices running a generic Microsoft inbox driver
(`provider` Microsoft, version `10.0.x`) also accept a vendor package from the catalog even
when the vendor version scheme is numerically lower (for example Realtek audio `6.0.x` versus
the Windows inbox driver `10.0.x`); the vendor package is recognised by the `Driver Provider`
field of the details page (`ScopedViewHandler_driverProvider`). Packages whose provider is
Microsoft are compared numerically only, so an inbox package is never downgraded.

Otherwise the device is reported under “Up to date” with the installed version as latest. When
no package matches, the device is still reported as checked (if it has an installed driver
version). Lookup failures leave the device out of `checked_hardware_ids`, so the Windows Update
fallback list still shows it; if every lookup fails the source reports `catalog_unavailable`.

## Installation

`catalog::install` (runs in the elevated helper as part of an install job):

1. `DownloadDialog.aspx` POST → download URL + checksums.
2. Download the `.cab` to `downloads\<item>.cab`.
3. Verify SHA-256 when present (otherwise SHA-1) and the `MSCF` CAB magic.
4. Extract with `expand.exe -F:*` into `downloads\<item>.files`.
5. Decode INFs (UTF-16LE/UTF-8 via `decode_console_bytes`), parse `DriverVer` and the models
   hardware ids. Select the INF whose version satisfies the offered version and whose hardware
   ids match the device; fail with `catalog_package_invalid` otherwise.
6. Every `.cat` in the package must pass `Get-AuthenticodeSignature` with status `Valid`
   (`install::verify_any_authenticode`; the helper restricts `PSModulePath` to Windows
   PowerShell modules so the Security module loads even when the app was started from
   PowerShell 7).
7. `pnputil.exe /add-driver <inf> /install`; exit code 0 or 3010/1641 (restart required) is
   success, anything else is `driver_install_failed` with the pnputil output tail.
8. Without a requested restart, re-read the installed driver version (`Win32_PnPSignedDriver`
   through `hardware::detect`) and require it to satisfy the offered version, otherwise
   `update_not_applied`.
9. Remove the `.cab` and extracted directory.

The safety step (driver export + restore point) runs before every driver job as usual; the
backup restore dialog can roll a catalog driver back with `pnputil`.

## Limitations

- The catalog is an undocumented ASP.NET site: markup changes break parsing and surface as
  `catalog_unavailable` in the source error card; fixtures keep the parser honest.
- No on-disk cache: every scan repeats the lookups (about 1–3 requests per unique device token,
  up to 5 detail pages). Lookups run with concurrency 4 and only the first 3 result pages are
  read.
- The catalog only has packages Microsoft publishes there: many OEM-specific devices (for
  example laptops whose Realtek audio package is tied to a specific `SUBSYS`) have no matching
  package and stay “up to date” with their installed version.
- `pnputil` installs only the driver INF from the package; optional vendor software bundled in
  the `.cab` (control panels, services) is not run.
- Only x64 (`AMD64`) packages are offered; ARM64 is out of scope.
