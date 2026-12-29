use super::Git;
use std::{
    collections::HashSet,
    fs,
    io::{self, Error},
    path::{Path, PathBuf},
};

pub(super) fn linked(info: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        info.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    info.is_symlink()
}

// Git for Windows uses drive paths rather than canonical verbatim paths.
pub(super) fn real(path: &Path) -> io::Result<bool> {
    #[cfg(windows)]
    {
        for component in path.ancestors() {
            if linked(&component.symlink_metadata()?) {
                return Ok(false);
            }
        }
        Ok(!path
            .components()
            .any(|c| c == std::path::Component::ParentDir))
    }
    #[cfg(not(windows))]
    Ok(path.canonicalize()?.as_os_str() == path.as_os_str())
}

pub(super) fn owners(
    root: &Path,
    depth: u8,
    include_hidden: bool,
    on_error: &mut impl FnMut(&Path, Error) -> io::Result<()>,
) -> io::Result<Vec<PathBuf>> {
    if !root.try_exists()? || linked(&fs::symlink_metadata(root)?) {
        return Ok(vec![]);
    }
    let git = root.join(".git");
    if git.try_exists()? {
        let info = fs::symlink_metadata(git)?;
        return if info.is_dir() && !linked(&info) {
            #[cfg(windows)]
            let root = root.to_owned();
            #[cfg(not(windows))]
            let root = root.canonicalize()?;
            Ok(vec![root])
        } else {
            Ok(vec![])
        };
    }
    let mut repos = Vec::new();
    if depth > 0 {
        for item in fs::read_dir(root)? {
            let item = match item {
                Ok(item) => item,
                Err(e) => {
                    on_error(root, e)?;
                    continue;
                }
            };
            if !include_hidden && item.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let path = item.path();
            let found = item.file_type().and_then(|kind| {
                if kind.is_dir() {
                    owners(&path, depth - 1, include_hidden, on_error)
                } else {
                    Ok(vec![])
                }
            });
            match found {
                Ok(found) => repos.extend(found),
                Err(e) => on_error(&path, e)?,
            }
        }
    }
    repos.sort();
    Ok(repos)
}

pub(super) fn hash(s: &str) -> bool {
    matches!(s.len(), 40 | 64)
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn long_lived(branch: &str) -> bool {
    matches!(
        branch
            .strip_prefix("refs/heads/")
            .and_then(|s| s.split('/').next()),
        Some("main" | "master" | "develop" | "dev" | "production" | "staging" | "release")
    )
}

pub(super) struct Tree<'a> {
    pub path: &'a Path,
    pub head: &'a str,
    pub branch: &'a str,
    pub locked: bool,
}

pub(super) fn trees(text: &str) -> io::Result<Vec<Tree<'_>>> {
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

pub(super) fn git_command<'a>(args: &[&'a str]) -> &'a str {
    match args {
        ["--literal-pathspecs", name, ..] | ["-c", _, name, ..] | [name, ..] => name,
        [] => "inspection",
    }
}

impl Git<'_> {
    pub(super) fn bytes(&self, args: &[&str]) -> io::Result<Vec<u8>> {
        let reply = self.run(args)?;
        if !reply.status.success() {
            return Err(Error::other(format!(
                "git {} failed; retained local work",
                git_command(args)
            )));
        }
        Ok(reply.stdout)
    }

    pub(super) fn get(&self, args: &[&str]) -> io::Result<String> {
        let mut bytes = self.bytes(args)?;
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        String::from_utf8(bytes).map_err(Error::other)
    }

    pub(super) fn unfinished(&self) -> io::Result<bool> {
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

    pub(super) fn excluded(&self) -> io::Result<bool> {
        if !real(self.repo)?
            || Path::new(&self.get(&["rev-parse", "--show-toplevel"])?) != self.repo
            || !fs::symlink_metadata(self.repo.join(".git"))?.is_dir()
        {
            return Err(Error::other("standalone owning checkout required"));
        }
        let policy = self.run(&["config", "--local", "--get", "dotfiles.hygiene"])?;
        match policy.status.code() {
            Some(0) => Ok(str::from_utf8(&policy.stdout).map_err(Error::other)?.trim() == "skip"),
            Some(1) => Ok(false),
            _ => Err(Error::other("local hygiene policy unavailable")),
        }
    }
}

pub(super) struct Remote<'a> {
    pub default: String,
    pub target: &'a str,
    pub heads: HashSet<&'a str>,
}

impl<'a> Remote<'a> {
    pub(super) fn parse(remote: &'a str) -> io::Result<Self> {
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
        let heads = remote
            .lines()
            .filter_map(|line| line.split_once("\trefs/heads/"))
            .filter(|(id, _)| hash(id))
            .map(|(_, name)| name)
            .collect();
        Ok(Self {
            default: format!("refs/heads/{default}"),
            target,
            heads,
        })
    }
}
