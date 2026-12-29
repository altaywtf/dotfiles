use super::{HUMAN, init, invoke, isolated};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const SIGNER: &str = ".local/libexec/dotfiles/git-ssh-sign-agentless";
const SIGNING: &str = ".ssh/identity_signing";
const AGE: &str = ".config/fnox/age.txt";
const RECEIPT: &str = ".config/dotfiles/identity.json";

fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    init(home, HUMAN, true);
    fs::write(home.join(".config/dotfiles/profile"), "base\n").unwrap();
    fs::write(
        home.join(".gitconfig"),
        "[gpg]\nformat = ssh\n[include]\npath = ~/.gitconfig.local\n",
    )
    .unwrap();
    let signer = home.join(SIGNER);
    fs::create_dir_all(signer.parent().unwrap()).unwrap();
    fs::copy(
        "../../chezmoi/private_dot_local/private_libexec/private_dotfiles/private_executable_git-ssh-sign-agentless",
        &signer,
    )
    .unwrap();
    fs::set_permissions(signer, fs::Permissions::from_mode(0o700)).unwrap();
    tmp
}

fn run(home: &Path, action: &str, status: &str) -> Value {
    let success = !(status == "failed" || action == "doctor" && status == "changes_required");
    let report = invoke(home, &[action, "--json"], success);
    assert_eq!(report["status"], status, "{action}");
    if action != "apply" || status == "failed" {
        assert_eq!(report["completed"], json!([]));
    }
    report
}

