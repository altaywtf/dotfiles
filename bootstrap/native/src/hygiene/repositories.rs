use super::*;
use std::{collections::HashSet, os::unix::fs::MetadataExt, time::UNIX_EPOCH};

pub(super) fn discover(root: &Path, depth: u8) -> io::Result<Vec<PathBuf>> {
    if !root.try_exists()? || fs::symlink_metadata(root)?.is_symlink() {
        return Ok(vec![]);
    }
    let git = root.join(".git");
    if git.try_exists()? {
        return if fs::symlink_metadata(git)?.is_dir() {
            Ok(vec![root.canonicalize()?])
        } else {
            Ok(vec![])
        };
    }
    let mut repos = Vec::new();
    if depth > 0 {
        for item in fs::read_dir(root)? {
            let item = item?;
            if item.file_type()?.is_dir() && !item.file_name().as_encoded_bytes().starts_with(b".")
            {
                repos.extend(discover(&item.path(), depth - 1)?);
            }
        }
    }
    repos.sort();
    Ok(repos)
}

fn hash(s: &str) -> bool {
    matches!(s.len(), 40 | 64)
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn long_lived(branch: &str) -> bool {
    matches!(
        branch
            .strip_prefix("refs/heads/")
            .and_then(|s| s.split('/').next()),
        Some("main" | "master" | "develop" | "dev" | "production" | "staging" | "release")
    )
}

struct Tree<'a> {
    path: &'a Path,
    head: &'a str,
    branch: &'a str,
    locked: bool,
}

fn trees(text: &str) -> io::Result<Vec<Tree<'_>>> {
    text.split("\0\0")
        .filter(|s| !s.is_empty())
        .map(|block| {
            let field = |prefix: &str| {
                block
                    .split('\0')
                    .find_map(|s| s.strip_prefix(prefix))
                    .unwrap_or("")
            };
            let path = Path::new(field("worktree "));
            let head = field("HEAD ");
            let branch = field("branch ");
            let locked = block
                .split('\0')
                .any(|s| matches!(s.split(' ').next(), Some("locked" | "prunable")));
            if !path.is_absolute()
                || !hash(head)
                || (!branch.is_empty() && !branch.starts_with("refs/heads/"))
            {
                return Err(Error::other("invalid worktree inventory"));
            }
            Ok(Tree {
                path,
                head,
                branch,
                locked,
            })
        })
        .collect()
}

struct Git<'a> {
    runner: &'a Runner<'a>,
    repo: &'a Path,
    objects: Option<&'a Path>,
}

