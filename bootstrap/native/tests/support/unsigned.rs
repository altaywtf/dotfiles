// The local mirror contains only the unsigned Cargo executable. The final
// archive smoke test exercises the Developer ID handoff and observes the PID.
pub fn launcher() -> String {
    let source = include_str!("../../launch.sh");
    let handoff = r#"exec "$cli" launch-updater "$binary" "$@""#;
    assert_eq!(source.matches(handoff).count(), 1);
    source.replace(handoff, r#"exec "$cli" "$@""#)
}
