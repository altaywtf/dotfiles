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
const HISTORICAL_TAG: &str = "v14.50.4";
const REPOSITORY: &str = "https://github.com/altaywtf/dotfiles.git";

// v14.50.4 predates the switch to openssl on macOS.
const DIGEST: &[&str] = if cfg!(target_os = "macos") {
    &["shasum", "-a", "256"]
} else {
    &["sha256sum"]
};

fn historical_assets() -> (&'static str, &'static str, &'static str) {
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

enum Evidence<'a> {
    HistoricalBinary(&'a str),
    PublishedPin(&'a str),
}

struct Subject<'a> {
    revision: &'a str,
    tag: &'a str,
    held: &'a str,
    platform: &'static str,
    archive: &'a str,
    evidence: Evidence<'a>,
}

fn hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn stable_tag(tag: &str) -> bool {
    let Some(version) = tag.strip_prefix('v') else {
        return false;
    };
    version.split('.').count() == 3
        && version.split('.').all(|n| {
            !n.is_empty()
                && (n == "0" || !n.starts_with('0'))
                && n.bytes().all(|b| b.is_ascii_digit())
        })
}

fn subject(args: &[String]) -> io::Result<Subject<'_>> {
    let (platform, archive, binary) = historical_assets();
    match args {
        [] => Ok(Subject {
            revision: REVISION,
            tag: HISTORICAL_TAG,
            held: HELD,
            platform,
            archive,
            evidence: Evidence::HistoricalBinary(binary),
        }),
        [mode, revision, tag, held, pin, archive]
            if mode == "--candidate"
                && hex(revision, 40)
                && stable_tag(tag)
                && hex(held, 40)
                && revision != held
                && hex(pin, 64)
                && hex(archive, 64) =>
        {
            Ok(Subject {
                revision,
                tag,
                held,
                platform,
                archive,
                evidence: Evidence::PublishedPin(pin),
            })
        }
        _ => Err(io::Error::other(
            "expected --candidate SHA vMAJOR.MINOR.PATCH HELD_SHA PIN_SHA256 ARCHIVE_SHA256",
        )),
    }
}

struct Lab<'a> {
    subject: Subject<'a>,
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

