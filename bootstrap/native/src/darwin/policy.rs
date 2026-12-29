use crate::{
    Selection,
    clients::{Reply, capture},
};
use std::{
    io::{self, Error},
    process::Command,
};

fn uid() -> u32 {
    rustix::process::getuid().as_raw()
}

pub(super) fn power(check: bool) -> io::Result<()> {
    configure_power(check, uid(), |cmd| capture(cmd, "power setup"))
}

fn configure_power(
    check: bool,
    user: u32,
    mut run: impl FnMut(&mut Command) -> io::Result<Reply>,
) -> io::Result<()> {
    let pmset = "/usr/bin/pmset";
    if !check {
        let mut cmd = if user == 0 {
            Command::new(pmset)
        } else {
            eprintln!("Updating plugged-in power settings requires sudo");
            let mut sudo = Command::new("/usr/bin/sudo");
            sudo.arg(pmset);
            sudo
        };
        let applied = run(cmd.args(["-c", "sleep", "0", "displaysleep", "0", "disksleep", "0"]))?;
        if applied.code != Some(0) {
            return Err(Error::other(format!(
                "pmset update failed: {}",
                applied.stderr.trim()
            )));
        }
    }
    let result = run(Command::new(pmset).args(["-g", "custom"]))?;
    if result.code != Some(0) {
        return Err(Error::other(format!(
            "pmset -g custom failed: {}",
            result.stderr.trim()
        )));
    }
    if !super::host::power(&result.stdout) {
        return Err(Error::other("Plugged-in power policy drift detected"));
    }
    Ok(())
}

type Result<T> = std::result::Result<T, (u8, String)>;

pub(crate) fn apply_photos(profile: Selection) -> Result<()> {
    photos(profile, uid(), false, |cmd| capture(cmd, "Photos analysis"))
}

pub(super) fn check_photos(profile: Selection) -> io::Result<()> {
    photos(profile, uid(), true, |cmd| capture(cmd, "Photos analysis"))
        .map_err(|(_, message)| Error::other(message))
}

fn photos(
    profile: Selection,
    user: u32,
    check: bool,
    run: impl FnOnce(&mut Command) -> io::Result<Reply>,
) -> Result<()> {
    if !matches!(profile, Selection::Devbox | Selection::DevboxPersonal) {
        return Ok(());
    }
    if user == 0 {
        return Err((1, "Photos analysis policy requires a non-root user".into()));
    }
    let domain = format!("gui/{user}");
    let target = format!("{domain}/com.apple.photoanalysisd");
    let args = if check {
        ["print-disabled", domain.as_str()]
    } else {
        ["disable", target.as_str()]
    };
    let result = run(Command::new("/bin/launchctl").args(args))
        .map_err(|e| (1, format!("launchctl: {e}")))?;
    if result.code != Some(0) {
        return Err((
            result.code.and_then(|c| c.try_into().ok()).unwrap_or(1),
            format!(
                "launchctl {} failed: {}",
                args.join(" "),
                result.stderr.trim()
            ),
        ));
    }
    if check && !super::host::disabled(&result.stdout) {
        return Err((
            1,
            "Photos analysis policy drift: run ./dotfiles apply".into(),
        ));
    }
    Ok(())
}

pub(super) fn app_store(dry_run: bool) -> io::Result<()> {
    let listing = capture(Command::new("mas").arg("list"), "mas list")?;
    remove_apps(listing, dry_run, super::require)
}

