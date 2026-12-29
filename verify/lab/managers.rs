//! User managers only, for disposable GitHub-hosted runners.
use super::MAC;
use std::{
    env, fs,
    io::{self, Error, Write},
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
    time::Duration,
};
use wait_timeout::ChildExt;

fn require(ok: bool, reason: &str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(Error::other(reason))
    }
}
fn variable(key: &str) -> String {
    env::var(key).unwrap_or_default()
}
fn runtime() -> PathBuf {
    format!("/run/user/{}", rustix::process::getuid().as_raw()).into()
}

fn check_loaded(mac: bool, report: &str, args: &[String]) -> io::Result<()> {
    if mac {
        let mut lines = report.lines().map(str::trim);
        require(
            lines.any(|line| line == "arguments = {"),
            "missing arguments",
        )?;
        for arg in args {
            require(
                lines.next() == Some(arg),
                "launchd loaded different arguments",
            )?;
        }
        require(lines.next() == Some("}"), "unexpected launchd argument")
    } else {
        let argv = args.join(" ");
        require(
            report.matches("argv[]=").count() == 1 && report.contains(&format!("argv[]={argv} ;")),
            "systemd loaded different arguments",
        )
    }
}

#[test]
fn stale_loaded_jobs_are_rejected() {
    let old = ["/initial/dotfiles", "software-update", "--"].map(String::from);
    let new = ["/replacement/dotfiles", "software-update", "--"].map(String::from);
    for (mac, report) in [
        (
            true,
            "arguments = {\n /initial/dotfiles\n software-update\n --\n}",
        ),
        (
            false,
            "{ path=/initial/dotfiles ; argv[]=/initial/dotfiles software-update -- ; }",
        ),
    ] {
        check_loaded(mac, report, &old).unwrap();
        assert!(check_loaded(mac, report, &new).is_err());
        assert!(check_loaded(mac, report, &old[..2]).is_err());
    }
}

pub fn hosted() -> io::Result<PathBuf> {
    let uid = rustix::process::getuid();
    require(
        !uid.is_root() && uid == rustix::process::geteuid(),
        "requires unprivileged runner",
    )?;
    let (os, home, image) = if MAC {
        ("macOS", "/Users/runner", "macos")
    } else {
        ("Linux", "/home/runner", "ubuntu")
    };
    for (key, value) in [
        ("GITHUB_ACTIONS", "true"),
        ("CI", "true"),
        ("GITHUB_EVENT_NAME", "workflow_dispatch"),
        ("RUNNER_OS", os),
        ("LAB_RUNNER_ENVIRONMENT", "github-hosted"),
        ("LAB_DISPOSABLE", "installed-jobs-only"),
        ("HOME", home),
        ("USER", "runner"),
    ] {
        require(
            variable(key) == value,
            &format!("refusing hosted mode: {key}"),
        )?;
    }
    require(
        variable("ImageOS").to_ascii_lowercase().starts_with(image)
            && !variable("ImageVersion").is_empty(),
        "missing hosted runner image",
    )?;
    require(
        variable("GITHUB_RUN_ID")
            .parse::<u64>()
            .is_ok_and(|n| n > 0),
        "missing run id",
    )?;
    let account = Command::new("/usr/bin/id")
        .env_clear()
        .arg("-un")
        .output()?;
    require(
        account.status.success() && account.stdout == b"runner\n",
        "wrong runner account",
    )?;
    let temp = Path::new(home).join("work/_temp");
    require(
        Path::new(&variable("RUNNER_TEMP")) == temp
            && temp.canonicalize()? == temp
            && temp.metadata()?.uid() == uid.as_raw()
            && Path::new(home).metadata()?.uid() == uid.as_raw(),
        "unexpected runner directories",
    )?;
    if !MAC {
        let dir = runtime();
        let bus = dir.join("bus");
        require(
            dir.canonicalize()? == dir
                && dir.metadata()?.uid() == uid.as_raw()
                && bus.symlink_metadata()?.file_type().is_socket()
                && bus.metadata()?.uid() == uid.as_raw(),
            "requires existing runner user bus",
        )?;
    }
    Ok(temp)
}

pub struct Job {
    home: PathBuf,
    name: String,
    domain: String,
    files: Vec<PathBuf>,
    loaded: bool,
}

