# Intel DSA data feed notes

Intel Driver & Support Assistant (DSA) uses a public data feed:

```
GET https://dsadata.intel.com/data/en
```

It returns a zip archive (~150 KB at the time of writing) with response headers `X-DSA-Version`
(e.g. `26.1.0.0`) and `X-DSA-Hash`. The archive contains `software-configurations.json` (445 KB in
the live feed) plus DSA binaries and rules that Drivyn ignores.

## Schema of `software-configurations.json`

An array of package configurations (34 entries in the live feed). Fields used by Drivyn:

```jsonc
{
  "Id": 932855,
  "Version": "24.90.0",                          // package version (not the driver version)
  "DisplayReleaseDate": "2026-10-30T00:00:00Z",
  "Name": "Intel® Wireless Wi-Fi Drivers for Windows® 10 and Windows 11*",
  "Url": "https://www.intel.com/content/www/us/en/download/19351/...",
  "InstallOptions": "",                          // extra switches when silent install is allowed
  "AllowSilentInstallation": false,              // true only for legacy packages
  "Files": [
    {
      "Url": "https://downloadmirror.intel.com/932855/WiFi-24.90.0-Driver64-Win10-Win11.exe",
      "Hash": "69c6d8d98950759bc141a3744641a13b8c182c75",   // SHA-1 of the file
      "Size": 66323056,
      "OperatingSystems": ["windows-10-22h2-64", "windows-11-21h2-64", "...", "windows-11-26h2-64"]
    }
  ],
  "Components": [
    {
      "Category": "Wireless",
      "Version": "24.90.0.3",                    // driver version of the component
      "DetectionValues": [
        "VEN_8086&DEV_02F0&SUBSYS_*8086",        // PCI hardware id pattern (bus prefix omitted)
        "..."
      ],
      "OperatingSystemOverrides": ["..."]
    }
  ]
}
```

`IntelSystemOnly`, `ForceReboot`, `IsBeta`, `IsCritical`, `BoardNumbers`, `ModelNumbers`, `GroupId`,
`Details`, `ExtendedDetails` and the `Components` fields `VersionDisplayMask`,
`VersionComparisonMask`, `RevisionDate`, `DetectionType`, `DchDriver` exist as well and are not
needed by Drivyn.

## How Drivyn uses it (`crates/drivyn-core/src/vendors/intel.rs`)

1. Downloads the feed (size limited to 32 MB) and extracts `software-configurations.json` from the
   zip in memory. The whole feed is re-downloaded on every scan (no cache on disk).
2. **Scope filter** (`category_for_config`): only packages whose name is about Wi-Fi, Bluetooth or
   graphics are considered. Suites and utilities are excluded by keyword: `killer`, `proset`,
   `arc control`/`arct control`, `utility`, `suite`, `identification`, `npu`, `performance package`,
   `connectivity`, `media accelerator`. There is no Intel chipset package in the feed (chipset INF
   updates arrive through Windows Update instead).
3. **OS filter**: `Files[0].OperatingSystems` must contain a 64-bit entry of the current family —
   `windows-11-…-64` when `CurrentBuildNumber >= 22000`, otherwise `windows-10-…-64`. This drops
   legacy Windows 7/8 packages and 32-bit-only packages.
4. **Hardware match**: every `DetectionValues` pattern is compared with the hardware ids of all PnP
   devices (`Win32_PnPSignedDriver.HardWareID`):
   - the bus prefix (`PCI\`, `USB\`) is stripped from the hardware id;
   - matching is case-insensitive; `*` matches any text; segments must appear in order; trailing
     hardware id parts (`&SUBSYS_…`, `&REV_…`, instance path) are allowed;
   - a pattern without `*` must end at a separator or at the end of the id, so
     `VEN_8086&DEV_462` does not match `DEV_4626`.
5. **Version comparison**: `Components[].Version` (the real driver version, e.g. `24.90.0.3`,
   `32.0.101.9261`) is compared numerically with the installed `DriverVersion` of the matched device.
   The package `Version` (`24.90.0`) is *not* used for comparison — Intel's own FAQ notes that the
   download-center package version and the installed driver version differ.
6. **Offer**: download URL, SHA-1 (`Hash`), size and `Url` (details) come from the first file.
   Silent arguments are used only when `AllowSilentInstallation` is `true` (`InstallOptions`,
   falling back to `-s`). Current Wi-Fi/Bluetooth/graphics packages have
   `AllowSilentInstallation: false`, so Drivyn starts the vendor installer interactively and waits
   for it to close.

## Findings from the live feed (2026-12-26)

- In-scope packages included: Wi-Fi `24.90.0` (driver `24.90.0.3`, 66 MB), Bluetooth `24.90.0`
  (driver `24.90.0.3`, 72 MB), `Intel® Arc™ Graphics - Windows*` `32.0.101.9261` (901 MB, component
  version `32.0.101.9261`, install options `--nouninstall`, silent not allowed), `Intel® 11th - 14th
  Gen Processor Graphics` `32.0.101.7095` (776 MB).
- Excluded: Killer Performance Suite (163–203 MB), Connectivity Performance Suite, Arc Control, NPU
  driver, Network Adapter drivers, legacy Windows 7/Vista packages.

## Limitations

- `X-DSA-Hash` caching is not implemented in v1; every scan downloads the feed again.
- Intel graphics packages are installed through Intel's wizard (interactive), not silently.
- If Intel changes the feed format, parsing fails with `ErrorCode::VendorUnavailable` and the rest of
  the scan continues.
