use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    process::{Command, Output},
};

fn workflow(name: &str) -> Value {
    let source = fs::read_to_string(format!("../../.github/workflows/{name}.yml")).unwrap();
    serde_saphyr::from_str(&source).unwrap()
}

fn hex_pin(value: &str, length: usize) {
    assert_eq!(value.len(), length);
    assert!(
        value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
}

fn action<'a>(job: &'a Value, suffix: &str) -> &'a Value {
    let mut actions = job["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|step| step["uses"].as_str().is_some_and(|s| s.contains(suffix)));
    let step = actions.next().unwrap();
    assert!(actions.next().is_none());
    hex_pin(
        step["uses"].as_str().unwrap().split_once(suffix).unwrap().1,
        40,
    );
    step
}

fn runs(job: &Value, command: &str) -> bool {
    job["steps"]
        .as_array()
        .unwrap()
        .iter()
        .any(|step| step["run"] == command)
}

fn read_only(job: &Value) {
    assert!(
        job["permissions"]
            .as_object()
            .unwrap()
            .values()
            .all(|access| access == "read" || access == "none")
    );
}

#[test]
fn pinned_publisher_isolates_signing_from_checkout_write_and_inspection() {
    assert!(
        !Path::new("../../.github/workflows/native.yml")
            .try_exists()
            .unwrap()
    );
    let mut release = workflow("release");
    let setup = &action(&release["jobs"]["plan"], "/wax/setup@")["with"];
    hex_pin(setup["sha256"].as_str().unwrap(), 64);
    let version = setup["version"].as_str().unwrap();
    assert!(
        version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    );
    let sign = release["jobs"]
        .as_object_mut()
        .unwrap()
        .remove("sign")
        .unwrap();
    assert_eq!(sign["with"]["environment"], "dotfiles-signing");
    assert_eq!(sign["with"]["team"], "54QY62678F");
    read_only(&sign);
    let signer = sign["uses"]
        .as_str()
        .unwrap()
        .strip_prefix("uinaf/.github/.github/workflows/sign-app.yml@")
        .unwrap();
    hex_pin(signer, 40);
    for key in ["steps", "environment"] {
        assert!(sign.get(key).is_none());
    }
    let bundle = &release["jobs"]["bundle"];
    read_only(bundle);
    assert!(bundle.get("environment").is_none());
    for key in ["artifact-id", "sha256"] {
        assert_eq!(
            sign["with"][key],
            format!("${{{{ needs.bundle.outputs.{key} }}}}")
        );
    }
    assert!(!release.to_string().contains("secrets."));
    assert_eq!(sign["secrets"].as_object().unwrap().len(), 5);
    assert_eq!(sign.to_string().matches("secrets.").count(), 5);
    for name in [
        "APPLE_DEVELOPER_ID_CERTIFICATE_P12_BASE64",
        "APPLE_DEVELOPER_ID_CERTIFICATE_PASSWORD",
        "APPLE_NOTARY_API_KEY_P8_BASE64",
        "APPLE_NOTARY_API_KEY_ID",
        "APPLE_NOTARY_API_ISSUER_ID",
    ] {
        assert_eq!(sign["secrets"][name], format!("${{{{ secrets.{name} }}}}"));
    }
    let writer = &release["jobs"]["publish"];
    assert_eq!(writer["environment"], "release");
    assert_eq!(writer["permissions"]["contents"], "write");
    assert!(runs(
        writer,
        r#"wax publish-track "$POLICY" "$BINDING" "$PLAN""#
    ));
    for forbidden in ["checkout", "create-github-app-token"] {
        assert!(!writer.to_string().contains(forbidden));
    }
    let inspect = &release["jobs"]["inspect"];
    read_only(inspect);
    read_only(&release["jobs"]["check"]);
    assert!(runs(
        inspect,
        r#"wax inspect-track "$POLICY" "$BINDING" "$PLAN""#
    ));
    let policy = writer["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["run"].as_str())
        .flat_map(str::lines)
        .find(|line| line.starts_with(r#"{"version":1,"grants":"#))
        .unwrap();
    let digest = Sha256::digest(format!("{policy}\n"));
    assert_eq!(
        release["env"]["POLICY"],
        format!("sha256:{}", hex::encode(digest))
    );
}

#[test]
fn regular_releases_plan_without_retirement_overrides() {
    let release = workflow("release");
    let plan = &release["jobs"]["plan"];
    read_only(plan);
    assert_eq!(plan["permissions"]["contents"], "read");
    assert!(runs(plan, r#"wax plan-track stable project "$POLICY""#));
    let source = fs::read_to_string("../../.github/workflows/release.yml")
        .unwrap()
        .to_lowercase();
    for retired in ["--reserved", "retired", "500789699", "v14.48.0"] {
        assert!(!source.contains(retired));
    }
    let publish = &release["jobs"]["publish"];
    assert!(runs(
        publish,
        r#"wax publish-track "$POLICY" "$BINDING" "$PLAN""#
    ));
    for forbidden in ["continue-on-error", "always()"] {
        assert!(!publish.to_string().contains(forbidden));
    }
}

#[test]
fn a_merge_only_starts_the_update_and_a_manual_check_cannot_publish() {
    for entry in fs::read_dir("../../.github/workflows").unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap();
        let triggers = workflow(name)["on"].clone();
        let triggers: Vec<_> = triggers.as_object().unwrap().keys().cloned().collect();
        let expected: &[&str] = match name {
            "update" => &["push", "workflow_dispatch"],
            "verify" => &["pull_request", "workflow_call", "workflow_dispatch"],
            _ => &["workflow_dispatch"],
        };
        assert_eq!(triggers, expected, "{name}");
    }
    let verify = workflow("verify");
    assert_ne!(verify["name"], workflow("release")["name"]);
    for (name, job) in verify["jobs"].as_object().unwrap() {
        assert!(job.get("uses").is_none(), "{name}");
        assert!(job.get("environment").is_none(), "{name}");
        read_only(job);
    }
}

#[test]
fn slow_checks_skip_prs_and_run_for_manual_checks_and_releases() {
    let verify = workflow("verify");
    let jobs = &verify["jobs"];
    // A release waits for this whole workflow, so a failure here must count.
    let mut names: Vec<_> = jobs.as_object().unwrap().keys().collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "candidate",
            "candidate-arm64",
            "candidate-macos",
            "native",
            "native-arm64",
            "native-macos",
            "sandbox",
            "sandbox-macos",
            "verify",
            "verify-linux"
        ]
    );
    for (name, job) in jobs.as_object().unwrap() {
        for part in std::iter::once(job).chain(job["steps"].as_array().unwrap()) {
            assert!(part.get("continue-on-error").is_none(), "{name}");
        }
    }
    assert!(jobs["verify"].get("needs").is_none());
    // A release runs the quick checks too.
    assert!(jobs["verify"].get("if").is_none());
    for (producer, consumers) in [
        ("native", &["candidate", "verify-linux", "sandbox"][..]),
        ("native-arm64", &["candidate-arm64"][..]),
        ("native-macos", &["candidate-macos", "sandbox-macos"][..]),
    ] {
        let package = &jobs[producer];
        assert_eq!(package["if"], "github.event_name != 'pull_request'");
        assert!(package.get("needs").is_none());
        read_only(package);
        let platform = package["runs-on"].as_str().unwrap();
        assert_eq!(package["env"]["PLATFORM"], platform);
        for &job in consumers {
            let check = &jobs[job];
            assert_eq!(check["needs"], producer, "{job}");
            assert!(check.get("if").is_none());
            read_only(check);
            assert!(
                check["steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|step| { step["with"]["name"] == format!("candidate-{platform}") }),
                "{job}"
            );
        }
    }
}

#[test]
fn native_finishes_at_upload_and_candidate_splits_arm_upgrades() {
    let verify = workflow("verify");
    let jobs = &verify["jobs"];
    let steps = jobs["native"]["steps"].as_array().unwrap();
    let upload = steps.last().unwrap();
    assert!(
        upload["uses"]
            .as_str()
            .unwrap()
            .starts_with("actions/upload-artifact@")
    );
    assert_eq!(upload["with"]["name"], "candidate-${{ env.PLATFORM }}");
    assert_eq!(jobs["native-arm64"]["steps"], jobs["native"]["steps"]);
    assert_eq!(jobs["native-macos"]["steps"], jobs["native"]["steps"]);
    assert_eq!(
        jobs["candidate-arm64"]["strategy"]["matrix"]["scenario"],
        serde_json::json!(["clean", "upgrade"])
    );
}

// Match the entire privileged job, including its environment and all steps.
const PROMOTE: &str = r#"name: Advance verified
needs: [linux, macos]
if: github.ref == 'refs/heads/main'
runs-on: ubuntu-26.04
timeout-minutes: 5
permissions:
  contents: write
steps:
  - name: Fast-forward the existing verified branch
    env:
      GH_TOKEN: ${{ github.token }}
    run: |
      set -euo pipefail
      test "$GITHUB_REF" = refs/heads/main
      [[ "$GITHUB_SHA" =~ ^[0-9a-f]{40}$ && "$GITHUB_SHA" != 0000000000000000000000000000000000000000 ]]
      repo="repos/$GITHUB_REPOSITORY"
      repository_id=$(gh api "$repo" --jq .node_id)
      test -n "$repository_id"
      ref() { gh api "$repo/git/ref/heads/$1" --jq .object.sha; }
      compare() { gh api "$repo/compare/$1...$2?per_page=1" --jq '.status + " " + .merge_base_commit.sha'; }
      old=$(ref verified)
      main=$(ref main)
      for sha in "$old" "$main"; do
        [[ "$sha" =~ ^[0-9a-f]{40}$ && "$sha" != 0000000000000000000000000000000000000000 ]]
      done
      # Newer commits on main wait for their own run.
      case "$(compare "$GITHUB_SHA" "$main")" in
        "identical $GITHUB_SHA" | "ahead $GITHUB_SHA") ;;
        *) echo "::error::main no longer contains $GITHUB_SHA"; exit 1 ;;
      esac
      case "$(compare "$old" "$GITHUB_SHA")" in
        "ahead $old") ;;
        "identical $old" | "behind $GITHUB_SHA")
          echo "::notice::verified already contains $GITHUB_SHA and stays at $old"
          exit 0 ;;
        *) echo "::error::verified at $old cannot fast-forward to $GITHUB_SHA"; exit 1 ;;
      esac
      # A lost response is ambiguous. Read the ref even on failure; never retry the write.
      status=0
      # GraphQL variables are bound by gh.
      # shellcheck disable=SC2016
      gh api graphql -f query='mutation($repo:ID!,$old:GitObjectID!,$new:GitObjectID!){
        updateRefs(input:{repositoryId:$repo,clientMutationId:"promote",refUpdates:[
          {name:"refs/heads/verified",beforeOid:$old,afterOid:$new,force:false}
        ]}){clientMutationId}
      }' -f repo="$repository_id" -f old="$old" -f new="$GITHUB_SHA" |
        jq -se 'length == 1 and .[0].errors == null and .[0].data.updateRefs.clientMutationId == "promote"' || status=1
      verified=$(ref verified) || status=1
      echo "After promotion: verified=$verified"
      test "$status" = 0
      test "$verified" = "$GITHUB_SHA"
      echo "::notice::verified moved from $old to $GITHUB_SHA"
