# Potflix release procedure

Checklist, in order. Each step names what it proves.

1. Bump `rust\Cargo.toml` `[workspace.package] version` to `X.Y.Z`.
   Proves the single version fact moved forward and nothing else did.
2. Run `cd rust; cargo update --workspace --offline`.
   Proves `rust/Cargo.lock` own-crate lines follow the bump with no network drift.
3. Update `CHANGELOG.md`: promote `## [Unreleased]` into `## [X.Y.Z] - YYYY-MM-DD`, leave a fresh empty `## [Unreleased]` above it.
   Proves the release notes describe only what changed since the last tag.
4. Run `powershell -ExecutionPolicy Bypass -File tools\check.ps1 -Build -Selftest`.
   Proves clippy, workspace tests, parity, the app build, and the headless selftest all pass on the bumped tree.
5. Run `git add rust/Cargo.toml rust/Cargo.lock CHANGELOG.md` then `git diff --cached --name-only`.
   Proves the check lists exactly `rust/Cargo.toml`, `rust/Cargo.lock`, `CHANGELOG.md` and nothing else is staged.
6. Run `git commit -m "release: vX.Y.Z"`.
   Proves the release is one commit with the standard message.
7. Run `git tag -a vX.Y.Z -m "Potflix X.Y.Z"`.
   Proves the annotated tag names the release.
8. Run `git push origin main --tags`.
   Proves the commit and the tag landed together on origin.
9. Run `git rev-parse vX.Y.Z^{commit}` vs `git rev-parse HEAD`.
   Proves the tag points at the pushed release commit and nothing else.
10. Run `powershell -ExecutionPolicy Bypass -File tools\make-installer.ps1`.
    Proves `dist\Potflix-Setup-X.Y.Z.exe` builds from the tagged exe version.
11. Hash installer and exe: `Get-FileHash dist\Potflix-Setup-X.Y.Z.exe`, `Get-FileHash dist\potflix.exe`.
    Proves both artifacts have recorded hashes before upload.
12. Confirm the `release` workflow (`.github/workflows/release.yml`) published both assets for tag `vX.Y.Z`. The workflow triggers on the tag push, rebuilds `dist\potflix.exe`, runs `tools\make-installer.ps1`, and publishes `dist\potflix.exe` plus `dist\Potflix-Setup-X.Y.Z.exe` as a full release with generated notes.
    Proves the installer and the exe are the downloadable release. No manual publish step remains.
13. Silent install: run `dist\Potflix-Setup-X.Y.Z.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /NOCANCEL` in a clean location.
    Proves the installer installs with no prompts.
14. Compare installed hash with `dist\potflix.exe`: `Get-FileHash` on the installed exe must equal the `dist\potflix.exe` hash.
    Proves the installed bytes are the built bytes.

`ci.yml` (`.github/workflows/ci.yml`) triggers on `pull_request`, on `push` to `main`, and on `workflow_dispatch`, so a release commit pushed to `main` gets a CI run; the release gate is step 4 (`check.ps1`), run on the exact tree that becomes the tag target.

`check.ps1`, `make-installer.ps1` and `make-icons.ps1` are build steps and stay; no release driver script exists on purpose.

`.github/workflows/release.yml` triggers on `push` tags `v*` and on `workflow_dispatch` (build only; publish is tag-only). It derives the version from the tag (leading `v` stripped) or, for `workflow_dispatch`, from `rust\Cargo.toml` `[workspace.package] version`. It builds with `tools\rust-build.ps1`, installs Pillow 13.0.0 and Inno Setup via Chocolatey (unpinned), and runs `tools\make-installer.ps1` with no version argument (the script reads the exe VERSIONINFO). Step 4 stays the manual release gate. The publish step creates a full release with generated notes.
