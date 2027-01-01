# Mobile and TV Development

After [bootstrap](bootstrap.md), install simulator runtimes, Android SDK
packages and emulator images manually. Complete first-run GUI setup.
Run CocoaPods and Fastlane through the app's `Gemfile` with `bundle exec`.

## Xcode and tvOS Simulator

Install the [pinned release](../chezmoi/.chezmoidata/xcode.json) as the
Homebrew prefix owner.

```zsh
mise run xcode:install
mise run xcode:check
xcodebuild -downloadPlatform tvOS
```

- `xcode:install` needs an interactive terminal for Apple ID login and 2FA.
  Over SSH, use `ssh -t` and run `security unlock-keychain` first; a locked
  keychain fails with `OSStatus error:[-25308]`.
- Selection uses [configured sudo](devbox.md#sudo-without-a-plaintext-password-file)
  or `sudo -n`. If sudo fails, run the printed command in a terminal and retry.

## Android TV

On Linux, install the Android SDK in `~/Android/Sdk`. Run `mise use` in the project
for alternate JDKs. Leave the shared toolchain alone.

## Tizen

Install the Tizen Studio CLI with [taizn](https://github.com/putdotio/taizn):
`taizn sdk install`. Save signing state with `taizn sdk backup` and restore
it with `taizn sdk restore <archive.tar.gz>`.
Keep certificates, profiles, archives, and device keys out of Git.
