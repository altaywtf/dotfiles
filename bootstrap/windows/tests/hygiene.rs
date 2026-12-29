use std::{fs, path::Path, process::Command};

fn git(path: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(path)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "{args:?}");
}

#[test]
fn reports_git_evidence_without_assuming_idle_or_applying_cleanup() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    #[cfg(not(windows))]
    let home = &home.canonicalize().unwrap();
    let repo = home.join("projects/org/example");
    let tree = home.join(".local/share/opencode/worktree/example/review");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["commit", "--allow-empty", "-m", "base"]);
    git(home, &["clone", "--bare", "projects/org/example", "origin"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            home.join("origin").to_str().unwrap(),
        ],
    );
    git(
        &repo,
        &["worktree", "add", "--detach", tree.to_str().unwrap()],
    );
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dotfiles-windows"))
            .env("USERPROFILE", home)
            .env("HOME", home)
            .current_dir(home)
            .args(args)
            .output()
            .unwrap()
    };
    let report = || {
        let output = cli(&["hygiene", "--worktrees"]);
        assert!(output.status.success(), "{output:?}");
        let data: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(data["owners"], 1);
        assert_eq!(data["worktrees"].as_array().unwrap().len(), 1);
        data["worktrees"][0].clone()
    };
    let row = report();
    assert_eq!(row["location"], "opencode");
    assert_eq!(row["landing"], "ancestor");
    assert_eq!(row["status"], "activity unknown");
    fs::write(tree.join("edits"), "keep").unwrap();
    assert_eq!(report()["status"], "dirty");
    assert_eq!(
        cli(&["hygiene", "--worktrees", "--apply"]).status.code(),
        Some(2)
    );
    assert_eq!(fs::read_to_string(tree.join("edits")).unwrap(), "keep");
    assert!(!home.join(".local/state/dotfiles").exists());
}
