# Native macOS Setup

Run the native candidate from the checkout root. The [bootstrap guide](../../docs/bootstrap.md) covers the active launcher and manual steps.

- `darwin apply power` changes only AC sleep settings. Verify with `darwin check power`.
- `darwin apply desktop` applies `mise.desktop.toml`, saves a changed wallpaper index beside the original as `Index.plist.backup.*`, refreshes the desktop and requests Helium as the default browser. Run `darwin check desktop` to verify the settings and wallpaper. To recover the old wallpaper, quit WallpaperAgent and restore the saved file to `Index.plist` in the same folder.
- Quit Helium before `darwin apply helium`. `--skip-running` defers profile edits while Helium is open. Confirm any default-browser prompt.
- On a personal workstation, review `darwin apply app-store --dry-run` before removing the listed apps with `darwin apply app-store`.
- `darwin check xcode` compares the selected release and build to the pin. `darwin apply xcode` leaves Trash intact, including discarded Xcode downloads. Review those files yourself if disk space is low. Setup never asks `xcodes` to empty Trash because that could delete unrelated files.

## Standalone Workstation Apps

For a signed app outside the approved casks, add a table to [apps.toml](apps.toml).
Use the top-level bundle name inside the ZIP for `archive`. Set `target` for a
different installed name and `executable` when two variants share a bundle ID.
Verify the developer team and identifier independently of the download.
Keep `url`, `version` and `sha256` together in that order for [Renovate](../../renovate.json).
`{tag}` preserves the release tag, `{version}` removes a leading `v`, and
`{sha256}` expands to the archive digest. GitHub release attachments need
published checksums. Other sources need a matching Renovate manager.

Test a new pin in a disposable home with `darwin apply apps --profile workstation`,
then repeat offline and run `darwin check apps --profile workstation`.
See [profiles](../../docs/profiles.md#choose-a-profile) for migration steps.

## Homebrew

Pass the selection as a single argument, for example `darwin check packages --profile 'devbox personal'`. Review the composed cleanup plan and add intentional extras to `Brewfile.local` before removing anything. The [profile guide](../../docs/profiles.md#local-homebrew-additions) covers local file ownership and permissions.

`darwin apply packages --profile PROFILE` installs the layers in order. `darwin cleanup packages --profile PROFILE` also removes packages outside those layers and the optional local file. Cleanup requires the saved profile and refuses a pending switch. Maintenance only installs missing declarations and never requests cleanup.
