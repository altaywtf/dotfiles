use super::{Git, Runner, inventory::*, owned};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Error, Read},
    path::{Path, PathBuf},
};

// Advisory rows never enter the scheduled cleaner's candidate set.
#[derive(Serialize)]
struct Row<'a> {
    owner: &'a Path,
    path: &'a Path,
    location: &'static str,
    head: &'a str,
    branch: &'a str,
    upstream: String,
    landing: &'static str,
    #[serde(rename = "matchingCommit")]
    matching_commit: Option<String>,
    outputs: Vec<PathBuf>,
    status: &'static str,
}

fn location(home: &Path, path: &Path) -> &'static str {
    for (root, label) in [
        (".local/share/opencode/worktree", "opencode"),
        (".codex/worktrees", "codex"),
        (".claude/worktrees", "claude"),
        (".worktrees", "custom"),
        ("projects", "projects"),
    ] {
        if path
            .strip_prefix(home.join(root))
            .is_ok_and(|p| p.file_name().is_some())
        {
            return label;
        }
    }
    "external"
}

impl Git<'_> {
    // Only for Git queries where exit 1 means a negative answer.
    fn query(&self, args: &[&str]) -> io::Result<Option<Vec<u8>>> {
        let name = git_command(args);
        let output = self
            .run(args)
            .map_err(|e| Error::new(e.kind(), format!("git {name}: {e}")))?;
        match output.status.code() {
            Some(0) => Ok(Some(output.stdout)),
            Some(1) => Ok(None),
            _ => {
                // Repository helpers may write private data to stderr.
                Err(Error::other(format!(
                    "git {name} failed: {}",
                    output.status
                )))
            }
        }
    }

    // A larger commit can absorb a whole lane. Match both blob IDs, modes and
    // paths against one commit; never combine evidence from different commits.
    fn evidence(&self, head: &str, target: &str) -> io::Result<(&'static str, Option<String>)> {
        let Some(bytes) = self.query(&["merge-base", head, target])? else {
            return Ok(("unverified", None));
        };
        let base = str::from_utf8(&bytes).map_err(Error::other)?.trim_end();
        if !hash(base) {
            return Err(Error::other("invalid merge base"));
        }
        if base == head {
            return Ok(("ancestor", Some(head.into())));
        }
        let raw = [
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "-r",
            "-z",
        ];
        let changes = self.get(&[&["diff"][..], &raw, &[base, head]].concat())?;
        if changes.is_empty() {
            return Ok(("unverified", None));
        }
        let range = format!("{base}..{target}");
        let log = self.get(
            &[
                &["log", "--no-merges", "-512", "--format=%x00%H"][..],
                &raw,
                &[&range],
            ]
            .concat(),
        )?;
        let pairs = |s: &str| -> io::Result<_> {
            let mut fields = s.split_terminator('\0');
            let mut entries = HashSet::new();
            while let Some(raw) = fields.next() {
                let path = fields
                    .next()
                    .ok_or_else(|| Error::other("incomplete Git delta"))?;
                entries.insert((raw.to_owned(), path.to_owned()));
            }
            Ok(entries)
        };
        let wanted = pairs(&changes)?;
        for block in log.trim_start_matches('\0').split("\0\0") {
            let Some((id, delta)) = block.split_once("\0\n") else {
                continue;
            };
            if !hash(id) {
                continue;
            }
            let actual = pairs(delta)?;
            if wanted.is_subset(&actual) {
                return Ok((
                    if wanted == actual {
                        "squash"
                    } else {
                        "combined"
                    },
                    Some(id.into()),
                ));
            }
        }
        Ok(("unverified", None))
    }

    fn output(&self, path: &Path) -> io::Result<bool> {
        let Some(parent) = path.parent() else {
            return Ok(false);
        };
        let (manifest, locks): (_, &[&str]) = if path.ends_with("node_modules") {
            (
                "package.json",
                &[
                    "pnpm-lock.yaml",
                    "package-lock.json",
                    "bun.lock",
                    "bun.lockb",
                    "yarn.lock",
                ],
            )
        } else if path.ends_with("target") {
            ("Cargo.toml", &["Cargo.lock"])
        } else {
            return Ok(false);
        };
        let full = self.repo.join(path.components().as_path());
        if !full.is_dir() || !real(&full)? {
            return Ok(false);
        }
        let tracked = |name: &str| -> io::Result<bool> {
            let file = parent.join(name);
            let full = self.repo.join(&file);
            match fs::symlink_metadata(full) {
                Ok(info) if info.is_file() && !linked(&info) => (),
                Ok(_) => return Ok(false),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e),
            }
            let name = file
                .to_str()
                .ok_or_else(|| Error::other("invalid manifest path"))?;
            Ok(self
                .query(&[
                    "--literal-pathspecs",
                    "ls-files",
                    "--error-unmatch",
                    "--",
                    name,
                ])
                .map_err(|e| {
                    Error::new(e.kind(), format!("{e} while checking {name} in the index"))
                })?
                .is_some())
        };
        if !tracked(manifest)? {
            return Ok(false);
        }
        let mut locked = false;
        for lock in locks {
            if tracked(lock)? {
                locked = true;
                break;
            }
        }
        if !locked {
            return Ok(false);
        }
        if path.ends_with("target") {
            let tag = full.join("CACHEDIR.TAG");
            let mut prefix = [0; 43];
            if !fs::symlink_metadata(&tag).is_ok_and(|s| s.is_file() && !linked(&s))
                || File::open(tag)?.read_exact(&mut prefix).is_err()
                || &prefix != b"Signature: 8a477f597d28d172789f06886806bc55"
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn assess(
        &self,
        row: &mut Row<'_>,
        remote: Option<&Remote<'_>>,
        open: &[PathBuf],
        idle: &impl Fn(&Path, &Path) -> io::Result<&'static str>,
    ) -> io::Result<&'static str> {
        let path = row.path;
        if !path.try_exists()?
            || !real(path)?
            || !owned(path)?
            || !fs::symlink_metadata(path.join(".git")).is_ok_and(|s| s.is_file() && !linked(&s))
        {
            return Ok("missing or non-canonical");
        }
        let git = Git {
            repo: path,
            ..*self
        };
        let meta = PathBuf::from(git.get(&["rev-parse", "--absolute-git-dir"])?);
        if meta.parent() != Some(&self.repo.join(".git/worktrees"))
            || git.get(&["rev-parse", "HEAD"])? != row.head
            || Path::new(&git.get(&["rev-parse", "--show-toplevel"])?) != path
        {
            return Ok("checkout changed");
        }
        if !row.branch.is_empty() {
            row.upstream = self.get(&["for-each-ref", "--format=%(upstream)", row.branch])?;
        }
        if open
            .iter()
            .any(|p| p.starts_with(path) || p.starts_with(&meta))
        {
            return Ok("active process or open file");
        }
        if git.unfinished()? || meta.join("BISECT_START").try_exists()? {
            return Ok("unfinished Git operation");
        }
        if !git
            .bytes(&[
                "-c",
                "core.fsmonitor=false",
                "status",
                "--porcelain",
                "--untracked-files=all",
                "--ignore-submodules=none",
            ])?
            .is_empty()
        {
            return Ok("dirty");
        }
        if git
            .bytes(&["ls-files", "-v", "-z"])?
            .split(|&c| c == 0)
            .any(|line| {
                line.first()
                    .is_some_and(|b| *b == b'S' || b.is_ascii_lowercase())
            })
        {
            return Ok("hidden index changes possible");
        }
        let ignored = git.get(&[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ])?;
        let mut other = false;
        for name in ignored.split_terminator('\0') {
            let relative = Path::new(name);
            if name.ends_with('/') && git.output(relative)? {
                row.outputs.push(relative.to_owned());
            } else {
                other = true;
            }
        }
        let Some(remote) = remote else {
            return Ok("remote history unavailable locally");
        };
        (row.landing, row.matching_commit) = self.evidence(row.head, remote.target)?;
        if other {
            return Ok("other ignored files");
        }
        if row.branch == remote.default
            || long_lived(row.branch)
            || row
                .branch
                .strip_prefix("refs/heads/")
                .is_some_and(|b| remote.heads.contains(b))
            || (!row.upstream.is_empty()
                && row.upstream
                    != remote
                        .default
                        .replacen("refs/heads/", "refs/remotes/origin/", 1))
        {
            return Ok("protected branch");
        }
        if row.landing == "unverified" || (row.branch.is_empty() && row.landing != "ancestor") {
            return Ok("unverified history");
        }
        idle(path, &meta)
    }
}