#[test]
fn enrollment_preserves_keys_and_respects_confirmed_tasks() {
    let tmp = fixture();
    let home = tmp.path();
    let age = home.join(AGE);
    let signing = home.join(SIGNING);
    let receipt = home.join(RECEIPT);
    let git = home.join(".gitconfig.local");
    let plan = run(home, "plan", "changes_required");
    assert_eq!(run(home, "doctor", "changes_required"), plan);
    for path in [
        &age,
        &signing,
        &receipt,
        &git,
        &home.join(".ssh/identity_auth"),
    ] {
        assert!(!path.exists());
    }
    let first = run(home, "apply", "needs_authorization");
    assert_eq!(plan["planned"], first["completed"]);
    assert!(
        first["pending"]
            .as_array()
            .unwrap()
            .contains(&json!("github.register_signing_key"))
    );
    for path in [&age, &signing, &receipt] {
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let modified = fs::metadata(&git).unwrap().modified().unwrap();
    let original = [fs::read(&signing).unwrap(), fs::read(&age).unwrap()];
    assert_eq!(
        run(home, "apply", "needs_authorization")["completed"],
        json!([])
    );
    assert_eq!(fs::metadata(&git).unwrap().modified().unwrap(), modified);
    let show = run(home, "show", "needs_authorization");
    assert_eq!(show["principal"]["email"], "example@example.org");
    assert_eq!(show["keys"], first["keys"]);

    let mut record: Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    record["pending"] = json!([]);
    fs::write(&receipt, serde_json::to_vec(&record).unwrap()).unwrap();
    run(home, "doctor", "ready");
    let public = home.join(".ssh/identity_signing.pub");
    let expected = fs::read(&public).unwrap();
    fs::remove_file(&public).unwrap();
    let repair = json!(["ssh.signing.public"]);
    assert_eq!(run(home, "doctor", "changes_required")["planned"], repair);
    assert!(!public.exists());
    assert_eq!(run(home, "apply", "ready")["completed"], repair);
    assert_eq!(fs::read(public).unwrap(), expected);
    fs::set_permissions(&signing, fs::Permissions::from_mode(0o644)).unwrap();
    run(home, "apply", "failed");
    fs::set_permissions(&signing, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(fs::read(signing).unwrap() == original[0]);
    assert!(fs::read(&age).unwrap() == original[1]);
    fs::remove_file(&age).unwrap();
    assert_eq!(
        run(home, "apply", "failed")["error"],
        "Restore missing age identity"
    );
    assert!(!age.exists());
}

#[test]
fn failed_age_tool_is_redacted_and_retry_reuses_generated_ssh_keys() {
    let tmp = fixture();
    let home = tmp.path();
    let bin = home.join("tools");
    fs::create_dir(&bin).unwrap();
    let age = bin.join("age-keygen");
    fs::write(&age, "#!/bin/sh\necho fixture-secret\necho fixture-secret >&2\ntest -z \"${SSH_AUTH_SOCK-}${GH_TOKEN-}\" && touch \"$HOME/isolated\"\nexit 42\n").unwrap();
    fs::set_permissions(&age, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let out = isolated(home, env!("CARGO_BIN_EXE_dotfiles"))
        .env("PATH", path)
        .env("SSH_AUTH_SOCK", "fixture-secret")
        .env("GH_TOKEN", "fixture-secret")
        .args(["identity", "apply", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stderr.is_empty());
    assert!(!String::from_utf8_lossy(&out.stdout).contains("fixture-secret"));
    assert!(home.join("isolated").exists());
    assert!(!home.join(AGE).exists());
    assert!(!home.join(RECEIPT).exists());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["error"], "Identity tool failed");
    assert_eq!(
        report["completed"],
        json!([
            "ssh.authentication.generate",
            "ssh.authentication.public",
            "ssh.signing.generate",
            "ssh.signing.public"
        ])
    );
    let signing = fs::read(home.join(SIGNING)).unwrap();
    assert_eq!(
        run(home, "apply", "needs_authorization")["completed"],
        json!(["age.generate", "identity.record", "git.configure"])
    );
    assert!(fs::read(home.join(SIGNING)).unwrap() == signing);
}

#[test]
fn copied_keys_and_inherited_age_overrides_cannot_change_machine_identity() {
    let first = fixture();
    let other = fixture();
    let home = first.path();
    for name in ["FNOX_AGE_KEY", "FNOX_AGE_KEY_FILE", "FNOX_CONFIG_DIR"] {
        let out = isolated(home, env!("CARGO_BIN_EXE_dotfiles"))
            .env(name, "fixture-secret")
            .args(["identity", "apply", "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stderr.is_empty());
        assert!(!String::from_utf8_lossy(&out.stdout).contains("fixture-secret"));
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["completed"], json!([]));
        assert!(!home.join(SIGNING).exists());
        assert!(!home.join(AGE).exists());
    }
    let a = run(home, "apply", "needs_authorization");
    let b = run(other.path(), "apply", "needs_authorization");
    for role in ["age", "authentication", "signing"] {
        assert_ne!(a["keys"][role], b["keys"][role]);
    }
    let receipt = fs::read(home.join(RECEIPT)).unwrap();
    for (name, message) in [
        (AGE, "Age recipient changed"),
        (SIGNING, "SSH public key mismatch"),
    ] {
        let path = home.join(name);
        let before = fs::read(&path).unwrap();
        let replacement = fs::read(other.path().join(name)).unwrap();
        fs::write(&path, &replacement).unwrap();
        assert_eq!(run(home, "apply", "failed")["error"], message);
        assert!(fs::read(&path).unwrap() == replacement);
        assert_eq!(fs::read(home.join(RECEIPT)).unwrap(), receipt);
        fs::write(path, before).unwrap();
    }
    assert_eq!(
        run(home, "doctor", "needs_authorization")["keys"],
        a["keys"]
    );
    assert_eq!(
        run(other.path(), "doctor", "needs_authorization")["keys"],
        b["keys"]
    );
}

#[test]
fn enrollment_rejects_profile_conflicts_and_redirected_signers_before_writes() {
    let tmp = fixture();
    let home = tmp.path();
    let marker = home.join(".config/dotfiles/profile");
    let lock = home.join(".dotfiles-profile.lock");
    fs::create_dir(&lock).unwrap();
    assert_eq!(
        run(home, "apply", "failed")["error"],
        "Cannot lock the profile for identity setup"
    );
    fs::remove_dir(&lock).unwrap();
    fs::write(&marker, "agent\n").unwrap();
    run(home, "apply", "failed");
    fs::write(&marker, "base\n").unwrap();
    let pending = marker.with_extension("pending");
    fs::write(&pending, r#"{"from":"base","to":"devbox"}"#).unwrap();
    run(home, "apply", "failed");
    fs::remove_file(pending).unwrap();
    let app = home.join(".config/git/github-app.gitconfig");
    fs::create_dir_all(app.parent().unwrap()).unwrap();
    fs::write(&app, "fixture-secret").unwrap();
    run(home, "apply", "failed");
    fs::remove_file(app).unwrap();
    let local = home.join(".local");
    fs::rename(&local, home.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink("elsewhere", local).unwrap();
    run(home, "apply", "failed");
    for path in [
        SIGNING,
        AGE,
        RECEIPT,
        ".gitconfig.local",
        ".ssh/identity_auth",
    ] {
        assert!(!home.join(path).exists());
    }
}

#[test]
fn directory_identity_drift_repairs_trust_without_reenrollment() {
    let tmp = fixture();
    let home = tmp.path();
    run(home, "apply", "needs_authorization");
    let receipt = fs::read(home.join(RECEIPT)).unwrap();
    let include = home.join(".config/git/identities");
    let work = home.join(".config/git/work");
    let allowed = home.join(".config/git/allowed_signers.local");
    let original = fs::read_to_string(&allowed).unwrap();
    let source = "[includeIf \"gitdir:~/work/\"]\npath = work\n[includeIf \"gitdir:~/missing/\"]\npath = missing\n";
    fs::write(&include, source).unwrap();
    fs::write(
        &work,
        "[user]\nemail = *@example.org\nsigningkey = ~/.ssh/identity_auth.pub\n",
    )
    .unwrap();
    run(home, "apply", "failed");
    fs::write(
        &work,
        "[user]\nemail = work@example.org\nsigningkey = ~/.ssh/identity_auth.pub\n",
    )
    .unwrap();
    assert_eq!(
        run(home, "doctor", "changes_required")["planned"],
        json!(["git.configure"])
    );
    assert_eq!(fs::read_to_string(&allowed).unwrap(), original);
    assert_eq!(
        run(home, "apply", "needs_authorization")["completed"],
        json!(["git.configure"])
    );
    let public = fs::read_to_string(home.join(".ssh/identity_auth.pub")).unwrap();
    assert_eq!(
        fs::read_to_string(allowed).unwrap(),
        format!("{original}work@example.org {public}")
    );
    assert_eq!(fs::read_to_string(include).unwrap(), source);
    assert_eq!(fs::read(home.join(RECEIPT)).unwrap(), receipt);
    run(home, "doctor", "needs_authorization");
}

#[test]
fn shared_key_plan_matches_apply_and_receipt_pins_both_roles() {
    let tmp = fixture();
    let home = tmp.path();
    fs::write(
        home.join(".config/dotfiles/identity.toml"),
        format!("{HUMAN}[ssh]\nauthentication='~/{SIGNING}'\nsigning='~/{SIGNING}'\n"),
    )
    .unwrap();
    let plan = run(home, "plan", "changes_required");
    let applied = run(home, "apply", "needs_authorization");
    assert_eq!(plan["planned"], applied["completed"]);
    assert_eq!(
        applied["keys"]["authentication"],
        applied["keys"]["signing"]
    );
    let path = home.join(RECEIPT);
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["signing"] = json!("fixture-secret");
    fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    assert_eq!(
        run(home, "apply", "failed")["error"],
        "SSH fingerprint changed"
    );
}

#[test]
fn installed_signer_forwards_arguments_outside_checkout_without_agent() {
    let tmp = fixture();
    let home = tmp.path();
    run(home, "apply", "needs_authorization");
    let configured = isolated(home, "git")
        .args([
            "config",
            "--global",
            "--includes",
            "--get",
            "gpg.ssh.program",
        ])
        .output()
        .unwrap();
    assert!(configured.status.success());
    let signer = home.join(SIGNER);
    assert_eq!(
        String::from_utf8(configured.stdout).unwrap().trim(),
        signer.to_str().unwrap()
    );
    let shim = fs::read_to_string(&signer).unwrap();
    assert!(shim.lines().any(|line| line == "unset SSH_AUTH_SOCK"));
    assert!(
        shim.lines()
            .any(|line| line == "exec /usr/bin/ssh-keygen \"$@\"")
    );
    // A fingerprint request exercises the installed executable without signing any objects.
    let public = home.join("public key.pub");
    fs::copy(home.join(".ssh/identity_signing.pub"), &public).unwrap();
    let output = isolated(home, signer.to_str().unwrap())
        .env("PATH", "/nonexistent")
        .env("SSH_AUTH_SOCK", home.join("absent.sock"))
        .arg("-lf")
        .arg(&public)
        .output()
        .unwrap();
    assert!(output.status.success());
    let info = run(home, "doctor", "needs_authorization");
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .split_whitespace()
            .nth(1),
        info["keys"]["signing"].as_str()
    );
    fs::remove_file(public).unwrap();
}

#[test]
fn interrupted_git_setup_reuses_keys_and_refreshes_directory_signers() {
    let tmp = fixture();
    let home = tmp.path();
    run(home, "apply", "needs_authorization");
    let key = fs::read(home.join(SIGNING)).unwrap();
    let age = fs::read(home.join(AGE)).unwrap();
    let public = fs::read_to_string(home.join(".ssh/identity_signing.pub")).unwrap();
    fs::write(
        home.join(".config/git/identities"),
        "[includeIf \"gitdir:~/work/\"]\npath = work\n",
    )
    .unwrap();
    fs::write(
        home.join(".config/git/work"),
        format!("[user]\nemail = work@example.org\nsigningkey = key::{public}"),
    )
    .unwrap();
    fs::remove_file(home.join(RECEIPT)).unwrap();
    fs::remove_file(home.join(".gitconfig.local")).unwrap();
    let local = home.join(".ssh/config.local");
    fs::write(&local, "Host github.com\n  User git\n").unwrap();
    let failed = invoke(home, &["apply", "--json"], false);
    assert_eq!(failed["completed"], json!(["identity.record"]));
    assert!(!home.join(".gitconfig.local").exists());
    fs::remove_file(local).unwrap();
    assert_eq!(
        run(home, "apply", "needs_authorization")["completed"],
        json!(["git.configure"])
    );
    assert!(fs::read(home.join(SIGNING)).unwrap() == key);
    assert!(fs::read(home.join(AGE)).unwrap() == age);
    assert!(
        fs::read_to_string(home.join(".config/git/allowed_signers.local"))
            .unwrap()
            .lines()
            .any(|line| line == format!("work@example.org {}", public.trim()))
    );
    run(home, "doctor", "needs_authorization");

    fs::remove_file(home.join(RECEIPT)).unwrap();
    fs::write(
        home.join(".config/dotfiles/identity.toml"),
        format!("{HUMAN}[ssh]\nauthentication='~/{SIGNING}'\nsigning='~/{SIGNING}'\n"),
    )
    .unwrap();
    run(home, "plan", "changes_required");
    let shared = run(home, "apply", "needs_authorization");
    assert_eq!(shared["keys"]["authentication"], shared["keys"]["signing"]);
    run(home, "doctor", "needs_authorization");
    assert_eq!(
        run(home, "apply", "needs_authorization")["completed"],
        json!([])
    );
    assert!(fs::read(home.join(SIGNING)).unwrap() == key);
    assert!(fs::read(home.join(AGE)).unwrap() == age);
}

#[test]
fn git_uses_the_installed_signer_and_each_home_has_its_own_trust() {
    let first = fixture();
    let second = fixture();
    let home = first.path();
    let other = second.path();
    let a = run(home, "apply", "needs_authorization");
    let b = run(other, "apply", "needs_authorization");
    for key in ["authentication", "signing", "age"] {
        assert_ne!(a["keys"][key], b["keys"][key]);
    }
    let repo = tempfile::tempdir().unwrap();
    let git = |account: &Path, args: &[&str]| {
        isolated(account, "git")
            .current_dir(repo.path())
            .env("SSH_AUTH_SOCK", account.join("absent.sock"))
            .args(args)
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(git(home, &["init", "-q"]));
    let commit = ["commit", "--allow-empty", "-m", "signing fixture"];
    let verify = ["verify-commit", "HEAD"];
    assert!(git(home, &commit));
    assert!(git(home, &verify));
    assert!(!git(other, &verify));
    fs::remove_file(home.join(SIGNER)).unwrap();
    assert!(!git(home, &commit));
    assert!(git(other, &commit));
    assert!(git(other, &verify));
}
