use std::env;
use std::fs::{self, Permissions};
use std::io::{self, Error};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const LOCAL: &str = "local login settings\n";
const PROFILE: &str = include_str!("../../chezmoi/dot_zprofile");
const PREVIOUS: &str = "# previous managed login settings\n";
pub const BASELINE: &str = "v17.0.1";
const RELEASE: &str = "https://github.com/altaywtf/dotfiles/releases/download";
const REVISION: &str = "dec1497e6072c5b361c857af86ba5892a02b189b";

fn require(ok: bool, message: &str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(Error::other(message))
    }
}

fn output(cmd: &mut Command, code: i32) -> io::Result<Output> {
    let out = cmd.output()?;
    if out.status.code() != Some(code) {
        return Err(Error::other(format!(
            "{:?} {:?}: expected {code}, got {}: {}",
            cmd.get_program(),
            cmd.get_args(),
            out.status,
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    Ok(out)
}

fn text(cmd: &mut Command) -> io::Result<String> {
    Ok(String::from_utf8(output(cmd, 0)?.stdout)
        .map_err(Error::other)?
        .trim()
        .into())
}

fn tool(name: &str) -> io::Result<PathBuf> {
    env::split_paths(&env::var_os("PATH").unwrap())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .ok_or_else(|| Error::other(format!("missing {name}")))?
        .canonicalize()
}

pub fn version(name: &str) -> &'static str {
    include_str!("../../chezmoi/.chezmoitemplates/mise.toml")
        .lines()
        .find_map(|line| {
            line.strip_prefix(&format!("{name} = \""))?
                .strip_suffix('"')
        })
        .unwrap()
}

fn digest(path: &Path) -> io::Result<String> {
    let mut cmd = if cfg!(target_os = "macos") {
        let mut cmd = Command::new("shasum");
        cmd.args(["-a", "256"]);
        cmd
    } else {
        Command::new("sha256sum")
    };
    let line = text(cmd.arg(path))?;
    let hash = line.split_whitespace().next().unwrap_or_default();
    require(
        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid SHA-256 output",
    )?;
    Ok(hash.into())
}

fn executable(path: &Path, contents: &str) -> io::Result<()> {
    fs::write(path, contents)?;
    fs::set_permissions(path, Permissions::from_mode(0o755))
}

struct Archive {
    path: PathBuf,
    hashes: String,
    entry: String,
    launch: String,
}

pub struct Lab {
    pub platform: &'static str,
    pub candidate_digest: String,
    pub download_us: u128,
    pub mise: String,
    pub node: &'static str,
    pub chezmoi: &'static str,
    release: Archive,
    candidate: Archive,
    config: String,
}

impl Lab {
    pub fn prepare(tmp: &Path) -> io::Result<Self> {
        let historical = |file: &str| {
            let spec = format!("{REVISION}:{file}");
            let out = output(Command::new("git").args(["show", &spec]), 0)?;
            String::from_utf8(out.stdout).map_err(Error::other)
        };
        let entry = historical("dotfiles")?;
        let launch = historical("bootstrap/native/launch.sh")?;
        // Check the immutable release archives before extraction or execution.
        let (platform, sha) = match (env::consts::OS, env::consts::ARCH) {
            ("linux", "x86_64") => (
                "Linux-x86_64",
                "f34278e080f3a9a9c6b4bb255f97e4b01b8e361f530cf1517181726c7fa5962a",
            ),
            ("linux", "aarch64") => (
                "Linux-aarch64",
                "7febdeea5a9274f8c27059f25f8a53a24c9452bd8a3e18645dc9679be7ee74c6",
            ),
            ("macos", "aarch64") => (
                "Darwin-arm64",
                "2e6a6d20bd4c16577bcb5647a71e29fd9b27294f326758ed112410e6ccd26795",
            ),
            _ => return Err(Error::other("unsupported platform")),
        };
        let file = format!("dotfiles-{platform}.tar.gz");
        let release = tmp.join(&file);
        let start = Instant::now();
        output(
            Command::new("curl")
                .env_clear()
                .args(["-qfsSL", "--proto", "=https", "--max-time", "60", "-o"])
                .arg(&release)
                .arg(format!("{RELEASE}/{BASELINE}/{file}")),
            0,
        )?;
        let download_us = start.elapsed().as_micros();
        require(digest(&release)? == sha, "release checksum mismatch")?;
        output(
            Command::new("tar")
                .current_dir(tmp)
                .args(["-xzf", &file, "dotfiles"]),
            0,
        )?;
        let candidate = tmp.join("candidate.tar.gz");
        let binary = Path::new("bootstrap/native/target/release/dotfiles");
        output(
            Command::new("tar")
                .env("COPYFILE_DISABLE", "1")
                .arg("-czf")
                .arg(&candidate)
                .arg("-C")
                .arg(binary.parent().unwrap())
                .arg("dotfiles"),
            0,
        )?;
        let candidate_digest = digest(binary)?;
        let release = Archive {
            path: release,
            hashes: format!("{sha} {}", digest(&tmp.join("dotfiles"))?),
            entry,
            launch,
        };
        let candidate = Archive {
            hashes: format!("{} {candidate_digest}", digest(&candidate)?),
            path: candidate,
            entry: include_str!("../../dotfiles").into(),
            launch: include_str!("../../bootstrap/native/launch.sh").into(),
        };

        // Both CLIs require a version probe at mise's profile Node path.
        // Archive the same native probe once for every install and repair.
        let node = version("node");
        let chezmoi = version("chezmoi");
        let runtime = tmp.join("node.tar");
        fs::create_dir_all(tmp.join("runtime/bin"))?;
        fs::copy(env::current_exe()?, tmp.join("runtime/bin/node"))?;
        output(
            Command::new("tar")
                .env("COPYFILE_DISABLE", "1")
                .current_dir(tmp)
                .args(["-cf", "node.tar", "runtime/bin/node"]),
            0,
        )?;
        let config = format!(
            r#"[tool_alias.node]
backend = "http:node[url=file://{},checksum=sha256:{}]"
[tools]
node = "{node}"
[tasks."dotfiles:runtime-packages"]
run = 'test "$MISE_ENV" = base && node --version >> "$HOME/runs"'
"#,
            runtime.display(),
            digest(&runtime)?
        );
        let mise = text(Command::new("mise").arg("--version"))?
            .split_whitespace()
            .next()
            .unwrap()
            .to_owned();
        Ok(Self {
            platform,
            release,
            candidate,
            candidate_digest,
            download_us,
            config,
            node,
            chezmoi,
            mise,
        })
    }

    pub fn measure(&self, root: &Path, candidate: bool, control: &str) -> io::Result<[u128; 4]> {
        let archive = if candidate {
            &self.candidate
        } else {
            &self.release
        };
        let install = Home::new(&root.join("install"), self)?;
        install.stage(&install.repo, archive, "0.2.0", PROFILE)?;
        let cold = install.invoke(&["apply", "base"], 0, false)?;
        let backup = install.check(PROFILE, 1)?;
        let plan = text(install.command("./dotfiles").args(["plan", "apply"]))?;
        require(
            plan == r#"{"target":"base","mise_env":"base"}"#,
            "wrong saved profile plan",
        )?;
        fs::rename(install.mirror("0.2.0"), install.home.join("offline"))?;
        let repeat = install.invoke(&["apply"], 0, control == "delay")?;
        if control == "lost-backup" {
            fs::rename(&backup, install.home.join("lost"))?;
        }
        require(
            install.check(PROFILE, 2)? == backup,
            "backup changed on repeat",
        )?;
        let node = install.home.join(format!(
            ".local/share/mise/installs/node/{}/bin/node",
            self.node
        ));
        fs::rename(&node, install.home.join("missing"))?;
        install.invoke(&["runtimes", "check"], 1, false)?;
        let repair = install.invoke(&["apply"], 0, false)?;
        require(
            install.check(PROFILE, 3)? == backup,
            "backup changed on repair",
        )?;
        require(
            digest(&node)? == digest(&install.home.join("missing"))?
                && text(install.command(&node).arg("--version"))? == format!("v{}", self.node),
            "wrong repaired runtime",
        )?;
        install.invoke(&["runtimes", "check"], 0, false)?;

        // As in verify/sandbox.sh, advance verified while the new archive
        // is unavailable, then retry through the already updated checkout.
        let update = Home::new(&root.join("update"), self)?;
        let origin = update.home.join("origin");
        update.stage(&origin, &self.release, "0.1.0", PREVIOUS)?;
        update.git(&origin, &["init", "-qb", "main"])?;
        update.commit(&origin, "previous")?;
        update.git(&update.home, &["clone", "-q", "origin", "checkout"])?;
        update.invoke(&["apply", "base"], 0, false)?;
        let saved = update.check(PREVIOUS, 1)?;
        update.stage(&origin, archive, "0.2.0", PROFILE)?;
        update.commit(&origin, "next")?;
        update.git(&origin, &["branch", "verified"])?;
        let next = update.git(&origin, &["rev-parse", "HEAD"])?;
        let offline = update.home.join("offline");
        let mirror = update.mirror("0.2.0");
        fs::rename(&mirror, &offline)?;
        let fail = update.invoke(&["converge"], 1, false)?;
        require(
            update.git(&update.repo, &["rev-parse", "HEAD"])? == next,
            "checkout did not advance",
        )?;
        require(
            update.check(PREVIOUS, 1)? == saved,
            "backup changed during failure",
        )?;
        fs::rename(&offline, &mirror)?;
        let retry = update.invoke(&["converge"], 0, false)?;
        require(
            update.check(PROFILE, 2)? == saved,
            "backup changed during retry",
        )?;
        fs::rename(&mirror, &offline)?;
        update.invoke(&["converge"], 0, false)?;
        require(
            update.check(PROFILE, 3)? == saved,
            "backup changed on cached update",
        )?;
        Ok([cold, repeat, repair, fail + retry])
    }
}

struct Home<'a> {
    home: PathBuf,
    repo: PathBuf,
    lab: &'a Lab,
}

impl<'a> Home<'a> {
    fn new(home: &Path, lab: &'a Lab) -> io::Result<Self> {
        let bin = home.join("bin");
        fs::create_dir_all(&bin)?;
        fs::write(home.join(".zprofile"), LOCAL)?;
        fs::set_permissions(home.join(".zprofile"), Permissions::from_mode(0o600))?;
        let cache = home
            .join(".local/share/mise/installs/chezmoi")
            .join(lab.chezmoi);
        fs::create_dir_all(&cache)?;
        symlink(tool("chezmoi")?, cache.join("chezmoi"))?;
        symlink(tool("mise")?, bin.join("mise"))?;
        for service in ["systemctl", "launchctl"] {
            symlink("/usr/bin/false", bin.join(service))?;
        }
        executable(
            &bin.join("brew"),
            "#!/bin/sh\ntest \"$1 $2\" = 'bundle check'\n",
        )?;
        // The app-server exchange used by bootstrap/native/tests/install.rs.
        executable(
            &bin.join("codex"),
            r#"#!/bin/sh
set -eu
test "$1" = app-server
read -r line
echo '{"id":0,"result":{}}'
read -r line
read -r line
echo '{"id":2,"result":{"layers":[]}}'
read -r line
echo '' > "$CODEX_HOME/config.toml"
echo '{"id":1,"result":{}}'
"#,
        )?;
        Ok(Self {
            home: home.into(),
            repo: home.join("checkout"),
            lab,
        })
    }

    fn mirror(&self, version: &str) -> PathBuf {
        self.home
            .join(format!("v{version}/dotfiles-{}.tar.gz", self.lab.platform))
    }

    fn stage(
        &self,
        repo: &Path,
        archive: &Archive,
        version: &str,
        profile: &str,
    ) -> io::Result<()> {
        for dir in [
            "bootstrap/native",
            "agents",
            "homebrew",
            "chezmoi/.chezmoitemplates",
            "chezmoi/private_dot_config/mise",
            "chezmoi/private_dot_claude",
        ] {
            fs::create_dir_all(repo.join(dir))?;
        }
        let mirror = self.mirror(version);
        fs::create_dir_all(mirror.parent().unwrap())?;
        fs::copy(&archive.path, mirror)?;
        let native = repo.join("bootstrap/native");
        fs::write(
            native.join(format!("{}.pin", self.lab.platform)),
            format!("{version} {}\n", archive.hashes),
        )?;
        let launch = &archive.launch;
        let base = launch
            .lines()
            .find(|line| line.starts_with("base=https://"))
            .ok_or_else(|| Error::other("missing mirror setting"))?;
        fs::write(
            native.join("launch.sh"),
            launch.replace(base, "base=file://$HOME"),
        )?;
        executable(&repo.join("dotfiles"), &archive.entry)?;
        fs::write(repo.join("mise.toml"), "")?;
        fs::write(repo.join("homebrew/Brewfile"), "")?;
        fs::write(
            repo.join("agents/layers.json"),
            r#"{"base":{},"workstation":{},"devbox":{},"personal":{}}"#,
        )?;
        fs::write(repo.join("chezmoi/private_dot_claude/settings.json"), "{}")?;
        fs::write(repo.join("chezmoi/dot_zprofile"), profile)?;
        fs::write(
            repo.join("chezmoi/.chezmoitemplates/mise.toml"),
            format!("[tools]\nchezmoi='{}'\n", self.lab.chezmoi),
        )?;
        fs::write(
            repo.join("chezmoi/private_dot_config/mise/config.toml"),
            &self.lab.config,
        )
    }

    fn command(&self, name: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = Command::new(name);
        cmd.current_dir(&self.repo)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", format!("{}/bin:/usr/bin:/bin", self.home.display()))
            .env("MISE_ENV", "wrong")
            .env("MISE_OFFLINE", "1")
            .env("DOTFILES_TEMPORARY_SOURCE", "1")
            .env("CODEX_HOME", self.home.join(".codex"));
        cmd
    }

    fn git(&self, dir: &Path, args: &[&str]) -> io::Result<String> {
        text(
            self.command("git")
                .current_dir(dir)
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=test@example.org",
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args),
        )
    }

    fn commit(&self, dir: &Path, message: &str) -> io::Result<()> {
        self.git(dir, &["add", "."])?;
        self.git(dir, &["commit", "-qm", message])?;
        Ok(())
    }

    fn invoke(&self, args: &[&str], code: i32, delay: bool) -> io::Result<u128> {
        let start = Instant::now();
        if delay {
            std::thread::sleep(Duration::from_secs(2));
        }
        let result = output(self.command("./dotfiles").args(args), code)?;
        let elapsed = start.elapsed().as_micros();
        if args == ["converge"] && code != 0 {
            require(
                String::from_utf8_lossy(&result.stderr)
                    .contains(&format!("dotfiles-{}.tar.gz", self.lab.platform)),
                "unexpected update failure",
            )?;
        }
        Ok(elapsed)
    }

    fn check(&self, profile: &str, runs: usize) -> io::Result<PathBuf> {
        let mut backups = vec![];
        for entry in fs::read_dir(&self.home)? {
            let file = entry?;
            if file
                .file_name()
                .as_encoded_bytes()
                .starts_with(b".zprofile.backup.")
            {
                backups.push(file.path());
            }
        }
        require(
            backups.len() == 1
                && backups[0].symlink_metadata()?.is_file()
                && fs::metadata(&backups[0])?.permissions().mode() & 0o777 == 0o600
                && fs::read_to_string(&backups[0])? == LOCAL,
            "lost or changed .zprofile backup",
        )?;
        for (file, expected) in [
            (".zprofile", profile),
            (".config/dotfiles/profile", "base\n"),
            (".config/mise/config.toml", self.lab.config.as_str()),
            (".claude/settings.json", "{}"),
            ("runs", &format!("v{}\n", self.lab.node).repeat(runs)),
        ] {
            require(
                fs::read_to_string(self.home.join(file))? == expected,
                &format!("unexpected {file}"),
            )?;
        }
        for file in [
            ".dotfiles-profile.lock",
            "checkout/.git/dotfiles-converge.lock",
            ".config/dotfiles/profile.pending",
        ] {
            require(
                !self.home.join(file).try_exists()?,
                "stale lock or pending profile",
            )?;
        }
        Ok(backups.pop().unwrap())
    }
}