"#;

#[test]
fn only_the_tested_update_moves_verified() {
    let update = workflow("update");
    let expected = serde_saphyr::from_str::<Value>(PROMOTE).unwrap();
    assert_eq!(update["jobs"]["promote"], expected);
    assert_eq!(update["permissions"], serde_json::json!({}));
    for (job, command) in [
        ("linux", "verify:sandbox devbox --managed --update"),
        ("macos", "SANDBOX_UPDATE=1"),
    ] {
        let test = &update["jobs"][job];
        read_only(test);
        assert!(test.get("if").is_none(), "{job}");
        assert!(test.get("continue-on-error").is_none(), "{job}");
        let source = test.to_string();
        assert!(source.contains(command), "{job}");
        // The machine runs the released CLI, never one built here.
        for build in ["candidate", "SANDBOX_RELEASE", "package:native"] {
            assert!(!source.contains(build), "{job} {build}");
        }
        for step in test["steps"].as_array().unwrap() {
            assert!(step["with"].get("ref").is_none(), "{job}");
            assert!(step.get("continue-on-error").is_none(), "{job}");
        }
    }
    for entry in fs::read_dir("../../.github/workflows").unwrap() {
        let path = entry.unwrap().path();
        let source = fs::read_to_string(&path).unwrap();
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(!source.contains("write-all"), "{name}");
        assert_eq!(
            source.matches("updateRefs(").count(),
            usize::from(name == "update.yml"),
            "{name}"
        );
        let writers = workflow(path.file_stem().unwrap().to_str().unwrap())["jobs"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, job)| job["permissions"]["contents"] == "write")
            .map(|(job, _)| job.clone())
            .collect::<Vec<_>>();
        let expected: &[&str] = match name {
            "update.yml" => &["promote"],
            "release.yml" => &["publish"],
            _ => &[],
        };
        assert_eq!(writers, expected, "{name}");
        assert_eq!(
            source.matches("contents: write").count(),
            expected.len(),
            "{name}"
        );
    }
}

