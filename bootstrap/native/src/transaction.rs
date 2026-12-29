use super::{Selection, State, checked, inspect, plan::Request};
use rustix::process::{Pid, test_kill_process};
use rustix::time::{ClockId, clock_gettime};
use serde::{Deserialize, Serialize};
use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::NamedTempFile;

pub mod catalog;
mod cleanup;
pub(super) mod converge;
mod fragments;
mod install;
mod probes;
pub(super) use install::profile_command;
mod managed;
mod runtimes;
mod services;
pub(super) mod sync;
pub(super) use managed::files;
pub(super) use runtimes::runtimes;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Owner {
    pid: i32,
    boot_time: f64,
}

fn boot_time() -> f64 {
    #[cfg(target_os = "linux")]
    let clock = ClockId::Boottime;
    #[cfg(not(target_os = "linux"))]
    let clock = ClockId::Monotonic;
    let now = clock_gettime(ClockId::Realtime);
    let uptime = clock_gettime(clock);
    (now.tv_sec - uptime.tv_sec) as f64 * 1000.0
}

fn stale(path: &Path) -> io::Result<bool> {
    if !checked(path, false)? {
        return Ok(false);
    }
    let owner: Owner = serde_json::from_slice(&fs::read(path)?)?;
    if owner.pid <= 0 {
        return Err(io::Error::other("invalid lock owner"));
    }
    let pid = Pid::from_raw(owner.pid).ok_or_else(|| io::Error::other("invalid pid"))?;
    Ok(owner.boot_time < boot_time() - 300_000.0
        || test_kill_process(pid) == Err(rustix::io::Errno::SRCH))
}

fn reclaim(path: &Path, before_claim: &mut impl FnMut()) -> io::Result<bool> {
    let owner = path.join("owner.json");
    if !checked(path, true)? || !stale(&owner)? {
        return Ok(false);
    }
    let claimed = path.join(format!("owner.json.reclaim.{}", std::process::id()));
    eprintln!("reclaiming stale lock: {}", path.display());
    before_claim();
    fs::rename(&owner, &claimed)?;
    let result = stale(&claimed);
    if !matches!(result, Ok(true)) {
        fs::hard_link(&claimed, &owner)?;
    }
    fs::remove_file(claimed)?;
    result
}

pub(super) fn store(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(dir.join(name))?;
    File::open(dir)?.sync_all()
}

pub(crate) struct Lock {
    path: PathBuf,
    owner: Vec<u8>,
}

impl Lock {
    pub(crate) fn acquire(home: &Path, wait: Duration) -> io::Result<Self> {
        Self::at(Self::profile_path(home)?, wait, std::thread::sleep)
    }

    fn profile_path(home: &Path) -> io::Result<PathBuf> {
        if !home.is_absolute() {
            return Err(io::Error::other("absolute HOME required"));
        }
        Ok(home.join(".dotfiles-profile.lock"))
    }

    pub(crate) fn at(
        path: PathBuf,
        wait: Duration,
        sleep: impl FnMut(Duration),
    ) -> io::Result<Self> {
        let start = Instant::now();
        Self::at_with(path, wait, sleep, || start.elapsed(), || {})
    }

    fn at_with(
        path: PathBuf,
        wait: Duration,
        mut sleep: impl FnMut(Duration),
        elapsed: impl Fn() -> Duration,
        mut before_claim: impl FnMut(),
    ) -> io::Result<Self> {
        let mut delay = Duration::from_secs(5);
        loop {
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => break,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
            match reclaim(&path, &mut before_claim) {
                Ok(true) => break,
                Ok(false) => (),
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
            let remaining = wait.saturating_sub(elapsed());
            if remaining.is_zero() {
                return Err(io::Error::other(
                    if path.ends_with("dotfiles-converge.lock") {
                        "checkout update lock is held"
                    } else if path.ends_with("sync.lock") {
                        "agent sync lock is held"
                    } else {
                        "profile lock is held"
                    },
                ));
            }
            sleep(delay.min(remaining));
            delay = (delay * 2).min(Duration::from_secs(60));
        }
        let owner = serde_json::to_vec(&Owner {
            pid: std::process::id() as i32,
            boot_time: boot_time(),
        })?;
        let lock = Self { path, owner };
        if let Err(error) = store(&lock.path, "owner.json", &lock.owner) {
            let _ = fs::remove_dir(&lock.path);
            return Err(error);
        }
        Ok(lock)
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let path = self.path.join("owner.json");
        if checked(&self.path, true).is_ok_and(|present| present)
            && fs::read(&path).is_ok_and(|bytes| bytes == self.owner)
            && let Err(error) = fs::remove_dir_all(&self.path)
        {
            eprintln!("cannot release profile lock: {error}");
        }
    }
}

pub struct Transaction {
    lock: Lock,
    home: PathBuf,
    expected: State,
    target: Selection,
    source: Option<String>,
    renderer: PathBuf,
}

impl Transaction {
    pub(crate) fn maintenance(home: &Path) -> Result<Self, (u8, String)> {
        let start = Instant::now();
        Self::maintenance_with_wait(home, std::thread::sleep, || start.elapsed())
    }