impl Lab<'_> {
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
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ALLOW_PROTOCOL", "file");
        cmd
    }

    fn git(&self, dir: &Path, args: &[&str]) -> io::Result<String> {
        Ok(success(self.command(dir, "git").args(args))?.trim().into())
    }

    fn unchanged(&self) -> io::Result<()> {
        for (name, sha) in [
            ("main", self.subject.revision),
            ("verified", self.subject.held),
        ] {
            assert_eq!(
                self.git(&self.origin, &["rev-parse", &format!("refs/heads/{name}")])?,
                sha,
                "{name} moved"
            );
        }
        assert_eq!(
            self.git(&self.checkout, &["rev-parse", "HEAD"])?,
            self.subject.revision
        );
        assert_eq!(
            self.git(
                &self.origin,
                &["rev-parse", &format!("refs/tags/{}", self.subject.tag)]
            )?,
            self.subject.revision
        );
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
        let Subject {
            revision,
            held,
            tag,
            ..
        } = self.subject;
        let source = format!("file://{}", seed.display());
        match self.subject.evidence {
            Evidence::HistoricalBinary(_) => {
                // The historical seed may consist of only two untagged objects.
                self.git(
                    &self.origin,
                    &[
                        "fetch",
                        "--no-tags",
                        "--depth=2",
                        &source,
                        &format!("{revision}:refs/heads/main"),
                    ],
                )?;
                self.git(&self.origin, &["tag", tag, revision])?;
            }
            Evidence::PublishedPin(_) => {
                // Never manufacture the binding under test from the supplied SHA.
                let reference = format!("refs/tags/{tag}");
                self.git(
                    &self.origin,
                    &[
                        "fetch",
                        "--no-tags",
                        "--update-shallow",
                        &source,
                        &format!("{reference}:{reference}"),
                    ],
                )?;
                assert_eq!(
                    self.git(&self.origin, &["rev-parse", &reference])?,
                    revision,
                    "release tag does not identify the candidate"
                );
                self.git(&self.origin, &["branch", "main", revision])?;
            }
        }
        let lineage = self.git(&self.origin, &["rev-list", "--first-parent", revision])?;
        assert!(
            lineage.lines().skip(1).any(|sha| sha == held),
            "held tip is not a first-parent ancestor"
        );
        self.git(&self.origin, &["branch", "verified", held])?;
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
            tag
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

    fn digest(&self, path: &Path) -> io::Result<String> {
        let sum = success(
            self.command(&self.checkout, DIGEST[0])
                .args(&DIGEST[1..])
                .arg(path),
        )?;
        Ok(sum
            .split_whitespace()
            .next()
            .ok_or_else(|| io::Error::other("missing digest"))?
            .to_owned())
    }

    fn rehearse(&self) -> io::Result<()> {
        let Subject {
            platform,
            revision,
            tag,
            held,
            archive,
            ..
        } = self.subject;
        let version = &tag[1..];
        let pin = self.home.join(format!(
            ".cache/dotfiles/releases/{revision}/{platform}.pin"
        ));
        let failed = self.launch(&["prepare"], true)?;
        assert_eq!(failed.status.code(), Some(7), "{failed:?}");
        assert!(!pin.try_exists()?);
        assert_eq!(fs::read_dir(pin.parent().unwrap())?.count(), 0);
        println!("Failed pin download left no cached authorization");

        // Exercise mise's checksum check against the actual public archive.
        let wrong = "0".repeat(64);
        fs::write(&pin, format!("{version} {wrong} {wrong}\n"))?;
        let rejected = self.launch(&["prepare"], false)?;
        let error = String::from_utf8_lossy(&rejected.stderr);
        assert!(
            !rejected.status.success() && error.contains(&wrong) && error.contains(archive),
            "archive checksum control did not report the inspected digest: {error}"
        );
        println!("Rejected wrong archive SHA-256");
        fs::remove_file(&pin)?;

        let retry = self.launch(&["prepare"], false)?;
        assert!(retry.status.success(), "{retry:?}");
        // prepare never executes the CLI. Authenticate the pin before using its
        // executable digest as the independent check of the installed bytes.
        let expected = fs::read_to_string(&pin)?;
        let pin_digest = self.digest(&pin)?;
        let binary = match self.subject.evidence {
            Evidence::HistoricalBinary(known) => known,
            Evidence::PublishedPin(hash) => {
                assert_eq!(pin_digest, hash, "published pin digest mismatch");
                expected.split_whitespace().last().unwrap_or_default()
            }
        };
        assert!(hex(binary, 64));
        assert_eq!(
            expected,
            format!("{version} {archive} {binary}\n"),
            "unexpected published pin"
        );
        let installed = success(self.command(&self.checkout, "mise").args([
            "--no-config",
            "where",
            &format!("http:dotfiles-native@{version}"),
        ]))?;
        let cli = Path::new(installed.trim()).join("dotfiles");
        let check_binary = || -> io::Result<()> {
            assert!(
                cli.symlink_metadata()?.is_file() && cli.canonicalize()?.starts_with(&self.home)
            );
            assert_eq!(
                self.digest(&cli)?,
                binary,
                "installed executable digest mismatch"
            );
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
            "{tag} {platform} main={revision} verified={held} pin={pin_digest} archive={archive} binary={binary}: retry and cached plan passed"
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
    assert!(root.is_absolute());
    let options = args
        .map(|arg| {
            arg.into_os_string()
                .into_string()
                .map_err(|_| io::Error::other("invalid candidate argument"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let subject = subject(&options)?;
    fs::create_dir(&root)?;
    // macOS temporary paths can traverse /var -> /private/var.
    let root = root.canonicalize()?;
    let lab = Lab {
        subject,
        home: root.join("home"),
        bin: root.join("bin"),
        origin: root.join("origin.git"),
        checkout: root.join("checkout"),
    };
    lab.setup(&seed, &mise)?;
    lab.rehearse()
}

#[test]
fn candidate_requires_complete_canonical_inputs() {
    let args = [
        "--candidate",
        REVISION,
        HISTORICAL_TAG,
        HELD,
        &"a".repeat(64),
        &"b".repeat(64),
    ]
    .map(String::from);
    assert!(matches!(
        subject(&[]).unwrap().evidence,
        Evidence::HistoricalBinary(_)
    ));
    assert!(matches!(
        subject(&args).unwrap().evidence,
        Evidence::PublishedPin(_)
    ));
    for count in 1..args.len() {
        assert!(subject(&args[..count]).is_err());
    }
    for (index, value) in [
        (0, "--other"),
        (1, "main"),
        (2, "14.50.4"),
        (2, "v01.1.0"),
        (2, "v1.2.3-rc.1"),
        (2, "v1.2.3/other"),
        (3, REVISION),
        (3, "verified"),
        (4, REVISION),
        (5, &"X".repeat(64)),
    ] {
        let mut bad = args.clone();
        bad[index] = value.into();
        assert!(subject(&bad).is_err(), "accepted {bad:?}");
    }
}
