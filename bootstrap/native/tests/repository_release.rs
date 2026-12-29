use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, path::Path};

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
    assert_eq!(sign["environment"], "dotfiles-signing");
    read_only(&sign);
    let signing = action(&sign, "/sign-macos@");
    for forbidden in ["checkout", "mise run", "./dotfiles"] {
        assert!(!sign.to_string().contains(forbidden));
    }
    assert!(!release.to_string().contains("secrets."));
    let verify = workflow("verify");
    let caller = verify["jobs"]["publish"]["secrets"].as_object().unwrap();
    let required = release["on"]["workflow_call"]["secrets"]
        .as_object()
        .unwrap();
    let names = signing["with"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(|v| {
            v.as_str()?
                .strip_prefix("${{ secrets.")?
                .strip_suffix(" }}")
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(names.len(), 5);
    assert_eq!(caller.len(), 5);
    assert_eq!(required.len(), 5);
    assert_eq!(sign.to_string().matches("secrets.").count(), 5);
    for name in names {
        assert!(
            name.starts_with("APPLE_")
                && name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        );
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
fn main_previews_platform_skips_with_the_publishers_pinned_wax_and_stable_track() {
    let verify = workflow("verify");
    let scope = &verify["jobs"]["scope"];
    read_only(scope);
    assert!(!scope.to_string().contains("secrets."));
    let setup = action(scope, "/wax/setup@");
    let release = workflow("release");
    let publisher = action(&release["jobs"]["plan"], "/wax/setup@");
    assert_eq!(setup["uses"], publisher["uses"]);
    assert_eq!(setup["with"], publisher["with"]);
    assert_eq!(
        scope["outputs"]["platforms"],
        "${{ steps.changes.outputs.platforms == 'true' || steps.preview.outputs.version != '' }}"
    );
    let preview = scope["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["id"] == "preview")
        .unwrap();
    let condition = "github.event_name == 'push' && steps.changes.outputs.platforms == 'false'";
    assert_eq!(setup["if"], condition);
    assert_eq!(preview["if"], condition);
    assert_eq!(
        preview["run"].as_str().unwrap().trim(),
        "cd \"$(mktemp -d)\"\nwax plan-track stable \"$GITHUB_WORKSPACE\""
    );
}

#[test]
fn main_releases_queue_and_report_the_held_revision_without_promoting() {
    let verify = workflow("verify");
    let jobs = verify["jobs"].as_object().unwrap();
    let publish = &jobs["publish"];
    assert_eq!(publish["needs"], "eligible");
    assert_eq!(publish["uses"], "$/.github/workflows/release.yml");
    assert_eq!(
        publish["if"],
        "${{ !cancelled() && needs.eligible.result == 'success' && github.event_name == 'push' && github.ref == 'refs/heads/main' && !contains(github.event.head_commit.message, '[skip ci]') }}"
    );
    let queue = &publish["concurrency"];
    assert_eq!(queue["group"], "release-${{ github.repository }}-main");
    assert_eq!(queue["cancel-in-progress"], false);
    assert_eq!(queue["queue"], "max");

    assert!(!jobs.contains_key("promote"));
    let source = fs::read_to_string("../../.github/workflows/verify.yml").unwrap();
    for forbidden in ["write-all", "refs/heads/verified"] {
        assert!(!source.contains(forbidden), "{forbidden}");
    }
    assert!(
        !source
            .lines()
            .any(|line| line.trim_start().starts_with("promote:"))
    );
    assert_eq!(source.matches("contents: write").count(), 1);
    assert_eq!(verify["permissions"], serde_json::json!({}));
    for (name, job) in jobs {
        let permissions = &job["permissions"];
        assert!(permissions.is_null() || permissions.is_object(), "{name}");
        assert_eq!(
            permissions["contents"] == "write",
            name == "publish",
            "{name}"
        );
    }
    let hold = &jobs["promotion-hold"];
    assert_eq!(hold["name"], "Report the held verified revision");
    assert_eq!(hold["needs"], "publish");
    assert_eq!(
        hold["if"],
        "${{ !cancelled() && needs.publish.result == 'success' && github.event_name == 'push' && github.ref == 'refs/heads/main' && needs.publish.outputs.ready == 'true' }}"
    );
    assert_eq!(hold["permissions"], serde_json::json!({"contents":"read"}));
    let steps = hold["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0]["env"]["GH_TOKEN"], "${{ github.token }}");
    assert_eq!(
        steps[0]["run"].as_str().unwrap().trim(),
        r#"set -euo pipefail
held=$(gh api "repos/$GITHUB_REPOSITORY/git/ref/heads/verified" --jq .object.sha)
[[ "$held" =~ ^[0-9a-f]{40}$ ]]
echo "::notice::Promotion on hold for $GITHUB_SHA; verified is $held""#
    );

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
