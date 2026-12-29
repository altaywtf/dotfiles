//! Offline rehearsal only: `rustc --edition 2024 --test verify/lab/promotion.rs -o ...`.
//! Git's local transaction can lock all three refs together. A hosted writer
//! must establish its own freeze and recheck authoritative evidence at handoff.
#![cfg(test)]

use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

const MAIN: &str = "refs/heads/main";
const VERIFIED: &str = "refs/heads/verified";
const TAG: &str = "refs/tags/v1.2.3";

// Synthetic observations stand in for separate release, checks and attestation
// reads. No GitHub client, external repository argument or network transport.
#[derive(Clone, Debug, PartialEq)]
struct Release {
    id: u64,
    tag: &'static str,
    revision: String,
    archives: [&'static str; 3],
}

#[derive(Clone)]
struct Certificate {
    held: String,
    release: Release,
    run: u64,
    attempt: u32,
}

#[derive(Clone)]
struct Observation {
    release: Release,
    immutable: bool,
    inspected: bool,
    checks_sha: String,
    checks_passed: bool,
    run: u64,
    attempt: u32,
    // One verified subject per platform, in the certificate's platform order.
    attested: [Result<&'static str, &'static str>; 3],
}

#[derive(Debug, PartialEq)]
enum Rejection {
    Release,
    Checks,
    Rerun,
    Attestation,
    Ancestry,
    RefChanged,
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Advanced,
    AlreadyCurrent,
}

struct Origin(PathBuf);

impl Drop for Origin {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Origin {
    fn invoke(&self, args: &[&str], input: &str) -> Output {
        let mut child = Command::new("/usr/bin/git")
            .env_clear()
            .env("HOME", &self.0)
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .current_dir(&self.0)
            .args([
                "--git-dir=.",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.org",
            ])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        let out = self.invoke(args, "");
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, message: &str, parents: &[&str]) -> String {
        let tree = self.git(&["mktree"]);
        let mut args = vec!["commit-tree", &tree, "-m", message];
        for parent in parents {
            args.extend(["-p", parent]);
        }
        self.git(&args)
    }

    fn fixture() -> (Self, Certificate, Observation) {
        let dir = Command::new("/usr/bin/mktemp")
            .env_clear()
            .arg("-d")
            .output()
            .unwrap();
        assert!(dir.status.success());
        let origin = Self(PathBuf::from(String::from_utf8(dir.stdout).unwrap().trim()));
        origin.git(&["init", "--bare", "-b", "main"]);
        let held = origin.commit("held", &[]);
        let intermediate = origin.commit("intermediate", &[&held]);
        let candidate = origin.commit("candidate", &[&intermediate]);
        for (name, oid) in [(MAIN, &candidate), (VERIFIED, &held), (TAG, &candidate)] {
            origin.git(&["update-ref", name, oid, ""]);
        }
        let release = Release {
            id: 123,
            tag: TAG,
            revision: candidate.clone(),
            archives: [
                "darwin-arm64-digest",
                "linux-arm64-digest",
                "linux-x64-digest",
            ],
        };
        let cert = Certificate {
            held,
            release: release.clone(),
            run: 71,
            attempt: 2,
        };
        let observed = Observation {
            immutable: true,
            inspected: true,
            checks_sha: candidate,
            checks_passed: true,
            run: 71,
            attempt: 2,
            attested: release.archives.map(Ok),
            release,
        };
        (origin, cert, observed)
    }

    fn refs(&self) -> String {
        self.git(&["for-each-ref", "--format=%(refname) %(objectname)"])
    }

    fn promote(
        &self,
        cert: &Certificate,
        now: &Observation,
        before_write: impl FnOnce(),
    ) -> Result<Outcome, Rejection> {
        if !now.immutable || !now.inspected || now.release != cert.release {
            return Err(Rejection::Release);
        }
        let candidate = &cert.release.revision;
        if !now.checks_passed || &now.checks_sha != candidate {
            return Err(Rejection::Checks);
        }
        if (now.run, now.attempt) != (cert.run, cert.attempt) {
            return Err(Rejection::Rerun);
        }
        if now.attested != cert.release.archives.map(Ok) {
            return Err(Rejection::Attestation);
        }
        // Bound the walk and fail closed if the held revision is out of range.
        let history = self.git(&["rev-list", "--first-parent", "--max-count=256", candidate]);
        if !history.lines().skip(1).any(|sha| sha == cert.held) {
            return Err(Rejection::Ancestry);
        }
        let current = self.git(&["for-each-ref", "--format=%(objectname)", VERIFIED]);
        let (outcome, operation) = if current == *candidate {
            (
                Outcome::AlreadyCurrent,
                format!("verify {VERIFIED} {candidate}"),
            )
        } else if current == cert.held {
            (
                Outcome::Advanced,
                format!("update {VERIFIED} {candidate} {}", cert.held),
            )
        } else {
            return Err(Rejection::RefChanged);
        };
        before_write();
        // Nonzero expected old OIDs prevent accidental branch creation. All
        // ref predicates are checked under the same locks, including on replay.
        let transaction = format!(
            "start\nverify {MAIN} {candidate}\nverify {} {candidate}\n{operation}\nprepare\ncommit\n",
            cert.release.tag
        );
        let result = self.invoke(&["update-ref", "--stdin"], &transaction);
        if !result.status.success() {
            return Err(Rejection::RefChanged);
        }
        Ok(outcome)
    }

