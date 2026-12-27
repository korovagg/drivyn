# Publishing Drivyn to winget

The winget package identifier is **`Korowin.Drivyn`**. The manifest templates live in
`packaging/winget/` and reference the per-machine NSIS installer published on GitHub Releases.
Keep the winget `Scope: machine` in sync with `bundle.windows.nsis.installMode = "perMachine"` in
`src-tauri/tauri.conf.json`.

## Submitting a manifest

1. Download `Drivyn_<version>_x64-setup.exe` from the published GitHub Release and compute its
   SHA-256:

   ```powershell
   Get-FileHash .\Drivyn_<version>_x64-setup.exe -Algorithm SHA256 | Select-Object -ExpandProperty Hash
   ```

2. Copy the three templates from `packaging/winget/` and replace `{{VERSION}}` (without the leading
   `v`) and `{{SHA256}}` (lower-case hex digest). The file names must be exactly:

   ```
   Korowin.Drivyn.yaml
   Korowin.Drivyn.installer.yaml
   Korowin.Drivyn.locale.en-US.yaml
   ```

3. Submit a pull request to [`microsoft/winget-pkgs`](https://github.com/microsoft/winget-pkgs)
   (Windows Package Manager client required):

   ```powershell
   winget install Microsoft.WingetCreate   # if wingetcreate is not installed yet
   wingetcreate submit .\manifests\k\Korowin\Drivyn\<version>\
   ```

   `wingetcreate` has no separate local validation command: `submit` checks the manifest before
   opening the PR, and the winget-pkgs validation pipeline checks it again. All three files share
   one `ManifestVersion`; bump them together if `wingetcreate` targets a newer schema.

   Alternatively, with [Komac](https://github.com/russellbanks/Komac): `komac update Korowin.Drivyn --version <version> --urls <installer url> --submit`.

4. Verify on a clean machine:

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

This updates the version, installer URL and SHA-256 automatically and opens a pull request.

## Automatic manifest updates

`.github/workflows/winget.yml` runs when a GitHub Release is published (or manually via
`workflow_dispatch`). It installs `wingetcreate` and runs `wingetcreate update --submit` with the
installer URL and the release version. To enable it, add a repository secret:

- `WINGET_TOKEN` — a classic GitHub personal access token with the `public_repo` scope (the
  workflow token cannot open pull requests in `microsoft/winget-pkgs`).

Without the secret the workflow only prints a notice and the manifest is updated manually. The
automatic update requires `Korowin.Drivyn` to already be present in `microsoft/winget-pkgs`; while
the first manifest is still in review, update the PR manually with the API steps or
`wingetcreate update` locally.

## Notes

- `InstallerSwitches.Silent = /S` and `SilentWithProgress = /S` are the standard NSIS switches;
  Tauri's NSIS installer also supports `/UPDATE` for in-place upgrades performed by Drivyn itself.
- Do not change the PackageIdentifier or Publisher after the first submission; both are part of the
  package identity (`Korowin.Drivyn`, publisher `Korowin`).
- `AppsAndFeaturesEntries` are not needed: the NSIS installer registers a regular uninstall entry
  with the display name Drivyn.
