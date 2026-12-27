# Publishing Drivyn to winget

The winget package identifier is **`Korowin.Drivyn`**. The manifest templates live in
`packaging/winget/` and reference the per-machine NSIS installer published on GitHub Releases.
Keep the winget `Scope: machine` in sync with `bundle.windows.nsis.installMode = "perMachine"` in
`src-tauri/tauri.conf.json`.

## First submission (after the first public release is published)

1. Download `Drivyn_<version>_x64-setup.exe` from the published GitHub Release and compute its SHA-256:

   ```powershell
   Get-FileHash .\Drivyn_0.1.0_x64-setup.exe -Algorithm SHA256 | Select-Object -ExpandProperty Hash
   ```

2. Copy the three templates from `packaging/winget/` and replace `{{VERSION}}` (without the leading
   `v`) and `{{SHA256}}` (lower-case hex digest). The file names must be exactly:

   ```
   Korowin.Drivyn.yaml
   Korowin.Drivyn.installer.yaml
   Korowin.Drivyn.locale.en-US.yaml
   ```

3. Validate the manifest locally (Windows Package Manager client required):

   ```powershell
   winget install Microsoft.WingetCreate
   wingetcreate validate .\manifests\k\Korowin\Drivyn\<version>\
   ```

   With the three YAML files in one folder, `wingetcreate validate <folder>` is enough. Fix any
   schema errors it reports (the `ManifestVersion` in the templates is 1.10.0; bump all three files
   together if `wingetcreate` targets a newer schema).

4. Submit a pull request to [`microsoft/winget-pkgs`](https://github.com/microsoft/winget-pkgs):

   ```powershell
   wingetcreate submit .\manifests\k\Korowin\Drivyn\<version>\
   ```

   or with [Komac](https://github.com/russellbanks/Komac): `komac update Korowin.Drivyn --version <version> --urls <installer url> --submit`.
   The validation pipeline takes from hours to a few days; the README lists GitHub Releases as the
   primary download until the manifest is merged.

5. Verify on a clean VM:

   ```powershell
   winget install Korowin.Drivyn
   winget list Korowin.Drivyn
   ```

   The files must land in `C:\Program Files\Drivyn` and the uninstall entry must be under
   `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall` (per-machine).

## Updating the manifest for a new release

After a new GitHub Release is published:

```powershell
wingetcreate update Korowin.Drivyn --version <new version> --urls https://github.com/korovagg/drivyn/releases/download/v<new version>/Drivyn_<new version>_x64-setup.exe --submit
```

This updates the version, installer URL and SHA-256 automatically and opens a PR. Make sure the PR
is merged before announcing the release as available via winget.

## Notes

- `InstallerSwitches.Silent = /S` and `SilentWithProgress = /S` are the standard NSIS switches;
  Tauri's NSIS installer also supports `/UPDATE` for in-place upgrades performed by Drivyn itself.
- Do not change the PackageIdentifier or Publisher after the first submission; both are part of the
  package identity (`Korowin.Drivyn`, publisher `Korowin`).
- `AppsAndFeaturesEntries` are not needed: the NSIS installer registers a regular uninstall entry
  with the display name Drivyn.
