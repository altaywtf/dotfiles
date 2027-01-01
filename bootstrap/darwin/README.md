# Native macOS Setup

From the checkout root, pass the commands below to the
[native candidate](../../CONTRIBUTING.md#test-a-native-candidate).
For normal setup, use the [bootstrap guide](../../docs/bootstrap.md).

- `darwin apply power` changes only AC sleep settings. Verify with `darwin check power`.
- `darwin apply desktop` applies [desktop settings](../../mise.desktop.toml), refreshes the desktop and requests Helium as the default browser. Verify settings and wallpaper with `darwin check desktop`.
  To undo a wallpaper change, quit WallpaperAgent and restore the adjacent `Index.plist.backup.*` to `Index.plist`.
- Follow [Workstation Options](../../docs/bootstrap.md#workstation-options) to quit Helium, confirm the default browser and preview App Store removals on personal workstations. `darwin apply helium --skip-running` defers edits while Helium is open.
- `darwin check xcode` verifies the selected release and build. `darwin apply xcode` leaves Trash intact. If space is low, review discarded downloads yourself. Asking `xcodes` to empty Trash could delete unrelated files.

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

`darwin apply packages --profile PROFILE` installs the [package layers](../native/src/darwin/brew.rs)
in order. Maintenance installs missing packages without cleanup.
Before `darwin cleanup packages --profile PROFILE`, [review the removal plan
and save intentional extras](../../docs/profiles.md#local-homebrew-additions).