    fn maintenance_with_wait(
        home: &Path,
        mut sleep: impl FnMut(Duration),
        elapsed: impl Fn() -> Duration,
    ) -> Result<Self, (u8, String)> {
        let conflict = |e: io::Error| (3, e.to_string());
        let mut announced = false;
        let lock = Lock::at_with(
            Lock::profile_path(home).map_err(conflict)?,
            Duration::from_secs(900),
            |delay| {
                if !announced {
                    eprintln!(
                        "Profile lock is held; waiting up to 15 minutes for the current writer"
                    );
                    announced = true;
                }
                sleep(delay);
            },
            elapsed,
            || {},
        )
        .map_err(conflict)?;
        let expected = inspect(home).map_err(conflict)?;
        let target = Request::parse(&["plan", "maintain"].map(String::from))?
            .decide(expected)?
            .target;
        Ok(Self {
            lock,
            home: home.into(),
            expected,
            target,
            source: None,
            renderer: "chezmoi".into(),
        })
    }

    pub fn begin(home: &Path, args: &[String]) -> io::Result<Self> {
        let request = Request::parse(args).map_err(|(_, message)| io::Error::other(message))?;
        if !request.writing() {
            return Err(io::Error::other("expected apply or maintain"));
        }
        if args[1] == "maintain" {
            return Self::maintenance(home).map_err(|(_, message)| io::Error::other(message));
        }
        let lock = Lock::acquire(home, Duration::ZERO)?;
        let mut expected = inspect(home)?;
        let source = request.source.clone();
        let plan = request
            .decide(expected)
            .map_err(|(_, message)| io::Error::other(message))?;
        if let Some(change) = plan.change
            && expected.pending.is_none()
        {
            store(
                &home.join(".config/dotfiles"),
                "profile.pending",
                &serde_json::to_vec(&change)?,
            )?;
            expected.pending = Some(change);
        }
        Ok(Self {
            lock,
            home: home.into(),
            expected,
            target: plan.target,
            source,
            renderer: "chezmoi".into(),
        })
    }

    pub fn target(&self) -> Selection {
        self.target
    }

    fn check(&self) -> io::Result<()> {
        if !checked(&self.lock.path, true)?
            || fs::read(self.lock.path.join("owner.json"))? != self.lock.owner
            || inspect(&self.home)? != self.expected
        {
            return Err(io::Error::other("profile changed during installation"));
        }
        Ok(())
    }

    pub fn select_initial(&mut self) -> io::Result<()> {
        if self.expected.recorded.is_none() {
            self.publish()?;
        }
        Ok(())
    }

    pub fn delegate(&self, step: &str) -> io::Result<String> {
        self.check()?;
        if self.expected.recorded.is_none()
            || !(step == "apply" || (step == "sync" && self.expected.recorded == Some(self.target)))
        {
            return Err(io::Error::other("invalid profile delegation"));
        }
        let nonce = tempfile::Builder::new()
            .rand_bytes(32)
            .tempfile_in(&self.lock.path)?;
        let id = nonce
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        store(
            &self.lock.path,
            "step",
            format!("{id}:{step}:{}", self.target.name()).as_bytes(),
        )?;
        Ok(id)
    }

    pub fn publish(&mut self) -> io::Result<()> {
        self.check()?;
        if self.expected.recorded != Some(self.target) {
            let dir = self.home.join(".config/dotfiles");
            DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
            self.check()?;
            store(
                &dir,
                "profile",
                format!("{}\n", self.target.name()).as_bytes(),
            )?;
            self.expected.recorded = Some(self.target);
        }
        Ok(())
    }

