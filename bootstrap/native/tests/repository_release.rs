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
fn merges_start_nothing_and_a_manual_check_cannot_publish() {
    for entry in fs::read_dir("../../.github/workflows").unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap();
        let triggers = workflow(name)["on"].clone();
        let triggers: Vec<_> = triggers.as_object().unwrap().keys().cloned().collect();
        let expected: &[&str] = match name {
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
    assert_eq!(jobs["verify"]["if"], "${{ !inputs.release }}");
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
const HOLD: &str = r#"name: Report the held verified revision
needs: check
if: ${{ !cancelled() && needs.check.result == 'success' }}
runs-on: ubuntu-26.04
timeout-minutes: 5
permissions:
  contents: read
steps:
  - name: Record the fleet revision after release checks
    env:
      GH_TOKEN: ${{ github.token }}
    run: |
      set -euo pipefail
      held=$(gh api "repos/$GITHUB_REPOSITORY/git/ref/heads/verified" --jq .object.sha)
      [[ "$held" =~ ^[0-9a-f]{40}$ ]]
      echo "::notice::Promotion on hold for $GITHUB_SHA; verified is $held"
"#;

const PROMOTE: &str = r#"name: Advance verified after release checks
needs: check
if: ${{ !cancelled() && needs.check.result == 'success' }}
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
      test "$GITHUB_EVENT_NAME" = workflow_dispatch
      test "$GITHUB_REF" = refs/heads/main
      if [ "$GITHUB_RUN_ATTEMPT" != 1 ]; then
        echo "::error::A rerun cannot move verified. Start a new release run."
        exit 1
      fi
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
      # Newer commits on main wait for the next release.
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

fn promotion_matches(jobs: &Value) -> bool {
    let (actual, expected) = match (jobs.get("promotion-hold"), jobs.get("promote")) {
        (Some(job), None) => (job, HOLD),
        (None, Some(job)) => (job, PROMOTE),
        _ => return false,
    };
    *actual == serde_saphyr::from_str::<Value>(expected).unwrap()
}

#[test]
fn reject_ambiguous_or_modified_promotion_jobs() {
    let hold = serde_saphyr::from_str::<Value>(HOLD).unwrap();
    let promote = serde_saphyr::from_str::<Value>(PROMOTE).unwrap();
    assert!(!promotion_matches(&serde_json::json!({})));
    assert!(!promotion_matches(
        &serde_json::json!({"promotion-hold":hold,"promote":promote})
    ));
    for (key, job) in [("promotion-hold", hold), ("promote", promote)] {
        let mut jobs = serde_json::json!({(key):job});
        assert!(promotion_matches(&jobs));
        jobs[key]["steps"][0]["continue-on-error"] = Value::Bool(true);
        assert!(!promotion_matches(&jobs));
    }
    for guard in [
        "beforeOid:$old,",
        "force:false",
        "\"$GITHUB_RUN_ATTEMPT\" != 1",
        " && needs.check.result == 'success'",
    ] {
        let altered = serde_saphyr::from_str::<Value>(&PROMOTE.replace(guard, "")).unwrap();
        assert!(
            !promotion_matches(&serde_json::json!({"promote":altered})),
            "{guard}"
        );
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
    assert_eq!(checks["with"], serde_json::json!({"release": true}));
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
        assert_eq!(
            condition.contains("cancelled()"),
            matches!(name.as_str(), "check" | "promote" | "promotion-hold"),
            "{name}"
        );
        assert!(job.get("continue-on-error").is_none(), "{name}");
        assert_eq!(
            job["permissions"]["contents"] == "write",
            matches!(name.as_str(), "publish" | "promote"),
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
    let (gate, after) = script.split_once("gh api").unwrap();
    assert!(after.contains(r#"test "$(sh bootstrap/native/release.sh)" = "$tag""#));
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
fn verified_moves_only_forward_to_the_commit_of_a_first_attempt() {
    use std::os::unix::fs::PermissionsExt;
    let release = workflow("release");
    let script = release["jobs"]["promote"]["steps"][0]["run"]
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
            .env("GITHUB_EVENT_NAME", "workflow_dispatch")
            .env("GITHUB_REF", "refs/heads/main")
            .env("GITHUB_RUN_ATTEMPT", "1")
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
            "rerun",
            &old,
            &ship,
            &[("GITHUB_RUN_ATTEMPT", "2")],
            false,
            &old,
        ),
        (
            "push",
            &old,
            &ship,
            &[("GITHUB_EVENT_NAME", "push")],
            false,
            &old,
        ),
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

#[test]
fn exactly_one_approved_promotion_job_exists() {
    let release = workflow("release");
    let jobs = release["jobs"].as_object().unwrap();
    assert!(promotion_matches(&release["jobs"]));
    let automatic = jobs.contains_key("promote");
    // Retire the reviewed one-time writer in the same change that restores automation.
    let workflows = Path::new("../../.github/workflows");
    let manual = workflows.join("certify.yml");
    assert_eq!(manual.try_exists().unwrap(), !automatic);
    if !automatic {
        let digest = Sha256::digest(fs::read(manual).unwrap());
        assert_eq!(
            hex::encode(digest),
            "ad9f10c24a74082abbb0a01245151f69e7a0365ffb4c92b5ec77600018dc5932"
        );
    }
    for entry in fs::read_dir(workflows).unwrap() {
        let path = entry.unwrap().path();
        let source = fs::read_to_string(&path).unwrap();
        assert!(!source.contains("write-all"), "{}", path.display());
        let name = path.file_name().unwrap().to_str().unwrap();
        if name == "certify.yml" {
            continue;
        }
        let writes = if name == "release.yml" {
            1 + usize::from(automatic)
        } else {
            0
        };
        assert_eq!(source.matches("contents: write").count(), writes, "{name}");
    }
}
