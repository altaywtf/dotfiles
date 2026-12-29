//! Non-root Unix diagnostic with chezmoi on PATH:
//! cargo test --locked --test rendered_tasks -- --ignored
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

fn install_checkout(repo: &Path, revision: &str, failure: i32) {
    fs::create_dir_all(repo.join("bootstrap/native")).unwrap();
    fs::copy("../../dotfiles", repo.join("dotfiles")).unwrap();
    fs::write(
        repo.join("bootstrap/native/launch.sh"),
        format!(
            r#"printf '%s\0' '{revision}' "$PWD" "$@" >> "$HOME/trace"
if test "$FAIL" = yes; then exit {failure}; fi
"#
        ),
    )
    .unwrap();
}

fn render(home: &Path, repo: &Path) -> toml::Table {
    let target = home.join(".config/topgrade.toml");
    let out = Command::new("chezmoi")
        .env_clear()
        .env("HOME", home)
        .env("PATH", std::env::var_os("PATH").unwrap())
        .arg("--source")
        .arg(repo.join("chezmoi"))
        .arg("--destination")
        .arg(home)
        .args(["--override-data", r#"{"temporarySource":false}"#, "cat"])
        .arg(&target)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    fs::write(&target, out.stdout).unwrap();
    let config: toml::Table = fs::read_to_string(target).unwrap().parse().unwrap();
    config["commands"].as_table().unwrap().clone()
}

fn exercise(home: &Path, repo: &Path, commands: &toml::Table, revision: &str, failure: i32) {
    let trace = home.join("trace");
    assert_eq!(commands.len(), 4);
    for (name, args) in [
        ("Managed dotfiles", "converge"),
        ("Codex history", "transcripts\0--history\0--scheduled"),
        ("Transcript archive", "transcripts\0--scheduled"),
        ("Host hygiene", "hygiene\0--apply\0--scheduled"),
    ] {
        for (fail, code) in [("no", 0), ("yes", failure)] {
            fs::write(&trace, "").unwrap();
            let out = Command::new("/bin/sh")
                .args(["-c", commands[name].as_str().unwrap()])
                .current_dir(home)
                .env_clear()
                .env("HOME", home)
                .env("PATH", home.join("bin"))
                .env("FAIL", fail)
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(code), "{revision} {name}: {out:?}");
            assert_eq!(
                fs::read(&trace).unwrap(),
                format!("{revision}\0{}\0{args}\0", repo.display()).as_bytes(),
                "{revision} {name}"
            );
        }
    }
}

#[test]
#[ignore = "requires chezmoi and a disposable non-root Unix runner"]
fn captured_commands_resolve_the_replacement_checkout_at_execution_time() {
    assert!(!rustix::process::geteuid().is_root());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let repo = home.join(r#"Ada's $HOME & "tools" \ `printf expanded` ; [old]"#);
    let bin = home.join("bin");
    fs::create_dir(&bin).unwrap();
    for (tool, path) in [
        ("sh", "/bin/sh"),
        ("readlink", "/usr/bin/readlink"),
        ("dirname", "/usr/bin/dirname"),
        ("mise", "/usr/bin/false"),
    ] {
        symlink(path, bin.join(tool)).unwrap();
    }
    fs::create_dir(home.join(".config")).unwrap();
    let source = repo.join("chezmoi/private_dot_config");
    fs::create_dir_all(&source).unwrap();
    fs::copy(
        "../../chezmoi/private_dot_config/topgrade.toml.tmpl",
        source.join("topgrade.toml.tmpl"),
    )
    .unwrap();
    install_checkout(&repo, "original", 37);
    let captured = render(&home, &repo);
    exercise(&home, &repo, &captured, "original", 37);

    // Keep both launchers runnable. Re-reading the installed config would
    // now select the old checkout, while the captured path selects its successor.
    let previous = home.join("previous checkout");
    fs::rename(&repo, &previous).unwrap();
    install_checkout(&repo, "replacement", 43);
    let redirected = render(&home, &previous);
    assert_ne!(redirected, captured);
    exercise(&home, &repo, &captured, "replacement", 43);
}
