//! Standalone native release rehearsal. See PUBLISHED.md.
use std::{
    env, fs, io,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output},
};

// Independently recorded expectations. Never derive these from the pin under test.
const REVISION: &str = "f4d4f616e4d9f5ecb7758000803a73aa1db5f5f1";
const HELD: &str = "7b7100b64efa87a56edc392f366e6f915e9c5217";
const VERSION: &str = "14.50.4";
const REPOSITORY: &str = "https://github.com/altaywtf/dotfiles.git";

// v14.50.4 predates the switch to openssl on macOS.
const DIGEST: &[&str] = if cfg!(target_os = "macos") {
    &["shasum", "-a", "256"]
} else {
    &["sha256sum"]
};

fn subject() -> (&'static str, &'static str, &'static str) {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => (
            "Linux-x86_64",
            "eac2208fb8c711ca1e46c59931af627d427e45558c28b0217129608425720cab",
            "76cfc0868e4548a03ed42f4d9bd0c0db0e3058ba8da871a2038542265369eaec",
        ),
        ("linux", "aarch64") => (
            "Linux-aarch64",
            "f99e8a52058239f4c83a18806fd991449579cd2bf7872f3e860b4578b95f3bfb",
            "9a3396c67b2b1d6248a849d2862dc12d8398f7c348be78dc7389c573e3812270",
        ),
        ("macos", "aarch64") => (
            "Darwin-arm64",
            "5065328c72e059140ff777187b45d01dd9836617df26dfd88596668e904fdba8",
            "2bc78060cc0cb3c8467abdd48b91297cbed3ea117d470c9887046edf8cc11e2d",
        ),
        _ => panic!("expected Linux x64, Linux ARM64 or macOS ARM64"),
    }
}

struct Lab {
    home: PathBuf,
    origin: PathBuf,
    checkout: PathBuf,
    bin: PathBuf,
}

fn success(cmd: &mut Command) -> io::Result<String> {
    let out = cmd.output()?;
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).map_err(io::Error::other)
}

