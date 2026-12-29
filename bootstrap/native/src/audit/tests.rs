use super::*;
use serde_json::{Value, json};
use std::path::Path;

const POLICY: &[u8] = include_bytes!("../../../../audit/secrets/gitleaks-policy.json");
const LOW: &[u8] = br#"[{"RuleID":"generic-api-key","Match":"hidden"}]"#;
const MIXED: &[u8] = br#"[
    {"RuleID":"generic-api-key","Secret":"hidden","File":"/outside/hidden","SymlinkFile":"/private/var/stage/home/config"},
    {"RuleID":"private-key","File":"/var/stage/../hidden","Match":"hidden"},
    {"RuleID":"private-key","File":"hidden"},
    {"RuleID":"bad\nhidden","File":"/var/stage/home/\u001bhidden"},
    {"RuleID":{"private":"hidden"},"File":"/var/stage-other/hidden"}
]"#;

fn render(
    format: Format,
    scope: Scope<'_>,
    run: impl FnOnce(&mut Report<'_>),
) -> (u8, String, String) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut report = Report::new(format, &mut out, &mut err);
    run(&mut report);
    let code = report.finish(scope).unwrap();
    let out = String::from_utf8(out).unwrap();
    let err = String::from_utf8(err).unwrap();
    assert!(!out.contains("hidden") && !err.contains("hidden"));
    if format == Format::Json {
        assert!(err.is_empty());
        assert_eq!(out.lines().count(), 1);
        assert!(out.ends_with('\n'));
    }
    (code, out, err)
}

fn scan(report: &mut Report<'_>, status: Option<i32>, data: &[u8], verified: Option<i32>) {
    report
        .local_scan(Path::new("/var/stage"), 2, POLICY, status, data, verified)
        .unwrap();
}

#[test]
fn text_routes_sections_successes_and_diagnostics() {
    let (code, out, err) = render(Format::Text, Scope::Repo { mscp: false }, |r| {
        r.section("Checks").unwrap();
        r.finding(Finding::Ok, "clean").unwrap();
        r.finding(Finding::Fail, "missing").unwrap();
        r.finding(Finding::Warn, "review").unwrap();
    });
    assert_eq!(code, 1);
    assert_eq!(
        out,
        "\n## Checks\nok clean\n\nsecurity audit summary: 1 failed, 1 warnings\n"
    );
    assert_eq!(err, "FAILED: missing\nwarn review\n");
}

#[test]
fn host_and_repo_json_have_only_their_own_fields() {
    let host = Scope::Host(HostStats {
        lynis_version: "3.1.0",
        hardening_index: 75,
        tests_performed: 42,
        lynis_warnings: 3,
        lynis_suggestions: 8,
        privileged: false,
    });
    let (code, out, _) = render(Format::Json, host, |r| {
        r.finding(Finding::Warn, "hidden").unwrap();
    });
    assert_eq!(code, 0);
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap(),
        json!({
            "audit":"host-security","status":"warn","failed":0,"warnings":1,
            "lynis_version":"3.1.0","hardening_index":75,"tests_performed":42,
            "lynis_warnings":3,"lynis_suggestions":8,"privileged":false
        })
    );
    for (mscp, expected) in [(true, "enabled"), (false, "skipped")] {
        let (code, out, _) = render(Format::Json, Scope::Repo { mscp }, |_| {});
        assert_eq!(code, 0);
        assert_eq!(
            serde_json::from_str::<Value>(&out).unwrap(),
            json!({
                "audit":"repo-security","status":"pass","failed":0,"warnings":0,
                "mscp":expected
            })
        );
    }
}

#[test]
fn only_relative_staged_locators_reach_text() {
    let (code, _, err) = render(Format::Text, Scope::Workstation, |r| {
        scan(r, Some(183), MIXED, Some(0))
    });
    assert_eq!(code, 1);
    assert_eq!(
        err,
        concat!(
            "finding rule=generic-api-key path=home/config\n",
            "finding rule=private-key path=unknown\n",
            "finding rule=private-key path=unknown\n",
            "finding rule=unknown path=unknown\n",
            "finding rule=unknown path=unknown\n",
            "FAILED: gitleaks reported findings at or above the failure threshold\n",
        )
    );
}

#[test]
fn json_aggregates_checks_separately_from_individual_findings() {
    let scope = Scope::Devbox {
        user: "fixture",
        devbox_user: "developer",
    };
    let (code, out, _) = render(Format::Json, scope, |r| {
        r.section("hidden").unwrap();
        scan(r, Some(183), MIXED, Some(183));
        scan(r, Some(183), LOW, Some(0));
    });
    assert_eq!(code, 1);
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap(),
        json!({
            "audit":"devbox-security","user":"fixture","devbox_user":"developer",
            "status":"fail","failed":2,"warnings":1,
            "secret_scan_count":4,"secret_scan_finding_count":6,
            "secret_scan_rules":{"generic-api-key":2,"private-key":2,"unknown":2},
            "secret_scan_severities":{"low":2,"high":4}
        })
    );
}