impl Git<'_> {
    fn run(&self, args: &[&str]) -> io::Result<Output> {
        let mut command = self.runner.command(self.repo, "git", args);
        if let Some(objects) = self.objects {
            command.env("GIT_OBJECT_DIRECTORY", objects);
        }
        self.runner
            .capture(command, Instant::now() + Duration::from_secs(60))
    }

    fn bytes(&self, args: &[&str]) -> io::Result<Vec<u8>> {
        match self.run(args) {
            Ok(reply) if reply.status.success() => Ok(reply.stdout),
            _ => Err(Error::other(format!(
                "git {} failed; retained local work",
                args[0]
            ))),
        }
    }

    fn get(&self, args: &[&str]) -> io::Result<String> {
        let mut bytes = self.bytes(args)?;
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        String::from_utf8(bytes).map_err(Error::other)
    }

    fn success(&self, args: &[&str]) -> bool {
        self.run(args).is_ok_and(|r| r.status.success())
    }

    fn unfinished(&self) -> io::Result<bool> {
        for name in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
            "index.lock",
        ] {
            if self
                .repo
                .join(self.get(&["rev-parse", "--git-path", name])?)
                .try_exists()?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn patches(&self, revisions: &[&str]) -> Vec<String> {
        let mut args = vec![
            "log",
            "-p",
            "--full-diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--format=%x00",
        ];
        args.extend_from_slice(revisions);
        let Ok(log) = self.get(&args) else {
            return vec![];
        };
        log.split('\0')
            .skip(1)
            .map(|patch| {
                patch
                    .split('\n')
                    .map(|line| {
                        if line.starts_with("index ") || line.starts_with("@@ ") {
                            ""
                        } else {
                            line
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
                    .trim()
                    .to_owned()
            })
            .collect()
    }

    fn landing(&self, head: &str, target: &str) -> io::Result<Option<Landing>> {
        if self.success(&["merge-base", "--is-ancestor", head, target]) {
            return Ok(Some(Landing::Merged));
        }
        let Ok(base) = self.get(&["merge-base", head, target]) else {
            return Ok(None);
        };
        if !hash(&base) {
            return Ok(None);
        }
        let source = self.get(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ])?;
        if !Path::new(&source).is_absolute() || source.contains(['\n', '\r']) {
            return Err(Error::other(
                "invalid Git object directory; retained local work",
            ));
        }
        let objects = tempfile::tempdir()?;
        fs::create_dir(objects.path().join("info"))?;
        fs::write(
            objects.path().join("info/alternates"),
            format!("{source}\n"),
        )?;
        let probe = Git {
            objects: Some(objects.path()),
            ..*self
        };
        let squash = probe.get(&[
            "commit-tree",
            &format!("{head}^{{tree}}"),
            "-p",
            &base,
            "-m",
            "squash probe",
        ])?;
        if !hash(&squash) || probe.get(&["cherry", target, &squash])? != format!("- {squash}") {
            return Ok(None);
        }
        let names = self.get(&["diff", "--name-only", "--no-renames", "-z", &base, head])?;
        let files: Vec<_> = names
            .split_terminator('\0')
            .map(|file| format!(":(top,literal){file}"))
            .collect();
        let range = format!("{base}..{target}");
        let mut revisions = vec![range.as_str(), "--"];
        revisions.extend(files.iter().map(String::as_str));
        let patches = probe.patches(&["-1", &squash]);
        Ok(patches
            .first()
            .filter(|patch| !patch.is_empty() && self.patches(&revisions).contains(patch))
            .map(|_| Landing::Squashed))
    }

    fn protected(&self, branch: &str, remote: &HashSet<&str>) -> io::Result<bool> {
        let Some(name) = branch.strip_prefix("refs/heads/") else {
            return Ok(true);
        };
        if long_lived(branch) || remote.contains(name) {
            return Ok(true);
        }
        let upstream = self.get(&["for-each-ref", "--format=%(upstream)", branch])?;
        Ok(match upstream.strip_prefix("refs/remotes/origin/") {
            Some(name) => remote.contains(name),
            None => !upstream.is_empty(),
        })
    }

    fn inspect(&self) -> io::Result<Inventory> {
        let home = self.runner.home;
        let probe = self.runner.execute(
            home,
            "lsof",
            &[
                "-w",
                "-n",
                "-P",
                "-a",
                "-u",
                &getuid().as_raw().to_string(),
                "-F0n",
            ],
            Instant::now() + Duration::from_secs(60),
        );
        let output = match probe {
            Ok(r) if r.code == Some(0) => r.stdout,
            _ => return Err(Error::other("lsof -w failed; retained local work")),
        };
        let paths: Vec<_> = output
            .split('\0')
            .filter_map(|s| s.trim_start_matches('\n').strip_prefix('n'))
            .map(Path::new)
            .filter(|p| p.is_absolute())
            .collect();
        if paths.is_empty() {
            return Err(Error::other(
                "process activity unavailable; retained local work",
            ));
        }
        let busy = |path: &Path| paths.iter().any(|p| p.starts_with(path));
        let inside = |path: &Path| {
            ROOTS.iter().any(|root| {
                let root = home.join(root);
                path != root && path.starts_with(root)
            })
        };
        if Path::new(&self.get(&["rev-parse", "--show-toplevel"])?) != self.repo.canonicalize()?
            || !fs::symlink_metadata(self.repo.join(".git"))?.is_dir()
        {
            return Err(Error::other("standalone owning checkout required"));
        }
        let mut result = Inventory::default();
        let policy = self.run(&["config", "--local", "--get", "dotfiles.hygiene"])?;
        match policy.status.code() {
            Some(0) if str::from_utf8(&policy.stdout).map_err(Error::other)?.trim() == "skip" => {
                result.kept.push(Entry::new(
                    self.repo,
                    "excluded by local dotfiles.hygiene=skip",
                ));
                return Ok(result);
            }
            Some(0 | 1) => (),
            _ => return Err(Error::other("local hygiene policy unavailable")),
        }
        let inventory = self.get(&["worktree", "list", "--porcelain", "-z"])?;
        let trees = trees(&inventory)?;
        if trees.first().is_none_or(|t| t.path != self.repo) {
            return Err(Error::other("invalid worktree inventory"));
        }
        let checked_out: HashSet<_> = trees.iter().map(|t| t.branch).collect();
        let refs = self.get(&[
            "for-each-ref",
            "--format=%(refname)%00%(objectname)",
            "refs/heads",
        ])?;
        let refs: Vec<_> = refs
            .lines()
            .filter_map(|line| line.split_once('\0'))
            .filter(|(branch, head)| {
                hash(head) && !checked_out.contains(branch) && !long_lived(branch)
            })
            .collect();
        if !trees
            .iter()
            .skip(1)
            .any(|tree| !long_lived(tree.branch) && !tree.locked && inside(tree.path))
            && (refs.is_empty() || busy(self.repo))
        {
            return Ok(result);
        }
        let remote = self.get(&["ls-remote", "--symref", "origin", "HEAD", "refs/heads/*"])?;
        let default = remote
            .lines()
            .find_map(|line| {
                line.strip_prefix("ref: refs/heads/")?
                    .strip_suffix("\tHEAD")
            })
            .filter(|s| !s.is_empty());
        let target = remote
            .lines()
            .find_map(|line| line.strip_suffix("\tHEAD").filter(|s| hash(s)));
        let (Some(default), Some(target)) = (default, target) else {
            return Err(Error::other("remote default branch unavailable"));
        };
        let default = format!("refs/heads/{default}");
        if !self.success(&["cat-file", "-e", &format!("{target}^{{commit}}")]) {
            result.kept.push(Entry::new(
                self.repo,
                "remote default history missing locally; retained for normal sync",
            ));
            return Ok(result);
        }
        let heads = remote
            .lines()
            .filter_map(|line| line.split_once("\trefs/heads/"))
            .filter(|(id, _)| hash(id))
            .map(|(_, name)| name)
            .collect();
        for tree in trees.iter().skip(1) {
            let path = tree.path;
            let git = Git {
                repo: path,
                ..*self
            };
            let reason = if path == self.repo || !inside(path) {
                "outside cleanup roots"
            } else if tree.locked {
                "locked or missing worktree"
            } else if !path.try_exists()? || path.canonicalize()?.as_os_str() != path.as_os_str() {
                "non-canonical worktree path"
            } else if tree.branch == default {
                "default branch"
            } else if !tree.branch.is_empty() && self.protected(tree.branch, &heads)? {
                "long-lived branch or existing upstream"
            } else if busy(path) {
                "active process or open file"
            } else if git.unfinished()? {
                "unfinished Git operation"
            } else if !git
                .get(&["status", "--porcelain", "--untracked-files=all"])?
                .is_empty()
            {
                "dirty worktree"
            } else if git
                .bytes(&[
                    "ls-files",
                    "--others",
                    "--ignored",
                    "--exclude-standard",
                    "--directory",
                    "-z",
                ])?
                .split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .any(|s| {
                    !str::from_utf8(s).is_ok_and(|name| {
                        name == "node_modules/" || name.ends_with("/node_modules/")
                    })
                })
            {
                "ignored local files retained"
            } else if let Some(landed) = self.landing(tree.head, target)? {
                result.eligible.push(Candidate {
                    tree: true,
                    path: path.into(),
                    branch: tree.branch.into(),
                    head: tree.head.into(),
                    landed,
                });
                continue;
            } else {
                "HEAD not in remote default"
            };
            result.kept.push(Entry::new(path, reason));
        }
        for (branch, head) in refs {
            if branch == default || self.protected(branch, &heads)? {
                continue;
            }
            if busy(self.repo) || self.unfinished()? {
                result
                    .kept
                    .push(Entry::new(branch, "owning checkout active"));
            } else if let Some(landed) = self.landing(head, target)? {
                result.eligible.push(Candidate {
                    tree: false,
                    path: self.repo.into(),
                    branch: branch.into(),
                    head: head.into(),
                    landed,
                });
            } else {
                result
                    .kept
                    .push(Entry::new(branch, "commits not in remote default"));
            }
        }
        Ok(result)
    }
}

#[derive(PartialEq)]
enum Landing {
    Merged,
    Squashed,
}

struct Candidate {
    tree: bool,
    path: PathBuf,
    branch: String,
    head: String,
    landed: Landing,
}

#[derive(Default)]
struct Inventory {
    eligible: Vec<Candidate>,
    kept: Vec<Entry>,
}

fn last_changed(root: &Path) -> io::Result<i64> {
    let mut pending = vec![root.to_owned()];
    let mut latest = 0;
    let mut visited = 0;
    while let Some(path) = pending.pop() {
        visited += 1;
        if visited > 100_000 {
            return Err(Error::other(
                "worktree activity inspection limit exceeded; retained local work",
            ));
        }
        let info = fs::symlink_metadata(&path)?;
        let created = info
            .created()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |t| t.as_millis() as i64);
        latest = latest
            .max(created)
            .max(info.mtime() * 1000 + info.mtime_nsec() / 1_000_000)
            .max(info.ctime() * 1000 + info.ctime_nsec() / 1_000_000);
        if info.is_dir() && (path == root || !path.ends_with("node_modules")) {
            for item in fs::read_dir(path)? {
                pending.push(item?.path());
            }
        }
    }
    Ok(latest)
}

#[test]
fn last_change_ignores_links_and_requires_a_readable_root() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("tree");
    fs::create_dir(&root)?;
    let outside = tmp.path().join("outside");
    let future = std::time::SystemTime::now() + Duration::from_secs(86400);
    File::create(&outside)?.set_modified(future)?;
    std::os::unix::fs::symlink(outside, root.join("link"))?;
    assert!(last_changed(&root)? < future.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64);
    assert_eq!(
        last_changed(&root.join("missing")).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    Ok(())
}

pub(super) fn clean(
    runner: &Runner,
    repo: &Path,
    previous: &Candidates,
    now: i64,
    apply: bool,
) -> io::Result<(Vec<Entry>, Candidates)> {
    let git = Git {
        runner,
        repo,
        objects: None,
    };
    let Inventory { eligible, mut kept } = git.inspect()?;
    if apply && !eligible.is_empty() {
        git.get(&["remote", "prune", "origin"])?;
    }
    let mut next = Candidates::new();
    for candidate in eligible {
        let Candidate {
            tree,
            path,
            branch,
            head,
            ..
        } = candidate;
        let kind = if tree { "worktree" } else { "branch" };
        let key = serde_json::to_string(&(repo, kind, &path, &branch))?;
        let since = previous
            .get(&key)
            .filter(|old| old.head == head && old.since <= now)
            .map_or(now, |old| old.since);
        let target = if tree {
            path.as_path()
        } else {
            Path::new(&branch)
        };
        next.insert(
            key.clone(),
            Observation {
                head: head.clone(),
                since,
            },
        );
        if now.saturating_sub(since) < INTERVAL || !apply {
            kept.push(Entry::new(
                target,
                if now.saturating_sub(since) < INTERVAL {
                    "eligible; three-day grace period"
                } else {
                    "would remove"
                },
            ));
            continue;
        }
        let Some(fresh) = git
            .inspect()?
            .eligible
            .into_iter()
            .find(|c| c.tree == tree && c.path == path && c.branch == branch && c.head == head)
        else {
            next.remove(&key);
            kept.push(Entry::new(path, "state changed; retained"));
            continue;
        };
        let squash = fresh.landed == Landing::Squashed;
        let removed = if tree {
            let dir = Git { repo: &path, ..git }.get(&["rev-parse", "--absolute-git-dir"])?;
            let changed = last_changed(&path)?.max(last_changed(Path::new(&dir))?);
            if now.saturating_sub(changed) < INTERVAL {
                next.insert(key, Observation { head, since: now });
                kept.push(Entry::new(
                    path,
                    "changed within three days; grace period restarted",
                ));
                continue;
            }
            git.success(&[
                "worktree",
                "remove",
                path.to_str()
                    .ok_or_else(|| Error::other("invalid worktree path"))?,
            ])
        } else {
            let name = branch
                .strip_prefix("refs/heads/")
                .ok_or_else(|| Error::other("invalid branch"))?;
            git.success(&["branch", if squash { "-D" } else { "-d" }, "--", name])
        };
        let message = if removed {
            next.remove(&key);
            if squash {
                format!("removed squash-merged {head}")
            } else {
                "removed".into()
            }
        } else if !tree && !squash && !git.success(&["merge-base", "--is-ancestor", &head, "HEAD"])
        {
            "local default branch is behind the remote; pull before removal".into()
        } else {
            "Git refused removal; retained".into()
        };
        kept.push(Entry::new(target, message));
    }
    Ok((kept, next))
}
