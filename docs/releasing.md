# Release runbook

Drivyn releases are built by GitHub Actions on `v*` tags and published manually from a draft. The
updater artifacts are signed with the Tauri updater key, which is what installed copies verify.

## One-time setup

1. **Updater signing key.** The private key was generated with `pnpm tauri signer generate -w <path>`
   and its public part is stored in `src-tauri/tauri.conf.json` (`plugins.updater.pubkey`). Keep the
   private key offline (two copies) and add it to the repository secrets:
   - `TAURI_SIGNING_PRIVATE_KEY` — the key content (or a path, but content is what works in CI);
   - `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` — the key password, or an empty secret if it has none.

   Losing this key means already installed copies can no longer verify new updates: they would
   have to be reinstalled manually once with a build containing a new public key.

2. **GitHub Actions** is enabled for the repository (`Settings → Actions → General`). Workflows use
   only the automatic `GITHUB_TOKEN` (`permissions: contents: write` in `release.yml`).

3. **Repository topics / description** (optional): `windows`, `driver-updater`, `winget`, `tauri`.

## Version numbers

The version must be identical in four files (checked by `pnpm check:version`):

- `package.json`
- `src-tauri/tauri.conf.json`
- `src-tauri/Cargo.toml`
- `crates/drivyn-core/Cargo.toml`

`crates/drivyn-core` also owns the `User-Agent` string (`Drivyn/<version> (+https://github.com/korovagg/drivyn)`),
so keeping it in sync matters.

## Release steps

1. Bump the version in all four files, run `pnpm install` (updates `pnpm-lock.yaml` if needed),
   update `Cargo.lock` files if the version is recorded there, and merge the bump to `main`.
2. Make sure `main` is green in CI.
3. Tag and push:

   ```powershell
   git tag v0.1.0
   git push origin v0.1.0
   ```

4. Wait for the **Release** workflow to finish. It runs all checks, builds the NSIS installer with
   `tauri-action`, and creates a **draft** GitHub Release with:
   - `Drivyn_<version>_x64-setup.exe` — the per-machine installer;
   - `Drivyn_<version>_x64-setup.exe.sig` — updater signature (generated because
     `bundle.createUpdaterArtifacts` is `true`);
   - `latest.json` — the manifest read by installed copies from
     `https://github.com/korovagg/drivyn/releases/latest/download/latest.json`.
5. Review the draft: check the notes, confirm the installer is present and that the file name matches
   `Drivyn_<version>_x64-setup.exe`. Optionally run the installer on a clean VM before publishing.
6. **Publish the release** (not a draft, not a prerelease). Only now does `/releases/latest` point to it.
7. Update the winget manifest (see [winget.md](winget.md)).
8. Verify the self-update path when a previous version is installed: the older app should offer the
   new version on startup (or via “Check for app updates”), verify the signature, install and relaunch.

## Rollback

- Bad installer build: delete the draft (nothing was published) or, if already published, unpublish
  it and re-tag a fixed patch release (`v0.1.1`). Never reuse a published tag.
- Bad `latest.json`: installed apps see it as “no update” or a failed check; fix by publishing a
  new release. The URL `/releases/latest` always follows the newest published, non-prerelease release.

## Authenticode signing (optional, disabled in v1)

v1 installers are unsigned; SmartScreen may warn on first launch (documented in the README). The
release workflow already has a dormant hook: when the secret `WINDOWS_CERTIFICATE` (base64 `.pfx`)
exists, the certificate is decoded to `%RUNNER_TEMP%\drivyn-authenticode.pfx`. To activate signing:

1. Add secrets `WINDOWS_CERTIFICATE` (base64 PFX), `WINDOWS_CERTIFICATE_PASSWORD`,
   `WINDOWS_CERTIFICATE_THUMBPRINT` (SHA-1 thumbprint of the certificate).
2. In a release workflow step before the build, import the PFX into the runner certificate store
   (`Import-PfxCertificate -FilePath $env:WINDOWS_CERTIFICATE_PATH -CertStoreLocation Cert:\CurrentUser\My -Password ...`)
   and configure Tauri signing (`bundle.windows.certificateThumbprint`, `digestAlgorithm`,
   `timestampUrl`) or a custom `bundle.windows.signCommand` that calls `signtool.exe` for the app
   executable and the NSIS installer.
3. Re-run the release workflow. Note that the updater signature (`.sig`) is independent of
   Authenticode — both are applied to the same installer.

## Pre-launch checklist

- [ ] `LICENSE` copyright holder is up to date (`Korowin`).
- [ ] README privacy/endpoint table matches the adapters (`http` allowlists).
- [ ] The name “Drivyn” has been re-checked for conflicts before the first public release.
- [ ] Dependencies are current; `cargo audit` / `pnpm audit` reviewed (optional, not part of CI).
- [ ] A clean VM test was done for Windows 10 22H2 and Windows 11, English and Russian locales.