#[test]
fn tool_errors_and_contradictory_reports_fail_closed() {
    let clean: &[u8] = b"[]";
    for (status, data, verified, expected, failed, warnings) in [
        (Some(0), clean, Some(0), "pass", 0, 0),
        (Some(183), LOW, Some(0), "warn", 0, 1),
        (Some(0), LOW, Some(0), "fail", 1, 1),
        (Some(183), clean, Some(0), "fail", 2, 0),
        (Some(1), clean, Some(0), "fail", 2, 0),
        (None, clean, Some(0), "fail", 2, 0),
        (Some(0), clean, None, "fail", 1, 0),
        (Some(0), clean, Some(183), "fail", 1, 0),
        (Some(0), b"hidden", Some(0), "fail", 1, 0),
        (Some(0), b"[null]", Some(0), "fail", 1, 0),
    ] {
        let (code, out, _) = render(Format::Json, Scope::Workstation, |r| {
            scan(r, status, data, verified)
        });
        let summary: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(code, u8::from(failed > 0));
        assert_eq!(summary["status"], expected);
        assert_eq!(summary["failed"], failed);
        assert_eq!(summary["warnings"], warnings);
        assert!(summary.get("user").is_none());
    }
}

#[test]
fn malformed_policy_cannot_downgrade_findings() {
    for policy in [
        r#"{"version":1,"defaultSeverity":"toString","failureThreshold":"high","rules":{}}"#,
        r#"{"version":2,"defaultSeverity":"low","failureThreshold":"critical","rules":{}}"#,
        r#"{"version":1,"defaultSeverity":"hidden","failureThreshold":"high","rules":{}}"#,
        r#"{"version":1,"defaultSeverity":"low","failureThreshold":"high","rules":{"generic-api-key":"hidden"}}"#,
    ] {
        let (code, _, err) = render(Format::Text, Scope::Workstation, |r| {
            r.local_scan(
                Path::new("/var/stage"),
                1,
                policy.as_bytes(),
                Some(183),
                LOW,
                Some(0),
            )
            .unwrap();
        });
        assert_eq!(code, 1);
        assert!(err.starts_with("FAILED:"));
    }
}

#[test]
fn locator_fallbacks_and_mixed_severity() {
    let data = br#"[
        {"RuleID":"private-key","File":"/var/stage/home/.ssh/id","Secret":"hidden"},
        {"RuleID":"token","File":"/outside/hidden","Match":"hidden"},
        {"RuleID":"relative","File":"home/.ssh/id"},
        {"RuleID":"empty","File":""},
        {"RuleID":{"private":"hidden"},"SymlinkFile":{},"File":"/var/stage/home/token"},
        {"RuleID":"token","File":{"private":"hidden"}}
    ]"#;
    let (code, _, err) = render(Format::Text, Scope::Workstation, |r| {
        scan(r, Some(183), data, Some(0))
    });
    assert_eq!(code, 1);
    assert_eq!(
        err.lines().take(6).collect::<Vec<_>>(),
        [
            "finding rule=private-key path=home/.ssh/id",
            "finding rule=token path=unknown",
            "finding rule=relative path=unknown",
            "finding rule=empty path=unknown",
            "finding rule=unknown path=home/token",
            "finding rule=token path=unknown"
        ]
    );
    let (_, out, _) = render(Format::Json, Scope::Workstation, |r| {
        scan(r, Some(183), data, Some(0));
        scan(
            r,
            Some(183),
            br#"[{"RuleID":"private-key"},{"RuleID":"generic-api-key"}]"#,
            Some(0),
        );
    });
    let summary: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        summary["secret_scan_rules"],
        json!({"private-key":2,"token":2,"relative":1,"empty":1,"unknown":1,"generic-api-key":1})
    );
    assert_eq!(summary["secret_scan_severities"], json!({"high":7,"low":1}));
    assert_eq!(summary["secret_scan_finding_count"], 8);
    assert_eq!(summary["failed"], 2);
}

#[test]
fn text_paths_cannot_inject_diagnostic_lines() {
    let (_, _, err) = render(Format::Text, Scope::Workstation, |r| {
        r.finding(Finding::Warn, "file\nFAILED: forged\x1b")
            .unwrap()
    });
    assert_eq!(err, "warn file�FAILED: forged�\n");
}