    pub fn finish(self) -> io::Result<()> {
        self.check()?;
        if self.expected.recorded != Some(self.target) {
            return Err(io::Error::other("profile not published"));
        }
        if self.expected.pending.is_some() {
            let dir = self.home.join(".config/dotfiles");
            fs::remove_file(dir.join("profile.pending"))?;
            File::open(dir)?.sync_all()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn abandoned_lock(home: &Path) -> io::Result<PathBuf> {
        let lock = Lock::profile_path(home)?;
        DirBuilder::new().mode(0o700).create(&lock)?;
        store(&lock, "owner.json", br#"{"pid":1,"bootTime":0}"#)?;
        Ok(lock)
    }

    #[test]
    fn maintenance_exhausts_the_wait_budget_without_stealing_the_lock() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let lock = Lock::profile_path(home)?;
        DirBuilder::new().mode(0o700).create(&lock)?;
        let elapsed = Cell::new(Duration::ZERO);
        let result = Transaction::maintenance_with_wait(
            home,
            |delay| {
                assert!(!delay.is_zero() && delay <= Duration::from_secs(60));
                elapsed.set(elapsed.get() + delay);
                assert!(elapsed.get() <= Duration::from_secs(900));
            },
            || elapsed.get(),
        );
        assert_eq!(result.err().unwrap(), (3, "profile lock is held".into()));
        assert_eq!(elapsed.get(), Duration::from_secs(900));
        assert_eq!(fs::read_dir(lock)?.count(), 0);
        Ok(())
    }

    #[test]
    fn maintenance_announces_the_wait_budget_once() -> io::Result<()> {
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "transaction::tests::maintenance_exhausts_the_wait_budget_without_stealing_the_lock",
                "--nocapture",
            ])
            .output()?;
        assert!(output.status.success(), "{output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            error.matches("waiting up to 15 minutes").count(),
            1,
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn slower_reclaimer_restores_the_winning_owner() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let lock = abandoned_lock(home)?;
        let acquire = || Lock::acquire(home, Duration::ZERO);
        let mut winner = None;
        let result = Lock::at_with(
            lock.clone(),
            Duration::ZERO,
            |_| panic!("unexpected wait"),
            || Duration::ZERO,
            || {
                assert!(winner.is_none());
                winner = Some(acquire().unwrap());
            },
        );
        assert_eq!(result.err().unwrap().to_string(), "profile lock is held");
        let winner = winner.unwrap();
        assert_eq!(fs::read(lock.join("owner.json"))?, winner.owner);
        assert_eq!(fs::read_dir(&lock)?.count(), 1);
        drop(winner);
        assert!(!lock.exists());
        drop(acquire()?);
        assert!(!lock.exists());
        Ok(())
    }

    #[test]
    fn vanished_owner_during_reclaim_forces_a_retry() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let lock = abandoned_lock(tmp.path())?;
        let mut waits = Vec::new();
        let held = Lock::at_with(
            lock.clone(),
            Duration::from_secs(60),
            |delay| {
                waits.push(delay);
                fs::remove_dir(&lock).unwrap();
            },
            || Duration::ZERO,
            || fs::remove_file(lock.join("owner.json")).unwrap(),
        )?;
        assert_eq!(waits, [Duration::from_secs(5)]);
        assert_eq!(fs::read(lock.join("owner.json"))?, held.owner);
        drop(held);
        assert!(!lock.exists());
        Ok(())
    }

    #[test]
    fn failed_recheck_restores_the_owner_and_propagates_the_error() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let lock = abandoned_lock(tmp.path())?;
        let owner = lock.join("owner.json");
        let invalid = br#"{"pid":-1,"bootTime":0}"#;
        let result = Lock::at_with(
            lock.clone(),
            Duration::from_secs(60),
            |_| panic!("must not retry invalid metadata"),
            || Duration::ZERO,
            || fs::write(&owner, invalid).unwrap(),
        );
        assert_eq!(result.err().unwrap().to_string(), "invalid lock owner");
        assert_eq!(fs::read(owner)?, invalid);
        assert_eq!(fs::read_dir(lock)?.count(), 1);
        Ok(())
    }

    #[test]
    fn maintenance_decides_after_a_live_switch_finishes() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join(".config/dotfiles");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("profile"), "base\n").unwrap();
        let mut switch = Some(
            Transaction::begin(
                home,
                &["plan", "apply", "base", "--personal", "--switch-profile"].map(String::from),
            )
            .unwrap(),
        );
        assert!(dir.join("profile.pending").exists());
        let tx = Transaction::maintenance_with_wait(
            home,
            |_| {
                let mut tx = switch.take().unwrap();
                tx.publish().unwrap();
                tx.finish().unwrap();
            },
            || Duration::ZERO,
        )
        .unwrap();
        assert_eq!(tx.target(), Selection::BasePersonal);
    }

    #[test]
    fn maintenance_backoff_stops_growing_at_one_minute() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let mut writer = Transaction::begin(home, &["plan", "apply", "base"].map(String::from))?;
        writer.select_initial()?;
        let mut writer = Some(writer);
        let mut waits = Vec::new();
        let next = Transaction::maintenance_with_wait(
            home,
            |delay| {
                waits.push(delay);
                assert!(waits.len() <= 6);
                if waits.len() == 6 {
                    drop(writer.take());
                }
            },
            || Duration::ZERO,
        )
        .unwrap();
        assert_eq!(waits, [5, 10, 20, 40, 60, 60].map(Duration::from_secs));
        drop(next);
        assert!(!home.join(".dotfiles-profile.lock").exists());
        Ok(())
    }

    #[test]
    fn maintenance_waits_while_another_process_reclaims_the_owner() {
        let home = tempfile::tempdir().unwrap();
        let lock = home.path().join(".dotfiles-profile.lock");
        DirBuilder::new().mode(0o700).create(&lock).unwrap();
        let moved = lock.join("owner.json.reclaim.1");
        fs::write(&moved, b"{}").unwrap();
        let mut waits = Vec::new();
        let _held = Lock::at(lock.clone(), Duration::from_secs(900), |delay| {
            waits.push(delay.as_secs());
            fs::remove_dir_all(&lock).unwrap();
        })
        .unwrap();
        assert_eq!(waits, [5]);
    }
}