#[test]
fn a_newer_merge_replaces_the_waiting_update() {
    assert_eq!(
        workflow("update")["concurrency"],
        serde_json::json!({"group": "update-${{ github.ref }}", "cancel-in-progress": false})
    );
}

// Files outside the crate that a release contains.
fn compiled() -> BTreeSet<String> {
    fn visit(dir: &Path, found: &mut BTreeSet<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, found);
                continue;
            }
            let source = fs::read_to_string(&path).unwrap();
            for macro_name in ["include_str!(", "include_bytes!("] {
                for (at, _) in source.match_indices(macro_name) {
                    let rest = &source[at + macro_name.len()..];
                    let file = rest.trim_start().strip_prefix('"').unwrap();
                    let file = path
                        .parent()
                        .unwrap()
                        .join(&file[..file.find('"').unwrap()]);
                    let file = file.canonicalize().unwrap();
                    let root = Path::new("../..").canonicalize().unwrap();
                    let name = file.strip_prefix(root).unwrap().to_str().unwrap();
                    if !name.starts_with("bootstrap/native/") {
                        found.insert(name.into());
                    }
                }
            }
        }
    }
    let mut found = BTreeSet::new();
    visit(Path::new("src"), &mut found);
    assert!(!found.is_empty());
    found
}

// GitHub applies the patterns in order and the last match decides.
fn starts_an_update(file: &str) -> bool {
    let update = workflow("update");
    let mut starts = false;
    for pattern in update["on"]["push"]["paths"].as_array().unwrap() {
        let pattern = pattern.as_str().unwrap();
        let (include, pattern) = match pattern.strip_prefix('!') {
            Some(pattern) => (false, pattern),
            None => (true, pattern),
        };
        let matches = if let Some(suffix) = pattern.strip_prefix("**") {
            file.ends_with(suffix)
        } else if let Some(dir) = pattern.strip_suffix("**") {
            file.starts_with(dir)
        } else {
            assert!(!pattern.contains(['*', '?', '[', '+']), "{pattern}");
            file == pattern
        };
        if matches {
            starts = include;
        }
    }
    starts
}