impl Lab {
    fn command(&self, dir: &Path, tool: &str) -> Command {
        let mut cmd = Command::new(tool);
        cmd.current_dir(dir)
            .env_clear()
            .env("HOME", &self.home)
            .env("MISE_DATA_DIR", self.home.join(".local/share/mise"))
            .env("MISE_CACHE_DIR", self.home.join(".cache/mise"))
            .env("PATH", &self.bin)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "file");
        cmd
    }

    fn git(&self, dir: &Path, args: &[&str]) -> io::Result<String> {
        Ok(success(self.command(dir, "git").args(args))?.trim().into())
    }

    fn unchanged(&self) -> io::Result<()> {
        for (name, sha) in [("main", REVISION), ("verified", HELD)] {
            assert_eq!(
                self.git(&self.origin, &["rev-parse", &format!("refs/heads/{name}")])?,
                sha,
                "{name} moved"
            );
        }
        assert_eq!(self.git(&self.checkout, &["rev-parse", "HEAD"])?, REVISION);
        assert_eq!(self.git(&self.checkout, &["status", "--porcelain"])?, "");
        assert!(!self.checkout.join("node_modules").try_exists()?);
        Ok(())
    }

    fn setup(&self, seed: &Path, mise: &Path) -> io::Result<()> {
        for dir in [&self.bin, &self.origin, &self.home, &self.checkout] {
            fs::create_dir(dir)?;
        }
        // Deliberately omit the build toolchain, Node and all shims.
        for name in [
            "awk", "curl", "dirname", "git", "mkdir", "mktemp", "mv", "od", "rm", "sh", DIGEST[0],
            "tr", "uname",
        ] {
            let system = ["/usr/bin", "/bin"]
                .into_iter()
                .map(|dir| Path::new(dir).join(name))
                .find(|path| path.is_file())
                .ok_or_else(|| io::Error::other(format!("missing system tool: {name}")))?;
            symlink(system, self.bin.join(name))?;
        }
        symlink(mise, self.bin.join("mise"))?;
        self.git(&self.origin, &["init", "--bare", "-b", "main"])?;
        self.git(
            &self.origin,
            &[
                "fetch",
                "--no-tags",
                "--depth=2",
                &format!("file://{}", seed.display()),
                &format!("{REVISION}:refs/heads/main"),
            ],
        )?;
        self.git(&self.origin, &["branch", "verified", HELD])?;
        self.git(&self.origin, &["tag", &format!("v{VERSION}"), REVISION])?;
        let url = format!("file://{}", self.origin.display());
        self.git(&self.checkout, &["clone", "--no-tags", &url, "."])?;
        self.git(
            &self.checkout,
            &["config", &format!("url.{url}.insteadOf"), REPOSITORY],
        )?;
        assert_eq!(
            self.git(&self.checkout, &["remote", "get-url", "origin"])?,
            url
        );
        assert_eq!(
            success(
                self.command(&self.checkout, "sh")
                    .arg("bootstrap/native/release.sh")
            )?
            .trim(),
            format!("v{VERSION}")
        );
        self.unchanged()
    }

    fn launch(&self, args: &[&str], disconnected: bool) -> io::Result<Output> {
        let mut cmd = self.command(&self.checkout, "sh");
        cmd.arg("bootstrap/native/launch.sh").args(args);
        if disconnected {
            cmd.env("HTTPS_PROXY", "http://127.0.0.1:1");
        }
        let out = cmd.output()?;
        self.unchanged()?;
        Ok(out)
    }

    fn rehearse(&self) -> io::Result<()> {
        let (platform, archive, binary) = subject();
        let pin = self.home.join(format!(
            ".cache/dotfiles/releases/{REVISION}/{platform}.pin"
        ));
        let expected = format!("{VERSION} {archive} {binary}\n");
        let failed = self.launch(&["prepare"], true)?;
        assert_eq!(failed.status.code(), Some(7), "{failed:?}");
        assert!(!pin.try_exists()?);
        assert_eq!(fs::read_dir(pin.parent().unwrap())?.count(), 0);
        println!("Failed pin download left no cached authorization");

        // Exercise mise's checksum check against the actual public archive.
        let wrong = "0".repeat(64);
        fs::write(&pin, expected.replace(archive, &wrong))?;
        let rejected = self.launch(&["prepare"], false)?;
        let error = String::from_utf8_lossy(&rejected.stderr);
        assert!(
            !rejected.status.success() && error.contains(&wrong) && error.contains(archive),
            "{error}"
        );
        println!("Rejected wrong archive SHA-256");
        fs::remove_file(&pin)?;

        let retry = self.launch(&["prepare"], false)?;
        assert!(retry.status.success(), "{retry:?}");
        assert_eq!(fs::read_to_string(&pin)?, expected);
        let installed = success(self.command(&self.checkout, "mise").args([
            "--no-config",
            "where",
            &format!("http:dotfiles-native@{VERSION}"),
        ]))?;
        let cli = Path::new(installed.trim()).join("dotfiles");
        assert!(cli.canonicalize()?.starts_with(&self.home));
        let check_binary = || -> io::Result<()> {
            let sum = success(
                self.command(&self.checkout, DIGEST[0])
                    .args(&DIGEST[1..])
                    .arg(&cli),
            )?;
            assert_eq!(sum.split_whitespace().next(), Some(binary));
            Ok(())
        };
        check_binary()?;

        // mise can repair a missing executable from its cached download.
        // Hide both while keeping the checkout's release authorization.
        for (dir, saved) in [
            (".local/share/mise", "saved-install"),
            (".cache/mise", "saved-cache"),
        ] {
            let path = self.home.join(dir);
            if path.try_exists()? {
                fs::rename(path, self.home.join(saved))?;
            }
        }
        assert!(!cli.try_exists()?);
        let lost = self.launch(&["prepare"], true)?;
        let error = String::from_utf8_lossy(&lost.stderr);
        assert!(
            !lost.status.success() && error.contains(&format!("dotfiles-{platform}.tar.gz")),
            "{lost:?}"
        );
        assert!(!cli.try_exists()?);
        assert_eq!(fs::read_to_string(&pin)?, expected);
        let repair = self.launch(&["prepare"], false)?;
        assert!(repair.status.success(), "{repair:?}");
        check_binary()?;
        assert_eq!(fs::read_to_string(&pin)?, expected);
        println!(
            "Failed archive download preserved pin; connected retry restored exact executable"
        );
        let plan = self.launch(&["plan", "apply", "base"], true)?;
        assert!(plan.status.success(), "{plan:?}");
        assert!(String::from_utf8_lossy(&plan.stdout).contains(r#""target":"base""#));
        if !plan.stderr.is_empty() {
            eprintln!("{}", String::from_utf8_lossy(&plan.stderr));
        }
        println!(
            "v{VERSION} {platform} main={REVISION} verified={HELD} binary={binary}: retry and cached plan passed"
        );
        Ok(())
    }
}

fn main() -> io::Result<()> {
    assert_ne!(
        success(Command::new("/usr/bin/id").env_clear().arg("-u"))?.trim(),
        "0"
    );
    let mut args = env::args_os().skip(1).map(PathBuf::from);
    let seed = args.next().expect("local seed repository").canonicalize()?;
    let mise = args.next().expect("mise executable").canonicalize()?;
    let root = args.next().expect("fresh directory");
    assert!(root.is_absolute() && args.next().is_none());
    fs::create_dir(&root)?;
    // macOS temporary paths can traverse /var -> /private/var.
    let root = root.canonicalize()?;
    let lab = Lab {
        home: root.join("home"),
        bin: root.join("bin"),
        origin: root.join("origin.git"),
        checkout: root.join("checkout"),
    };
    lab.setup(&seed, &mise)?;
    lab.rehearse()
}
