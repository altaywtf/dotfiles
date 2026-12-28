# Reviewed at 6d8fb244840f47a4d028283b96ec22b9c96b6bdf.
def pinned($path; $mode; $sha):
  [.tree[] | select(.path == $path) | [.mode, .sha]] == [[$mode, $sha]];

.truncated == false and
pinned(".github/workflows/sign-dotfiles.yml"; "100644"; "5ae98eae536575df9d84d2b9b8904fe73a2e463c") and
pinned(".github/actions/sign-macos"; "040000"; "054a7deb71ac6d96206b7aa062a4f85a4328e5e3") and
pinned(".github/actions/scan/install.sh"; "100755"; "1f7896b1339d4b98b3f628c093365db33c676a84")
