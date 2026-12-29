use super::*;

// Evaluate the Brewfile DSL with recording methods; never call Homebrew.
fn evaluate(files: &[PathBuf]) -> io::Result<BTreeSet<String>> {
    let output = Command::new("ruby")
        .args([
            "-e",
            r#"
require "json"
entries = []
%w[brew cask tap].each do |kind|
  define_singleton_method(kind) { |name, **options| entries << [kind, name, options] }
end
ARGV.each { |path| load path }
puts entries.map { |entry| JSON.generate(entry) }
"#,
        ])
        .args(files)
        .env_remove("HOMEBREW_BUNDLE_DOTFILES_PROFILE")
        .output()?;
    assert!(output.status.success(), "{output:?}");
    Ok(String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(String::from)
        .collect())
}

#[test]
fn standalone_and_composed_brewfiles_have_the_same_profile_boundaries() -> io::Result<()> {
    use Selection::*;
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let temp = tempfile::tempdir()?;
    let personal = evaluate(&[repo.join("homebrew/Brewfile.personal-workstation")])?;
    assert!(!personal.is_empty());
    for profile in [
        Agent,
        Base,
        BasePersonal,
        Devbox,
        DevboxPersonal,
        DevboxManaged,
        Workstation,
        WorkstationPersonal,
    ] {
        let files = layers(&repo, profile);
        let entries = evaluate(&files)?;
        let combined = composed(temp.path(), &files)?;
        assert_eq!(
            evaluate(&[combined.path().to_owned()])?,
            entries,
            "{profile:?}"
        );
        assert_eq!(entries.is_empty(), profile == Agent);
        assert_eq!(
            entries.iter().any(|s| s.contains("/slopwake\"")),
            profile == WorkstationPersonal
        );
        for name in ["ghostty", "helium-browser", "duti"] {
            assert_eq!(
                entries.iter().any(|s| s.contains(&format!("\"{name}\""))),
                matches!(
                    profile,
                    Workstation | WorkstationPersonal | Devbox | DevboxPersonal | DevboxManaged
                ),
                "{profile:?}: {name}"
            );
        }
        for entry in &personal {
            assert_eq!(
                entries.contains(entry),
                profile == WorkstationPersonal,
                "{profile:?}: {entry}"
            );
        }
    }
    assert_eq!(fs::read_dir(temp.path())?.count(), 0);
    Ok(())
}
