# Retirement Inventory

Use a checkout containing the `REVIEWED` commit in [main.rs](main.rs).
Stage additions and renames first. For release review, use a clean checkout.
Run the commands at the top of `main.rs` from the checkout root. The scanner
reads tracked files as they are on disk without executing their commands.

The default report is advisory. For the optional retirement rehearsal, run:

```sh
bootstrap/native/target/tooling --fail-on-findings
```

Both modes print categories and quoted paths with line numbers. Both exit 2
on invalid usage or incomplete scans. The rehearsal exits 1 for findings
other than `profile-pin`.

Read each finding in context, including docs, old fixtures and runtime checks.
The [detector](inventory.rs) matches filenames and text. It reports only
the first recognized dependency per script line and misses dynamic commands.

After review, advance `REVIEWED` to the commit on `main` containing intentional
references. Moving a line within its file preserves review if category and
text match. Edits, copies and renames reopen review. Binary assets must match
byte for byte. The scanner always reports recognized scripts and tooling files.

When changing the detector, compare full reports as shown in `main.rs`.
Run `cargo test --locked --test tooling` from `bootstrap/native` for a
disposable checkout test. Keep the rehearsal outside required checks.