#[test]
fn only_files_that_machines_read_start_an_update() {
    assert_eq!(
        workflow("update")["on"]["push"]["branches"],
        serde_json::json!(["main"])
    );
    for file in [
        "dotfiles",
        "mise.toml",
        "agents/layers.json",
        "bootstrap/agent.json",
        "bootstrap/darwin/assets/black-wallpaper.plist",
        "bootstrap/native/launch.sh",
        "bootstrap/native/release",
        "chezmoi/.chezmoitemplates/mise.toml",
        "homebrew/Brewfile",
        "a/directory/added/later",
    ] {
        assert!(starts_an_update(file), "{file}");
    }
    for file in [
        "README.md",
        "docs/agents.md",
        "renovate.json",
        "verify/sandbox.sh",
        ".github/workflows/update.yml",
        "bootstrap/native/Cargo.lock",
        "bootstrap/native/src/main.rs",
        "bootstrap/native/tests/entry.rs",
        "bootstrap/windows/src/main.rs",
    ] {
        assert!(!starts_an_update(file), "{file}");
    }
    for file in compiled() {
        assert!(!starts_an_update(&file), "{file}");
    }
}

#[cfg(unix)]
#[test]
fn a_pull_request_builds_rust_except_for_guides_and_names_compiled_data() {
    use std::os::unix::fs::PermissionsExt;
    let verify = workflow("verify");
    let script = verify["jobs"]["verify"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["name"] == "Verify repository")
        .unwrap()["run"]
        .as_str()
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    for (name, body) in [
        ("sudo", "exit 0"),
        (
            "git",
            r#"test "$*" = "diff --name-only HEAD^1 HEAD"; printf '%s\n' "$CHANGED""#,
        ),
        (
            "mise",
            r#"case "$*" in *' config get '*) echo 1 ;; 'run '*) echo "$*"; case "$*" in *"$FAIL"*) exit 1 ;; esac ;; esac"#,
        ),
    ] {
        let path = temp.path().join(name);
        fs::write(&path, format!("#!/bin/bash\nset -e\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let run = |event: &str, changed: &str, fail: &str| {
        let result = Command::new("bash")
            .args(["-c", script])
            .env("PATH", format!("{}:/usr/bin:/bin", temp.path().display()))
            .env("GITHUB_EVENT_NAME", event)
            .env("CHANGED", changed)
            .env("FAIL", fail)
            .output()
            .unwrap();
        (
            result.status.success(),
            String::from_utf8(result.stdout).unwrap(),
        )
    };
    for (event, changed, rust) in [
        ("pull_request", "README.md\ndocs/agents.md", false),
        ("pull_request", ".agents/skills/example/SKILL.md", false),
        ("pull_request", "docs/agents.md\ndocs/bootstrap.md", true),
        ("pull_request", "docs/agents.md\nagents/layers.json", true),
        ("pull_request", "verify/lab/README.md", true),
        ("pull_request", "chezmoi/.chezmoitemplates/mise.toml", true),
        ("workflow_dispatch", "README.md", true),
    ] {
        let (passed, log) = run(event, changed, "nothing");
        assert!(passed, "{changed}: {log}");
        for check in ["check:pinned", "check:names", "verify:fast"] {
            assert!(log.contains(check), "{changed}: {log}");
        }
        for check in ["check:code", "check:native", "compile:native-tests"] {
            assert_eq!(log.contains(check), rust, "{changed}: {log}");
        }
        assert!(!log.contains("::notice"));
    }
    for check in ["check:pinned", "check:native"] {
        assert!(!run("pull_request", "dotfiles", check).0, "{check}");
    }
    for file in compiled() {
        let (_, log) = run("pull_request", &file, "nothing");
        assert!(log.contains(&format!("::notice file={file}::")), "{log}");
    }
}

fn git(repo: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .current_dir(repo)
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{args:?}: {result:?}");
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

// Answers the GitHub calls of the promotion script from a local repository.
// RACE moves verified just before the write, as another writer would.
const GH: &str = r#"#!/bin/bash
set -euo pipefail
path=$2
json() { if [ "${3:-}" = --jq ]; then jq -r "$4" <<< "$5"; else printf '%s\n' "$5"; fi; }
case "$path" in
  graphql)
    for arg; do case "$arg" in old=*) old=${arg#*=} ;; new=*) new=${arg#*=} ;; esac; done
    if [ -n "${RACE:-}" ]; then git update-ref refs/heads/verified "$RACE"; fi
    git merge-base --is-ancestor "$old" "$new"
    git update-ref refs/heads/verified "$new" "$old"
    echo '{"data":{"updateRefs":{"clientMutationId":"promote"}}}' ;;
  */git/ref/heads/*)
    json "$1" "$2" "$3" "$4" "{\"object\":{\"sha\":\"$(git rev-parse --verify "refs/heads/${path##*/}")\"}}" ;;
  */compare/*)
    range=${path##*/}; range=${range%%\?*}; base=${range%...*}; head=${range#*...}
    merge=$(git merge-base "$base" "$head")
    if [ "$base" = "$head" ]; then status=identical
    elif [ "$merge" = "$base" ]; then status=ahead
    elif [ "$merge" = "$head" ]; then status=behind
    else status=diverged; fi
    json "$1" "$2" "$3" "$4" "{\"status\":\"$status\",\"merge_base_commit\":{\"sha\":\"$merge\"}}" ;;
  *) json "$1" "$2" "$3" "$4" '{"node_id":"R_test"}' ;;
