use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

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
    let verify = workflow("verify");
    let caller = &verify["jobs"]["publish"]["secrets"];
    let required = &release["on"]["workflow_call"]["secrets"];
    assert_eq!(caller, &sign["secrets"]);
    assert_eq!(caller.as_object().unwrap().len(), 5);
    assert_eq!(required.as_object().unwrap().len(), 5);
    assert_eq!(sign.to_string().matches("secrets.").count(), 5);
    for name in [
        "APPLE_DEVELOPER_ID_CERTIFICATE_P12_BASE64",
        "APPLE_DEVELOPER_ID_CERTIFICATE_PASSWORD",
        "APPLE_NOTARY_API_KEY_P8_BASE64",
        "APPLE_NOTARY_API_KEY_ID",
        "APPLE_NOTARY_API_ISSUER_ID",
    ] {
        assert_eq!(caller[name], format!("${{{{ secrets.{name} }}}}"));
        assert_eq!(required[name]["required"], true);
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
    assert!(runs(plan, "wax plan-track stable project"));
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
fn platform_checks_run_on_main_and_dispatch_without_delaying_prs() {
    let verify = workflow("verify");
    let windows = workflow("windows");
    for workflow in [&verify, &windows] {
        assert_eq!(
            workflow["on"]["push"],
            serde_json::json!({"branches":["main"]})
        );
        assert!(workflow["on"].get("workflow_dispatch").is_some());
    }
    assert!(windows["on"].get("pull_request").is_none());
    assert!(verify["on"].get("pull_request").is_some());
    let jobs = &verify["jobs"];
    assert!(jobs["verify"].get("needs").is_none());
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
const HOLD: &str = r#"name: Report the held verified revision
needs: publish
if: ${{ github.event_name == 'push' && github.ref == 'refs/heads/main' && needs.publish.outputs.ready == 'true' }}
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
needs: publish
if: ${{ github.event_name == 'push' && github.ref == 'refs/heads/main' && github.run_attempt == '1' && needs.publish.outputs.ready == 'true' }}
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
      test "$GITHUB_EVENT_NAME" = push
      test "$GITHUB_REF" = refs/heads/main
      test "$GITHUB_RUN_ATTEMPT" = 1
      [[ "$GITHUB_SHA" =~ ^[0-9a-f]{40}$ && "$GITHUB_SHA" != 0000000000000000000000000000000000000000 ]]
      repo="repos/$GITHUB_REPOSITORY"
      repository_id=$(gh api "$repo" --jq .node_id)
      test -n "$repository_id"
      ref() { gh api "$repo/git/ref/heads/$1" --jq .object.sha; }
      old=$(ref verified)
      [[ "$old" =~ ^[0-9a-f]{40}$ && "$old" != 0000000000000000000000000000000000000000 ]]
      gh api "$repo/compare/$old...$GITHUB_SHA" | jq -se 'length == 1 and .[0].status == "ahead" and .[0].behind_by == 0'
      verified=$(ref verified)
      main=$(ref main)
      test "$verified" = "$old"
      test "$main" = "$GITHUB_SHA"
      # A lost response is ambiguous. Read both refs even on failure; never retry the write.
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
      main=$(ref main) || status=1
      echo "After promotion: verified=$verified main=$main"
      test "$status" = 0
      test "$verified" = "$GITHUB_SHA"
      test "$main" = "$GITHUB_SHA"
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
        "github.run_attempt == '1' && ",
        "needs.publish.outputs.ready == 'true'",
    ] {
        let altered = serde_saphyr::from_str::<Value>(&PROMOTE.replace(guard, "")).unwrap();
        assert!(
            !promotion_matches(&serde_json::json!({"promote":altered})),
            "{guard}"
        );
    }
}

#[test]
fn main_releases_queue_and_require_exactly_one_approved_promotion_job() {
    let verify = workflow("verify");
    let jobs = verify["jobs"].as_object().unwrap();
    let publish = &jobs["publish"];
    let mut needs: Vec<_> = publish["needs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job.as_str().unwrap())
        .collect();
    needs.sort_unstable();
    assert_eq!(
        needs,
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
    assert_eq!(publish["permissions"]["contents"], "write");
    assert_eq!(
        verify["env"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["MISE_VERSION"]
    );
    assert!(verify.get("defaults").is_none());
    assert_eq!(publish["uses"], "$/.github/workflows/release.yml");
    assert_eq!(
        publish["if"],
        "${{ github.event_name == 'push' && github.ref == 'refs/heads/main' && !contains(github.event.head_commit.message, '[skip ci]') }}"
    );
    let queue = &publish["concurrency"];
    assert_eq!(queue["group"], "release-${{ github.repository }}-main");
    assert_eq!(queue["cancel-in-progress"], false);
    assert_eq!(queue["queue"], "max");

    assert!(promotion_matches(&verify["jobs"]));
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
        if !matches!(
            path.extension().and_then(|x| x.to_str()),
            Some("yml" | "yaml")
        ) || matches!(
            path.file_name().unwrap().to_str().unwrap(),
            "verify.yml" | "release.yml" | "certify.yml"
        ) {
            continue;
        }
        let other: Value = serde_saphyr::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        for scope in std::iter::once(&other).chain(other["jobs"].as_object().unwrap().values()) {
            let permissions = &scope["permissions"];
            assert_ne!(permissions, "write-all", "{}", path.display());
            assert_ne!(permissions["contents"], "write", "{}", path.display());
        }
    }
    let source = fs::read_to_string("../../.github/workflows/verify.yml").unwrap();
    assert!(!source.contains("write-all"));
    assert_eq!(
        source.matches("refs/heads/verified").count(),
        usize::from(automatic)
    );
    assert_eq!(
        source
            .lines()
            .filter(|line| line.trim_start().starts_with("promote:"))
            .count(),
        usize::from(automatic)
    );
    assert_eq!(
        source.matches("contents: write").count(),
        1 + usize::from(automatic)
    );
    assert_eq!(verify["permissions"], serde_json::json!({}));
    for (name, job) in jobs {
        let permissions = &job["permissions"];
        assert!(permissions.is_null() || permissions.is_object(), "{name}");
        assert_eq!(
            permissions["contents"] == "write",
            matches!(name.as_str(), "publish" | "promote"),
            "{name}"
        );
    }

    let release = workflow("release");
    assert_eq!(
        release["on"]["workflow_call"]["outputs"]["ready"]["value"],
        "${{ jobs.check.outputs.ready }}"
    );
    let check = &release["jobs"]["check"];
    assert_eq!(
        check["outputs"]["ready"],
        "${{ steps.check.outputs.ready }}"
    );
    assert_eq!(
        check["if"]
            .as_str()
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        "!cancelled() && needs.plan.result == 'success' && ((needs.plan.outputs.version == '' && needs.publish.result == 'skipped') || (needs.publish.outputs.state == 'complete' && needs.inspect.result == 'success'))"
    );
    let script = check["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["id"] == "check")
        .unwrap()["run"]
        .as_str()
        .unwrap();
    let (_, after) = script
        .split_once(r#"test "$(sh bootstrap/native/release.sh)" = "$tag""#)
        .unwrap();
    assert!(after.contains(r#"echo ready=true >> "$GITHUB_OUTPUT""#));
}