    fn rejects(&self, cert: &Certificate, now: &Observation, reason: Rejection) {
        let before = self.refs();
        assert_eq!(self.promote(cert, now, || {}), Err(reason));
        assert_eq!(self.refs(), before);
    }
}

#[test]
fn fast_forward_and_repeat_still_require_fresh_evidence() {
    let (origin, cert, mut now) = Origin::fixture();
    let before = origin.refs();
    assert_eq!(origin.promote(&cert, &now, || {}), Ok(Outcome::Advanced));
    let after = origin.refs();
    assert_eq!(
        after,
        before.replace(
            &format!("{VERIFIED} {}", cert.held),
            &format!("{VERIFIED} {}", cert.release.revision)
        )
    );
    assert_eq!(
        origin.promote(&cert, &now, || {}),
        Ok(Outcome::AlreadyCurrent)
    );
    assert_eq!(origin.refs(), after);
    now.attempt += 1;
    origin.rejects(&cert, &now, Rejection::Rerun);
}

#[test]
fn missing_refs_are_never_created() {
    for name in [MAIN, VERIFIED, TAG] {
        let (origin, cert, now) = Origin::fixture();
        origin.git(&["update-ref", "-d", name]);
        origin.rejects(&cert, &now, Rejection::RefChanged);
    }
}

#[test]
fn mismatched_release_checks_and_attestations_block_promotion() {
    let (origin, cert, now) = Origin::fixture();
    let reject = |change: fn(&mut Observation), reason| {
        let mut changed = now.clone();
        change(&mut changed);
        origin.rejects(&cert, &changed, reason);
    };
    reject(|x| x.release.id += 1, Rejection::Release);
    reject(|x| x.release.tag = "refs/tags/v1.2.4", Rejection::Release);
    reject(|x| x.release.revision.clear(), Rejection::Release);
    reject(|x| x.release.archives.swap(1, 2), Rejection::Release);
    reject(|x| x.immutable = false, Rejection::Release);
    reject(|x| x.inspected = false, Rejection::Release);
    reject(|x| x.checks_passed = false, Rejection::Checks);
    let mut stale = now.clone();
    stale.checks_sha = cert.held.clone();
    origin.rejects(&cert, &stale, Rejection::Checks);
    reject(|x| x.run += 1, Rejection::Rerun);
    reject(|x| x.attempt += 1, Rejection::Rerun);
    reject(|x| x.attested[1] = Err("missing"), Rejection::Attestation);
    reject(
        |x| x.attested[0] = Err("verification failed"),
        Rejection::Attestation,
    );
    reject(|x| x.attested.swap(0, 2), Rejection::Attestation);
}

#[test]
fn second_parent_is_not_certified_lineage() {
    let (origin, mut cert, mut now) = Origin::fixture();
    let other = origin.commit("other", &[]);
    let merge = origin.commit("merge", &[&other, &cert.held]);
    for name in [MAIN, TAG] {
        origin.git(&["update-ref", name, &merge, &cert.release.revision]);
    }
    cert.release.revision.clone_from(&merge);
    now.release = cert.release.clone();
    now.checks_sha = merge;
    origin.rejects(&cert, &now, Rejection::Ancestry);
}

#[test]
fn movement_during_handoff_cannot_overwrite_another_writer() {
    for name in [MAIN, VERIFIED, TAG] {
        let (origin, cert, now) = Origin::fixture();
        let candidate = &cert.release.revision;
        let (old, next) = if name == VERIFIED {
            (&cert.held, origin.git(&["rev-parse", "main^"]))
        } else {
            (candidate, origin.commit("newer", &[candidate]))
        };
        let mut raced = String::new();
        let result = origin.promote(&cert, &now, || {
            origin.git(&["update-ref", name, &next, old]);
            raced = origin.refs();
        });
        assert_eq!(result, Err(Rejection::RefChanged));
        assert_eq!(origin.refs(), raced);
    }
}

#[test]
fn deletion_after_validation_cannot_recreate_verified() {
    let (origin, cert, now) = Origin::fixture();
    let mut after_deletion = String::new();
    let result = origin.promote(&cert, &now, || {
        origin.git(&["update-ref", "-d", VERIFIED, &cert.held]);
        after_deletion = origin.refs();
    });
    assert_eq!(result, Err(Rejection::RefChanged));
    assert_eq!(origin.refs(), after_deletion);
}

#[test]
fn stale_rerun_cannot_claim_success_after_main_advances() {
    let (origin, cert, now) = Origin::fixture();
    assert_eq!(origin.promote(&cert, &now, || {}), Ok(Outcome::Advanced));
    let next = origin.commit("new main", &[&cert.release.revision]);
    origin.git(&["update-ref", MAIN, &next, &cert.release.revision]);
    origin.rejects(&cert, &now, Rejection::RefChanged);
}