fn remove_apps(
    listing: Reply,
    dry_run: bool,
    mut run: impl FnMut(&mut Command) -> io::Result<()>,
) -> io::Result<()> {
    if listing.code != Some(0) {
        return Err(Error::other(format!(
            "mas list failed: {}",
            listing.stderr.trim()
        )));
    }
    let mut installed = std::collections::BTreeSet::new();
    for line in listing.stdout.lines().filter(|line| !line.is_empty()) {
        let id = line.split(char::is_whitespace).next().unwrap_or_default();
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::other("mas list returned invalid output"));
        }
        installed.insert(id);
    }
    for id in ["682658836", "408981434"] {
        if !installed.contains(id) {
            println!("App Store app already absent: {id}");
            continue;
        }
        if dry_run {
            println!("dry-run sudo mas uninstall {id}");
            continue;
        }
        println!("Uninstalling App Store app: {id}");
        run(Command::new("/usr/bin/sudo").args(["mas", "uninstall", id]))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reply(code: i32, stdout: &str) -> Reply {
        Reply {
            code: Some(code),
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }
    fn call(cmd: &Command) -> String {
        std::iter::once(cmd.get_program())
            .chain(cmd.get_args())
            .map(|s| s.to_str().unwrap())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn ac_only_then_verify_even_for_root() -> io::Result<()> {
        for (uid, check, expected) in [
            (
                501,
                false,
                "/usr/bin/sudo /usr/bin/pmset -c sleep 0 displaysleep 0 disksleep 0",
            ),
            (
                0,
                false,
                "/usr/bin/pmset -c sleep 0 displaysleep 0 disksleep 0",
            ),
            (501, true, ""),
        ] {
            let mut calls = vec![];
            configure_power(check, uid, |cmd| {
                calls.push(call(cmd));
                Ok(reply(
                    0,
                    "AC Power:\n sleep 0\n disksleep 0\n displaysleep 0\nBattery Power:\n sleep 10",
                ))
            })?;
            assert_eq!(calls.pop().unwrap(), "/usr/bin/pmset -g custom");
            assert_eq!(calls.join(" "), expected);
        }
        assert!(configure_power(false, 501, |_| Ok(reply(0, "Battery Power:\n sleep 0"))).is_err());
        assert!(configure_power(true, 501, |_| Ok(reply(4, ""))).is_err());
        Ok(())
    }

    #[test]
    fn photos_preview_is_limited_to_macos_devboxes() {
        use crate::plan::{Installation, Step};
        use Selection::*;
        for profile in [
            Base,
            BasePersonal,
            Workstation,
            WorkstationPersonal,
            Devbox,
            DevboxPersonal,
        ] {
            for macos in [false, true] {
                let Installation::Human(steps) = profile.installation_for(macos) else {
                    panic!("expected human profile");
                };
                let preview = Step::preview(&steps);
                let expected = macos && matches!(profile, Devbox | DevboxPersonal);
                assert_eq!(
                    preview
                        .lines()
                        .filter(|s| *s == "disable-photo-analysis")
                        .count(),
                    usize::from(expected),
                    "{profile:?}, macos={macos}"
                );
            }
        }
    }

    #[test]
    fn photos_only_in_devbox_user_domain() {
        use Selection::*;
        for profile in [
            Base,
            BasePersonal,
            Workstation,
            WorkstationPersonal,
            Agent,
            DevboxManaged,
            Devbox,
            DevboxPersonal,
        ] {
            let mut calls = vec![];
            for check in [false, true] {
                photos(profile, 501, check, |cmd| {
                    calls.push(call(cmd));
                    Ok(reply(0, "\"com.apple.photoanalysisd\" => disabled"))
                })
                .unwrap();
            }
            if matches!(profile, Devbox | DevboxPersonal) {
                assert_eq!(
                    calls,
                    [
                        "/bin/launchctl disable gui/501/com.apple.photoanalysisd",
                        "/bin/launchctl print-disabled gui/501"
                    ]
                );
            } else {
                assert!(calls.is_empty());
            }
        }
    }

    #[test]
    fn photos_rejects_drift_root_and_failed_probes() {
        for bad in [
            "\"com.apple.photoanalysisd\" => enabled",
            "\"com.apple.photoanalysisd\" => false",
            "",
            "\"com.apple.photoanalysisd.other\" => disabled",
        ] {
            let (code, message) =
                photos(Selection::Devbox, 501, true, |_| Ok(reply(0, bad))).unwrap_err();
            assert_eq!(code, 1);
            assert!(message.contains("policy drift"));
        }
        for check in [true, false] {
            let (code, message) = photos(Selection::Devbox, 0, check, |_| panic!()).unwrap_err();
            assert_eq!(code, 1);
            assert!(message.contains("non-root"));
            for (status, expected) in [(Some(5), 5), (Some(91), 91), (None, 1)] {
                let (code, message) = photos(Selection::Devbox, 501, check, |_| {
                    Ok(Reply {
                        code: status,
                        stdout: "\"com.apple.photoanalysisd\" => disabled".into(),
                        stderr: "rejected".into(),
                    })
                })
                .unwrap_err();
                assert_eq!(code, expected);
                assert!(message.contains("rejected"));
            }
            let (code, message) = photos(Selection::Devbox, 501, check, |_| {
                Err(Error::other("unavailable"))
            })
            .unwrap_err();
            assert_eq!(code, 1);
            assert!(message.contains("unavailable"));
        }
    }

    #[test]
    fn app_store_validates_entire_list_before_removal() -> io::Result<()> {
        let list = "408981434 A\r\n123 unrelated\n682658836 B\n682658836 B\n";
        remove_apps(reply(0, list), true, |_| panic!())?;
        remove_apps(reply(0, "123 unrelated"), false, |_| panic!())?;
        assert!(remove_apps(reply(1, list), false, |_| panic!()).is_err());
        assert!(remove_apps(reply(0, &format!("{list}oops")), false, |_| panic!()).is_err());
        let mut calls = vec![];
        remove_apps(reply(0, list), false, |cmd| {
            calls.push(call(cmd));
            Ok(())
        })?;
        assert_eq!(
            calls,
            [
                "/usr/bin/sudo mas uninstall 682658836",
                "/usr/bin/sudo mas uninstall 408981434"
            ]
        );
        let mut count = 0;
        assert!(
            remove_apps(reply(0, list), false, |_| {
                count += 1;
                Err(Error::other("refused"))
            })
            .is_err()
        );
        assert_eq!(count, 1);
        Ok(())
    }
}
