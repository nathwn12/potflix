# Potflix release procedure

One fixed-tag release (`latest`, titled "Potflix") holds the current build.
Every publish overwrites its assets in place and refreshes its short notes
(version, commit, build date). Historical versioned releases stay untouched.

Publish:

1. Bump `rust\Cargo.toml` `[workspace.package] version` when the version should move, and note the change under `CHANGELOG.md` `## [Unreleased]`.
2. Run `powershell -ExecutionPolicy Bypass -File tools\check.ps1 -Build -Selftest`.
   Proves clippy, workspace tests, parity, the app build, and the headless selftest pass on the exact tree being published.
3. Commit and push to `main`.
4. Move the fixed tag and push it: `git tag -f latest && git push origin latest --force-with-lease`.
   The `release` workflow (`.github/workflows/release.yml`) builds `dist\potflix.exe` and the installer on `windows-latest`, then clobbers both onto the `latest` release.
5. Confirm the assets on the release changed date, and that the notes name the new commit.

A `workflow_dispatch` run of the `release` workflow builds and publishes the
same way from the dispatched ref, with no tag push. No other trigger publishes.

`tools\make-installer.ps1` reads the version from the built exe's VERSIONINFO,
so the installer name follows the workspace version with no extra parameter.
