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