fn error(target: &Path, e: &Error) -> serde_json::Value {
    serde_json::json!({"target":target.to_string_lossy(),"result":e.to_string()})
}

#[cfg(all(test, unix))]
#[test]
fn worktree_report_handles_invalid_owner_names_without_panicking() {
    use std::os::unix::ffi::OsStrExt;
    let path = Path::new(std::ffi::OsStr::from_bytes(b"bad\xff"));
    let row = error(path, &Error::other("invalid path"));
    assert_eq!(row["target"], "bad\u{fffd}");
    assert_eq!(row["result"], "invalid path");
}

pub(super) fn scan(
    runner: &Runner,
    open: &[PathBuf],
    idle: impl Fn(&Path, &Path) -> io::Result<&'static str>,
) -> io::Result<String> {
    let mut rows = Vec::new();
    let mut errors = Vec::new();
    let root = runner.home.join("projects");
    let repos = owners(&root, 2, true, &mut |path, e| {
        errors.push(error(path, &e));
        Ok(())
    })
    .unwrap_or_else(|e| {
        errors.push(error(&root, &e));
        vec![]
    });
    let count = repos.len();
    for repo in repos {
        runner.active()?;
        let git = Git::at(runner, &repo);
        let mut scan = || -> io::Result<Vec<serde_json::Value>> {
            if git.excluded()? {
                return Ok(vec![]);
            }
            let inventory = git.get(&["worktree", "list", "--porcelain", "-z"])?;
            let trees = trees(&inventory)?;
            if trees.first().is_none_or(|t| t.path != repo) {
                return Err(Error::other("invalid worktree inventory"));
            }
            if trees.len() == 1 {
                return Ok(vec![]);
            }
            let refs = git.get(&["ls-remote", "--symref", "origin", "HEAD", "refs/heads/*"]);
            let remote = refs
                .as_deref()
                .map_err(|e| Error::other(e.to_string()))
                .and_then(Remote::parse);
            let history =
                remote.and_then(|r| Ok(git.query(&["cat-file", "-e", r.target])?.map(|_| r)));
            if let Err(e) = &history {
                errors.push(error(&repo, e));
            }
            let mut result = Vec::new();
            for tree in trees.iter().skip(1) {
                runner.active()?;
                let mut row = Row {
                    owner: &repo,
                    path: tree.path,
                    location: location(runner.home, tree.path),
                    head: tree.head,
                    branch: tree.branch,
                    upstream: String::new(),
                    landing: "unknown",
                    matching_commit: None,
                    outputs: Vec::new(),
                    status: "unknown",
                };
                row.status = if tree.locked {
                    "locked or missing"
                } else if row.location == "external" {
                    "outside inspection roots"
                } else if let Ok(remote) = &history {
                    git.assess(&mut row, remote.as_ref(), open, &idle)
                        .unwrap_or_else(|e| {
                            errors.push(error(tree.path, &e));
                            "inspection failed"
                        })
                } else {
                    "remote unavailable"
                };
                result.push(serde_json::to_value(row)?);
            }
            Ok(result)
        };
        match scan() {
            Ok(entries) => rows.extend(entries),
            Err(e) => errors.push(error(&repo, &e)),
        }
    }
    runner.active()?;
    let text = serde_json::to_string_pretty(
        &serde_json::json!({"owners": count, "worktrees": rows, "errors": errors}),
    )?;
    if !errors.is_empty() {
        println!("{text}");
        return Err(Error::other("incomplete worktree inspection"));
    }
    Ok(text)
}
