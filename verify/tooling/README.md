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

The scanner recognizes exact Git blobs for its detector, regression tests and
two binary assets. For reviewed profile operations, fixtures and prose,
`reviewed_lines` in [main.rs](main.rs) also requires the exact path and line
number. Any change to the file brings those findings back for review.

Read each reported line in context. Fix stale references and investigate
commands before updating a review. For an intentional reference, check the
line numbers and use `git hash-object --no-filters FILE` for the blob ID.
Run the scanner again and compare both reports. The scanner checks working
files, so stage new files and renames before scanning.

Run `cargo test --locked --test tooling` from `bootstrap/native` to exercise
the CLI against a disposable Git checkout, including changes to the scanner
itself. Keep the rehearsal separate from required checks during migration.