esac
"#;

#[cfg(unix)]
#[test]
fn verified_moves_only_forward_to_the_tested_commit() {
    use std::os::unix::fs::PermissionsExt;
    let update = workflow("update");
    let script = update["jobs"]["promote"]["steps"][0]["run"]
        .as_str()
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    let repo = temp.path().join("repo");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&repo).unwrap();
    fs::write(bin.join("gh"), GH).unwrap();
    fs::set_permissions(bin.join("gh"), fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    let commit = |message: &str| {
        git(&repo, &["commit", "-q", "--allow-empty", "-m", message]);
        git(&repo, &["rev-parse", "HEAD"])
    };
    let [old, ship, newer] = ["old", "ship", "newer"].map(commit);
    git(&repo, &["checkout", "-q", "-b", "side", &old]);
    let side = commit("side");
    let run = |verified: &str, main: &str, set: &[(&str, &str)]| -> (Output, String) {
        git(&repo, &["update-ref", "refs/heads/verified", verified]);
        git(&repo, &["update-ref", "refs/heads/main", main]);
        let path = std::env::join_paths(
            std::iter::once(bin.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let result = Command::new("bash")
            .args(["-c", script])
            .current_dir(&repo)
            .env("PATH", path)
            .env("GITHUB_REPOSITORY", "owner/repo")
            .env("GITHUB_REF", "refs/heads/main")
            .env("GITHUB_RUN_ATTEMPT", "2")
            .env("GITHUB_SHA", &ship)
            .envs(set.iter().copied())
            .output()
            .unwrap();
        (result, git(&repo, &["rev-parse", "refs/heads/verified"]))
    };
    for (name, verified, main, set, passes, expected) in [
        ("main is the commit", &old, &ship, &[][..], true, &ship),
        ("main moved on", &old, &newer, &[], true, &ship),
        ("already there", &ship, &newer, &[], true, &ship),
        ("verified is newer", &newer, &newer, &[], true, &newer),
        ("verified diverged", &side, &ship, &[], false, &side),
        ("main lost the commit", &old, &side, &[], false, &old),
        (
            "other ref",
            &old,
            &ship,
            &[("GITHUB_REF", "refs/heads/side")],
            false,
            &old,
        ),
        (
            "another writer",
            &old,
            &ship,
            &[("RACE", side.as_str())],
            false,
            &side,
        ),
    ] {
        let (result, actual) = run(verified, main, set);
        assert_eq!(result.status.success(), passes, "{name}: {result:?}");
        assert_eq!(&actual, expected, "{name}: {result:?}");
    }
}

// Every job that a job waits for, directly or through another job.
fn ancestors(jobs: &Value, name: &str) -> BTreeSet<String> {
    let needs = match &jobs[name]["needs"] {
        Value::String(job) => vec![job.clone()],
        Value::Array(list) => list
            .iter()
            .map(|job| job.as_str().unwrap().to_owned())
            .collect(),
        _ => vec![],
    };
    needs
        .into_iter()
        .flat_map(|job| {
            let mut found = ancestors(jobs, &job);
            found.insert(job);
            found
        })
        .collect()
}

#[test]
fn one_serialized_run_checks_main_before_anything_ships() {
    let release = workflow("release");
    assert_eq!(
        release["concurrency"],
        serde_json::json!({
            "group": "release-${{ github.repository }}-main",
            "cancel-in-progress": false,
            "queue": "max"
        })
    );
    assert!(release.get("defaults").is_none());
    assert_eq!(release["permissions"], serde_json::json!({}));
    let jobs = &release["jobs"];

    let refuse = &jobs["refuse"];
    assert_eq!(refuse["if"], "github.ref != 'refs/heads/main'");
    let script = refuse["steps"][0]["run"].as_str().unwrap();
    let result = Command::new("bash").args(["-c", script]).output().unwrap();
    assert_eq!(result.status.code(), Some(1), "{result:?}");

    let checks = &jobs["checks"];
    assert_eq!(checks["if"], "github.ref == 'refs/heads/main'");
    assert_eq!(checks["uses"], "$/.github/workflows/verify.yml");
    read_only(checks);
    for (name, job) in jobs.as_object().unwrap() {
        if ["refuse", "checks"].contains(&name.as_str()) {
            continue;
        }
        assert!(ancestors(jobs, name).contains("checks"), "{name}");
        // A job that ignores failed or skipped jobs must name the result it needs.
        let condition = job["if"].as_str().unwrap_or_default();
        for status in ["always()", "failure()"] {
            assert!(!condition.contains(status), "{name}");
        }
        assert_eq!(condition.contains("cancelled()"), name == "check", "{name}");
        assert!(job.get("continue-on-error").is_none(), "{name}");
        assert_eq!(
            job["permissions"]["contents"] == "write",
            name == "publish",
            "{name}"
        );
    }
    assert_eq!(
        jobs["check"]["if"],
        "${{ !cancelled() && needs.plan.result == 'success' }}"
    );
    // Every checkout takes the commit of the run, even after main moves.
    for name in ["release", "verify"] {
        let source = workflow(name);
        for (job, body) in source["jobs"].as_object().unwrap() {
            for step in body["steps"].as_array().into_iter().flatten() {
                if step["uses"]
                    .as_str()
                    .is_some_and(|uses| uses.starts_with("actions/checkout@"))
                {
                    assert!(step["with"].get("ref").is_none(), "{name} {job}");
                }
            }
        }
    }
}

#[test]
fn a_planned_version_that_was_not_released_fails_the_run() {
    let release = workflow("release");
    let steps = release["jobs"]["check"]["steps"].as_array().unwrap();
    let script = steps.last().unwrap()["run"].as_str().unwrap();
    let (gate, _) = script.split_once("gh api").unwrap();
    let gate = |version: &str, publish: &str, state: &str, inspect: &str| {
        Command::new("bash")
            .args(["-c", gate])
            .env("VERSION", version)
            .env("PUBLISH", publish)
            .env("STATE", state)
            .env("INSPECT", inspect)
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(gate("1.2.3", "success", "complete", "success"));
    assert!(gate("", "skipped", "", "skipped"));
    // The signer, and every job after it, skips when it refuses the event.
    assert!(!gate("1.2.3", "skipped", "", "skipped"));
    assert!(!gate("1.2.3", "success", "superseded", "skipped"));
    assert!(!gate("1.2.3", "success", "complete", "failure"));
    assert!(!gate("1.2.3", "failure", "", "skipped"));
    assert!(!gate("", "success", "complete", "success"));
}
