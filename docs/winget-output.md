# winget output notes

`winget list --upgrade-available --disable-interactivity --accept-source-agreements` prints a table
like this:

```
Name                                                         Id                                     Version       Available     Source
--------------------------------------------------------------------------------------------------------------------------------------
Antigravity 2.42.0                                           Google.Antigravity                     2.42.0        2.43.1        winget
...
NVIDIA Системное программное обеспечение PhysX 9.23.1019     Nvidia.PhysX                           9.23.1019     9.26.0703     winget
...
30 upgrades available.
2 package(s) have version numbers that cannot be determined. Use --include-unknown to see all results.
```

## Parser notes (`crates/drivyn-core/src/winget/parse.rs`)

1. **Encoding.** The output is valid UTF-8 (Cyrillic app names survive redirecting stdout to a
   file). `decode_console_bytes` decodes UTF-8 first, understands UTF-16 with a BOM, and falls back
   to the system OEM code page (`MultiByteToWideChar(CP_OEMCP)`) for tools or configurations that
   emit OEM bytes.
2. **The separator line is one solid run of dashes**, not per-column dash runs. Column positions
   cannot be derived from it.
3. **The header row gives column positions, not labels.** Column starts are the character positions
   of the header tokens (`Name`, `Id`, `Version`, `Available`, `Source`). The header text is never
   interpreted, so the parser does not depend on the language winget prints.
4. **The Name cell can touch the Id.** Longer names are cut to the column width and separated from
   the Id by a single space (for example `… - 14.52.37025 Microsoft.VCRedist.2015+.x64`), so
   splitting on two or more spaces fails for those rows. The parser slices the tail columns by
   header positions and splits the prefix before the Version column at its last whitespace: the last
   token is the Id (`+`, `@`, `~` are valid id characters), the rest is the Name.
5. **Rows may be misaligned** (for example if winget mis-measures wide characters). When the
   positional parse fails validation, the row is re-parsed from cells split on runs of two or more
   spaces, reading `Name…  Id  Version  Available  [Source]` from the right. This is covered by a
   synthetic test.
6. Parsing stops at the first line that is neither form, so footers such as `30 upgrades available.`
   are ignored regardless of language.
7. **`Unknown` installed versions are localized** (`Неизвестно`, …). Versions always contain a
   digit, so an installed version without digits is normalized to “no installed version known”.

## Installed-packages inventory (`winget list`)

The "up to date" list comes from a second call, `winget list --disable-interactivity
--accept-source-agreements`. Its table has the same five columns (`Name  Id  Version  Available
Source`), but `Available` is filled only for packages with an upgrade and `Source` is filled only
for known sources:

- `Source = winget` → packages managed by the winget source; packages whose id is not in the
  `--upgrade-available` result become "up to date" entries;
- `Source` empty (`ARP\…`, `MSIX\…` ids) → Apps & Features / Store entries that
  `winget upgrade --source winget` does not manage; they are ignored.

`parse_installed_rows` slices `Version`/`Source` by header positions and takes the Id as the last
token before the Version column (ids may contain backslashes). `--include-unknown` cannot be
combined with plain `list` (winget rejects it with `0x8A150002`), so packages with an unknown
version are simply absent from the inventory.

## Exit codes (from `doc/windows/package-manager/winget/returnCodes.md`)

| Code | Decimal | Meaning | Drivyn treatment |
|---|---|---|---|
| `0x8A15002B` | -1978335189 | update not applicable | skipped |
| `0x8A15004F` | -1978335153 | upgrade version not newer | skipped |
| `0x8A150068` | -1978335128 | package is pinned | skipped |
| `0x8A150109` | -1978334967 | restart required to finish installation | done + reboot flag |
| `0x8A15010B` | -1978334965 | restart initiated | done + reboot flag |
| `0x8A150014` | -1978335212 | no applications found | empty scan result |
| `0x8A150101`, `0x8A150103`, `0x8A150111` | | package / file in use | failed, `winget_package_in_use` ("the program is running…") |
| `0x8A150006`, `0x8A150049`, `0x8A150115` | | installer / MSI / custom installer failed | failed, `winget_installer_failed` (suggests closing the program; winget's output names the installer exit code and log) |
| `0x8A150105` | | disk full | failed, `winget_disk_full` |
| `0x8A150107` | | no network | failed, `winget_no_network` |
| `0x8A15003A`, `0x8A15010F` | | blocked by policy | failed, `winget_blocked_by_policy` |
| `0x8A15010A` | | restart required before install | failed, `winget_reboot_before_install` |
| other non-zero | | failure | failed, `winget_install_failed` with the code as `0x…` hex in `params.code` and the winget output tail (up to 1200 chars) in `detail` |
| no exit code | | process ended without a code | failed, `winget_install_failed` with `params.code = "unknown"` (`{{code}}` is always filled) |
| timeout (30 min) | | winget did not finish | failed, `winget_timeout` |

Failure codes are mapped by `failure_code_for_exit`; the UI shows a localized explanation plus the
raw winget output as detail text, and the same text goes to `drivyn.log`.

For Inno Setup packages winget returns `0x8A150006` with `Installer failed with exit code: 1` when
the silent installer aborts because the program is running (the installer suppresses its “already
running” message box and exits). Winget does not distinguish this case, so Drivyn maps the generic
installer failure codes to a message that suggests closing the program.

## Upgrade command

```
winget upgrade --id <PackageId> -e --source winget --silent \
  --accept-package-agreements --accept-source-agreements --disable-interactivity
```

Rows whose Source column is not `winget` (for example `msstore`) are not offered by Drivyn, because
the upgrade command targets the `winget` source. Output lines of the upgrade process are streamed to
the log and the UI log drawer.

The fixture used by the tests is `crates/drivyn-core/tests/fixtures/winget-list-ru.txt` — a real
capture byte-for-byte (UTF-8, including a Cyrillic PhysX row and the English footers).
