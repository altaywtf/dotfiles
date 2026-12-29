# Retirement Inventory

Run the [standalone scanner](main.rs) from the checkout root using the commands
at the top of that file. It reads working copies of tracked files, including
staged additions. It never executes the commands it finds. Use a clean checkout
for a release review.

The default report is advisory. Each line gives a category, a quoted path and
a line number. Source files also report the first recognized dependency on
each line. For a retirement rehearsal, run:

```sh
bootstrap/native/target/tooling --fail-on-findings
```

Both modes print the same report. The rehearsal exits 1 if any line other than
`profile-pin` remains. Both modes exit 2 on an incomplete scan or invalid usage.
Review documentation, historical fixtures and application runtime checks
individually. The [detector](inventory.rs) matches text and filenames; it cannot
resolve dynamically constructed commands.

Use a checkout that includes the `REVIEWED` commit in [main.rs](main.rs).
The scanner compares findings by path, category and exact text. Moving a
line within its file preserves its review. Edits, extra copies and renames
bring it back for review. Binary assets must match byte for byte.

Stage new files and renames before scanning. Read each reported line in
context. After reviewing any intentional references, advance `REVIEWED` to
the commit on `main` containing them. When changing the detector, compare
the full reports as described in [main.rs](main.rs).

Run `cargo test --locked --test tooling` from `bootstrap/native` to exercise
the CLI against a disposable Git checkout, including changes to the scanner
itself. Keep the rehearsal separate from required checks during migration.