impl Job {
    pub fn new(home: &Path) -> io::Result<Self> {
        require(
            home.parent() == Some(hosted()?.as_path()),
            "outside runner temp",
        )?;
        let nonce = home.file_name().unwrap().to_str().unwrap();
        require(
            nonce.starts_with("job-lab-")
                && nonce
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "invalid nonce",
        )?;
        let job = Self {
            home: home.into(),
            name: format!("org.example.{nonce}"),
            domain: format!("gui/{}", rustix::process::getuid().as_raw()),
            files: vec![],
            loaded: false,
        };
        job.absent()?;
        Ok(job)
    }
    fn query(&self, args: &[&str]) -> io::Result<Output> {
        let mut cmd = Command::new(if MAC {
            "/bin/launchctl"
        } else {
            "/usr/bin/systemctl"
        });
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", variable("HOME"))
            .env("LC_ALL", "C");
        if !MAC {
            cmd.env("XDG_RUNTIME_DIR", runtime())
                .env(
                    "DBUS_SESSION_BUS_ADDRESS",
                    format!("unix:path={}/bus", runtime().display()),
                )
                .args(["--user", "--no-pager", "--no-ask-password"]);
        }
        let out = tempfile::tempfile()?;
        let err = tempfile::tempfile()?;
        let mut child = cmd
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(err.try_clone()?)
            .spawn()?;
        let Some(status) = child.wait_timeout(Duration::from_secs(20))? else {
            child.kill()?;
            child.wait()?;
            return Err(Error::other("manager timeout"));
        };
        fn read(mut f: fs::File) -> io::Result<Vec<u8>> {
            use io::{Read, Seek};
            f.rewind()?;
            let mut bytes = vec![];
            f.read_to_end(&mut bytes)?;
            Ok(bytes)
        }
        Ok(Output {
            status,
            stdout: read(out)?,
            stderr: read(err)?,
        })
    }
    fn run(&self, args: &[&str]) -> io::Result<String> {
        let out = self.query(args)?;
        require(
            out.status.success(),
            &format!("manager {args:?}: {}", String::from_utf8_lossy(&out.stderr)),
        )?;
        String::from_utf8(out.stdout).map_err(Error::other)
    }
    fn target(&self) -> String {
        if MAC {
            format!("{}/{}", self.domain, self.name)
        } else {
            format!("{}.service", self.name)
        }
    }
    pub fn absent(&self) -> io::Result<()> {
        if MAC {
            let out = self.query(&["print", &self.target()])?;
            require(
                !out.status.success()
                    && String::from_utf8_lossy(&out.stderr).contains("Could not find service"),
                "expected missing synthetic agent",
            )
        } else {
            for unit in [self.target(), format!("{}.timer", self.name)] {
                let out = self.query(&["show", "--property=LoadState", "--value", &unit])?;
                require(
                    out.stdout == b"not-found\n",
                    "expected missing synthetic unit",
                )?;
            }
            Ok(())
        }
    }
    fn write(&mut self, path: PathBuf, content: String) -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        self.files.push(path);
        file.write_all(content.as_bytes())
    }
    pub fn start(&mut self, args: &[String]) -> io::Result<()> {
        self.absent()?;
        let target = self.target();
        let home = self.home.display().to_string();
        if MAC {
            let plist = self.home.join(format!("{}.plist", self.name));
            let argv = args.join("</string><string>");
            let contents = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>Label</key><string>{}</string>
<key>ProgramArguments</key><array><string>{argv}</string></array>
<key>WorkingDirectory</key><string>{home}</string>
<key>EnvironmentVariables</key><dict><key>HOME</key><string>{home}</string><key>PATH</key><string>/usr/bin:/bin</string></dict>
</dict></plist>"#,
                self.name
            );
            self.write(plist.clone(), contents)?;
            self.run(&["bootstrap", &self.domain, plist.to_str().unwrap()])?;
            self.loaded = true;
            let print = self.run(&["print", &target])?;
            check_loaded(true, &print, args)?;
            self.run(&["kickstart", &target])?;
        } else {
            let dir = runtime().join("systemd/user");
            fs::create_dir_all(&dir)?;
            require(
                dir.canonicalize()? == dir
                    && dir.metadata()?.uid() == rustix::process::getuid().as_raw(),
                "unsafe runtime directory",
            )?;
            let timer = format!("{}.timer", self.name);
            let argv = args.join(" ");
            let contents = format!(
                "[Service]
Type=oneshot
WorkingDirectory={home}
Environment=HOME={home} PATH=/usr/bin:/bin
ExecStart={argv}
TimeoutStartSec=30s
"
            );
            self.write(dir.join(&target), contents)?;
            self.write(dir.join(&timer), "[Timer]\nOnActiveSec=1d\n".into())?;
            self.loaded = true;
            self.run(&["daemon-reload"])?;
            self.run(&["start", &timer])?;
            self.run(&["is-active", &timer])?;
            let loaded = self.run(&["show", "--property=ExecStart", "--value", &target])?;
            check_loaded(false, &loaded, args)?;
            self.run(&["start", &target])?;
        }
        Ok(())
    }
    pub fn stop(&mut self) -> io::Result<()> {
        if self.loaded {
            if MAC {
                self.run(&["bootout", &self.target()])?;
            } else {
                self.run(&["stop", &format!("{}.timer", self.name), &self.target()])?;
            }
            self.loaded = false;
        }
        while let Some(path) = self.files.last() {
            fs::remove_file(path)?;
            self.files.pop();
        }
        if !MAC {
            self.run(&["daemon-reload"])?;
        }
        self.absent()
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if (self.loaded || !self.files.is_empty())
            && let Err(e) = self.stop()
        {
            eprintln!("synthetic job cleanup failed: {e}");
        }
    }
}
