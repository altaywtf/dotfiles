//! Unix diagnostic with chezmoi and Node on PATH:
//! cargo test --locked --test rendered_tasks -- --ignored
#![cfg(unix)]

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

fn render(home: &Path, repo: &Path, template: &str) -> toml::Table {
    let source = repo.join("chezmoi");
    let target = home.join(".config/topgrade.toml");
    fs::copy(
        template,
        source.join("private_dot_config/topgrade.toml.tmpl"),
    )
    .unwrap();
    let output = Command::new("chezmoi")
        .env_clear()
        .env("HOME", home)
        .env("PATH", env::var_os("PATH").unwrap())
        .arg("--source")
        .arg(source)
        .arg("--destination")
        .arg(home)
        .args(["--override-data", r#"{"temporarySource":false}"#, "cat"])
        .arg(&target)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    fs::write(&target, output.stdout).unwrap();
    fs::read_to_string(target).unwrap().parse().unwrap()
}

#[test]
#[ignore = "requires chezmoi and Node with process.execve on a disposable Unix runner"]
fn fresh_and_cached_commands_reach_the_checkout_and_preserve_exit_status() {
    assert!(!rustix::process::geteuid().is_root());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    // Node's ESM loader rejects literal backslashes in the cached script path.
    let repo = home.join(r#"Ada's $HOME & "tools" `printf expanded` ; [old]"#);
    let bin = home.join("bin");
    for dir in [
        bin.clone(),
        home.join(".config"),
        repo.join("chezmoi/private_dot_config"),
        repo.join("bootstrap/native"),
        repo.join("maintenance"),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    let cached = render(&home, &repo, "../../verify/lab/legacy-topgrade.toml.tmpl");

    // Simulate an upgrade while an existing runner still holds the old table.
    for file in ["installed-task", "converge", "transcripts", "hygiene"] {
        let path = format!("maintenance/{file}.ts");
        fs::copy(Path::new("../..").join(&path), repo.join(path)).unwrap();
    }
    fs::copy("../../dotfiles", repo.join("dotfiles")).unwrap();
    fs::write(repo.join("bootstrap/native/active"), "").unwrap();
    fs::write(
        repo.join("bootstrap/native/launch.sh"),
        r#"printf '%s\0' "$PWD" "$@" >> "$HOME/trace"
exit "$RESULT"
"#,
    )
    .unwrap();
    for (tool, path) in [
        ("sh", "/bin/sh"),
        ("readlink", "/usr/bin/readlink"),
        ("dirname", "/usr/bin/dirname"),
        ("mise", "/usr/bin/false"),
    ] {
        symlink(path, bin.join(tool)).unwrap();
    }
    let fresh = render(
        &home,
        &repo,
        "../../chezmoi/private_dot_config/topgrade.toml.tmpl",
    );
    let trace = home.join("trace");
    for (kind, config) in [("fresh", fresh), ("cached", cached)] {
        if kind == "cached" {
            let node = env::split_paths(&env::var_os("PATH").unwrap())
                .map(|dir| dir.join("node"))
                .find(|path| path.is_file())
                .expect("put Node on PATH");
            symlink(node.canonicalize().unwrap(), bin.join("node")).unwrap();
        }
        let commands = config["commands"].as_table().unwrap();
        assert_eq!(commands.len(), 4);
        for (name, args) in [
            ("Managed dotfiles", "converge"),
            ("Codex history", "transcripts\0--history\0--scheduled"),
            ("Transcript archive", "transcripts\0--scheduled"),
            ("Host hygiene", "hygiene\0--apply\0--scheduled"),
        ] {
            let command = commands[name].as_str().unwrap();
            assert_eq!(command.starts_with("node "), kind == "cached", "{name}");
            for code in [0, 37] {
                fs::write(&trace, "").unwrap();
                let out = Command::new("/bin/sh")
                    .args(["-c", command])
                    .current_dir(&home)
                    .env_clear()
                    .env("HOME", &home)
                    .env("PATH", &bin)
                    .env("RESULT", code.to_string())
                    .output()
                    .unwrap();
                assert_eq!(out.status.code(), Some(code), "{kind} {name}: {out:?}");
                assert_eq!(
                    fs::read(&trace).unwrap(),
                    format!("{}\0{args}\0", repo.display()).as_bytes(),
                    "{kind} {name}"
                );
            }
        }
    }
}
