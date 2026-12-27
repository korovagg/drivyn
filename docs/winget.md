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

## Automatic manifest updates (`WINGET_TOKEN`)

`.github/workflows/winget.yml` runs when a GitHub Release is published (or manually via
`workflow_dispatch`). It installs `wingetcreate` and runs `wingetcreate update --submit` with the
installer URL and the release version. Without a token the workflow only prints a notice and does
nothing; to enable it, add a repository secret called **`WINGET_TOKEN`**.

`wingetcreate` opens the pull request in `microsoft/winget-pkgs` from your fork, which the
automatic `GITHUB_TOKEN` cannot do. Use a **classic personal access token with the `public_repo`
scope**:

### 1. Create the token

1. Open GitHub → click your avatar → **Settings** → **Developer settings** → **Personal access
   tokens** → **Tokens (classic)** → **Generate new token (classic)**.
2. Fill in:
   - **Note:** `Drivyn winget updates` (any name);
   - **Expiration:** for example one year (when it expires, generate a new token and replace the
     secret);
   - **Select scopes:** tick **`public_repo`** only. Nothing else is needed.
3. Click **Generate token**, copy the value (`ghp_…`). GitHub shows it only once.

### 2. Add the secret to the repository

**In the browser:** open
`https://github.com/korovagg/drivyn/settings/secrets/actions` → **New repository secret** → name
`WINGET_TOKEN`, value = the token → **Add secret**.

**Or with the GitHub CLI:**

```powershell
gh secret set WINGET_TOKEN --repo korovagg/drivyn
```

(paste the token when prompted). Check that the secret exists with
`gh secret list --repo korovagg/drivyn`.

### 3. How it is used

- **Automatically:** publish a GitHub Release (the `Release` workflow creates a draft; publishing
  it triggers the `Winget` workflow, which opens or updates the manifest pull request).
- **Manually:** GitHub → **Actions** → **Winget** → **Run workflow** → enter the version without
  `v` (for example `0.2.0`). The release assets must already be published.
- Check the result in **Actions** for the `Winget` run and in the pull requests of
  `microsoft/winget-pkgs`.

### Notes

- `wingetcreate update` looks up the current manifest in `microsoft/winget-pkgs`, so the package
  must already be merged there. Until the first manifest PR (#518904) is merged, update that PR
  manually by editing its files in the fork branch.
- The token is only exposed to this repository's workflows. Do not commit it or put it into
  `.github/dependabot.yml` / code; if it leaks, revoke it on the same **Tokens (classic)** page.

## Notes

- `InstallerSwitches.Silent = /S` and `SilentWithProgress = /S` are the standard NSIS switches;
  Tauri's NSIS installer also supports `/UPDATE` for in-place upgrades performed by Drivyn itself.
- Do not change the PackageIdentifier or Publisher after the first submission; both are part of the
  package identity (`Korowin.Drivyn`, publisher `Korowin`).
- `AppsAndFeaturesEntries` are not needed: the NSIS installer registers a regular uninstall entry
  with the display name Drivyn.
