# NVIDIA lookup notes

NVIDIA has no documented public driver API. Two endpoints used by nvidia.com itself are stable enough
and have been used by community tools for years. Both responses are captured in
`crates/drivyn-core/tests/fixtures/`.

## 1. GPU name → product family id (`pfid`)

```
GET https://www.nvidia.com/Download/API/lookupValueSearch.aspx?TypeID=3
```

Returns XML (`LookupValueSearch/LookupValues/LookupValue`) with 1001 entries:

```xml
<LookupValue ParentID="1">
<Name>NVIDIA GeForce RTX 4070</Name>
<Value>1015</Value>
</LookupValue>
```

Older entries omit the `NVIDIA ` prefix (`GeForce GTX 1060`), newer ones include it. Matching
(`match_gpu_pfid`):

1. exact match after lower-casing, collapsing whitespace and dropping an optional `NVIDIA ` prefix;
2. otherwise the longest lookup entry that is a prefix of the WMI adapter name. This handles
   `NVIDIA GeForce GTX 1060 6GB` (WMI) vs `GeForce GTX 1060` (lookup, duplicated ids 817/821 — the
   first one is used). Truncated names do not steal more specific entries because only
   `adapter.starts_with(entry)` is accepted.

If no entry matches, the adapter returns no offer (logged) — the GPU is simply unknown.

## 2. Newest driver for a `pfid`

```
GET https://gfwsl.geforce.com/services_toolkit/services/com/nvidia/services/AjaxDriverService.php
    ?func=DriverManualLookup&pfid=1015&osID=57&languageCode=1033
    &isWHQL=1&dch=1&sort1=0&numberOfResults=1
```

(`psid` is optional; it was omitted in testing and the response is still correct.) Relevant fields of
`IDS[0].downloadInfo`:

| Field | Example |
|---|---|
| `Version` | `621.47` |
| `DownloadURL` | `https://us.download.nvidia.com/Windows/621.47/621.47-desktop-win10-win11-64bit-international-dch-whql.exe` |
| `ReleaseDateTime` | `Fri Dec 12, 2026` → `2026-12-12` |
| `DownloadURLFileSize` | `895.77 MB` → bytes |
| `DetailsURL` | nvidia.com details page |

`osID=57` covers Windows 10 and Windows 11 64-bit; `dch=1` and `isWHQL=1` restrict the result to
WHQL DCH drivers (same package for both OS families). Downloads come from `*.nvidia.com` and are
allowed by the adapter's host allowlist.

## Installed version mapping

Windows reports the driver as `32.0.15.8278` (WMI `Win32_VideoController.DriverVersion`). NVIDIA's
marketing version is the last five digits of the two trailing components: `15` + `8278` = `158278`
→ `58278` → **582.78**. The leading `1` is the DCH marker.

| WMI | Marketing |
|---|---|
| `32.0.15.8278` | `582.78` |
| `32.0.15.6094` | `560.94` |
| `31.0.15.5222` | `552.22` |
| `32.0.16.2147` | `621.47` |
| `30.0.14.7111` | `471.11` |

## Installation

The NVIDIA setup executable is started with `-s -noreboot` (silent, no automatic restart). The
downloaded file is checked with PowerShell `Get-AuthenticodeSignature` before launch: status must be
`Valid` and the signer certificate's `CN` or `O` attribute must exactly equal `NVIDIA Corporation`
(substring matches are rejected).

## Live check performed during development

On a machine with `NVIDIA GeForce GTX 1060 6GB` and installed driver `32.0.15.8278` the lookup
resolved to pfid `817`, the newest driver for Pascal was `582.78` — already installed, so no offer.
For an RTX 4070 (pfid 1015) the newest driver was `621.47`.

## Limitations

- NVIDIA Studio vs Game Ready: the lookup returns the current Game Ready (or Studio, depending on
  the default channel) WHQL driver; Drivyn does not offer a channel choice in v1.
- Notebook GPUs rely on the OEM variant names present in the lookup list; unknown variants are
  skipped silently.
- `-s -noreboot` was not executed against a real installer on the development machine (no newer
  driver was offered); the switch set is NVIDIA's long-standing documented silent installation
  option and is covered by the exit-code handling (0, 3010, 1641).
