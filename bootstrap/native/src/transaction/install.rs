use super::{Request, Selection, Transaction, inspect, managed};
use crate::plan::{Installation, Step};
use std::{
    env,
    io::{self, Error},
    os::unix::process::CommandExt,
    path::Path,
    process::Command,
};

fn environment(home: &Path, profile: Selection, held: &mut Option<Transaction>) -> io::Result<()> {
    let data = Transaction::mise_data(home)?;
    let shims = data.join("shims");
    let path = env::var_os("PATH").unwrap_or_default();
    let selection = profile.mise_env();
    let config = home.join(".config/mise/config.toml");
    if env::split_paths(&path).next().as_ref() == Some(&shims)
        && env::var("MISE_ENV").as_ref() == Ok(&selection)
        && env::var_os("MISE_GLOBAL_CONFIG_FILE").as_deref() == Some(config.as_os_str())
        && env::var_os("MISE_CONFIG_FILE").is_none()
        && env::var_os("MISE_DATA_DIR").as_deref() == Some(data.as_os_str())
    {
        return Ok(());
    }
    let paths = env::join_paths(
        std::iter::once(shims.clone())
            .chain(env::split_paths(&path).filter(|p| p != &shims && !p.as_os_str().is_empty())),
    )
    .map_err(Error::other)?;
    drop(held.take());
    Err(Command::new(env::current_exe()?)
        .args(env::args_os().skip(1))
        .env("PATH", paths)
        .env("MISE_ENV", selection)
        .env("MISE_DATA_DIR", data)
        .env("MISE_GLOBAL_CONFIG_FILE", config)
        .env_remove("MISE_CONFIG_FILE")
        .exec())
}

fn fail(e: Error) -> (u8, String) {
    let code = e
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<super::services::ServiceFailure>())
        .and_then(|failure| failure.status.code())
        .and_then(|status| u8::try_from(status).ok())
        .unwrap_or(1);
    (code, e.to_string())
}

pub(crate) fn profile_command(home: &Path, mut args: Vec<String>) -> Result<String, (u8, String)> {
    let desktop = if args[0] == "check"
        && let Some(i) = args.iter().position(|a| a == "--desktop")
    {
        args.remove(i);
        true
    } else {
        false
    };
    if let [op, flag, name] = args.as_slice()
        && op == "check"
        && flag == "--profile"
    {
        let profile = Selection::profile_args(name)?;
        args.splice(1.., profile);
    }
    args.insert(0, "plan".into());
    let request = Request::parse(&args)?;
    let conflict = |e: Error| (3, e.to_string());
    let maintenance = args[1] == "maintain";
    let mut held = if maintenance {
        Some(Transaction::maintenance(home)?)
    } else {
        None
    };
    let state = match &held {
        Some(tx) => tx.expected,
        None => inspect(home).map_err(conflict)?,
    };
    let agent_source = request.source.clone();
    let target = request.decide(state)?.target;
    if let Some(source) = agent_source.as_deref() {
        // Reject invalid input before provisioning the renderer or installing macOS apps.
        // The file transaction validates again while holding the profile lock.
        super::fragments::directories(home, Some(source)).map_err(|e| (2, e.to_string()))?;
    }
    if desktop && !(cfg!(target_os = "macos") && target.facts().devbox) {
        return Err((2, "--desktop requires a macOS devbox".into()));
    }
    let check = args[1] == "check";
    if check && state.recorded != Some(target) {
        return Err((3, "Expected a matching installed profile".into()));
    }
    let Installation::Human(steps) = target.installation() else {
        if let Some(tx) = held {
            return crate::agent::maintain(home, tx);
        }
        return crate::agent::run(home, &args[1]);
    };
    environment(home, target, &mut held).map_err(fail)?;
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
    let repo = env::current_dir().map_err(fail)?;
    let source = repo.join("chezmoi").canonicalize().map_err(fail)?;
    let binary = managed::renderer(&source).map_err(fail)?;
    let temporary = super::services::detached();
    let mut tx = if let Some(tx) = held {
        Ok(tx)
    } else if check {
        Transaction::begin(home, &["plan".into(), "apply".into()])
    } else {
        Transaction::begin(home, &args)
    }
    .map_err(conflict)?;
    if tx.target() != target {
        return Err((3, "Profile changed during setup; retry".into()));
    }
    if check {
        if tx.expected != state {
            return Err((3, "Profile changed during check; retry".into()));
        }
        tx.renderer = binary;
        tx.check_files(&source, temporary).map_err(fail)?;
        tx.converge_runtimes(false).map_err(fail)?;
        tx.check_agents(&repo).map_err(fail)?;
        let (_, file) = crate::codex::paths(home, home).map_err(fail)?;
        let config = std::fs::read_to_string(file).map_err(fail)?;
        let config: toml::Value =
            toml::from_str(&config).map_err(|_| (1, "Invalid Codex configuration".into()))?;
        if config.get("forced_login_method").is_some() {
            return Err((1, "Codex forced_login_method must be absent".into()));
        }
        if home
            .join(".config/dotfiles/identity.toml")
            .try_exists()
            .map_err(fail)?
        {
            crate::identity::run(home, &["doctor".into(), "--json".into()])?;
        }
        if !home.join(".gitconfig.local").try_exists().map_err(fail)? {
            eprintln!("to do: Git identity: see docs/identities.md#developer-git-and-ssh");
        }
        #[cfg(target_os = "macos")]
        for step in steps {
            match step {
                Step::OpenMono => crate::darwin::openmono(home, true).map_err(fail)?,
                Step::WorkstationApps => {
                    crate::darwin::apps::run(home, target, true).map_err(fail)?
                }
                Step::Browse => crate::darwin::browse(home, true).map_err(fail)?,
                Step::Files { .. }
                | Step::Runtimes
                | Step::Codex
                | Step::Agents
                | Step::RenderSettings => (),
            }
        }
        tx.check_shell().map_err(fail)?;
        #[cfg(target_os = "macos")]
        crate::darwin::check_host(&repo, home, target, desktop).map_err(fail)?;
        #[cfg(target_os = "macos")]
        crate::darwin::check_packages(home, &repo, target).map_err(fail)?;
        return Ok(format!(
            "Checked {} files, agents, runtimes and shell",
            target.name()
        ));
    }
    #[cfg(target_os = "macos")]
    if maintenance {
        crate::darwin::maintain_packages(home, &repo, target).map_err(fail)?;
    }
    install(
        &steps,
        &mut Setup {
            tx: &mut tx,
            source: &source,
            repo: &repo,
            binary: &binary,
            temporary,
            maintenance,
        },
    )?;
    tx.finish().map_err(fail)?;
    Ok(format!("Applied {}", target.name()))
}

trait Actions {
    fn openmono(&mut self) -> io::Result<()>;
    fn workstation_apps(&mut self) -> io::Result<()>;
    fn files(&mut self) -> io::Result<()>;
    fn photos(&mut self) -> Result<(), (u8, String)>;
    fn services(&mut self) -> io::Result<()>;
    fn publish(&mut self) -> io::Result<()>;
    fn runtimes(&mut self) -> io::Result<()>;
    fn codex(&mut self) -> io::Result<()>;
    fn browse(&mut self) -> io::Result<()>;
    fn agents(&mut self) -> io::Result<()>;
    fn render_settings(&mut self) -> io::Result<()>;
}

fn install(steps: &[Step], actions: &mut impl Actions) -> Result<(), (u8, String)> {
    for step in steps {
        match step {
            Step::OpenMono => actions.openmono(),
            Step::WorkstationApps => actions.workstation_apps(),
            Step::Files { photos } => {
                actions.files().map_err(fail)?;
                if *photos {
                    actions.photos()?;
                }
                actions.services().map_err(fail)?;
                actions.publish()
            }
            Step::Runtimes => actions.runtimes(),
            Step::Codex => actions.codex(),
            Step::Browse => actions.browse(),
            Step::Agents => actions.agents(),
            Step::RenderSettings => actions.render_settings(),
        }
        .map_err(fail)?;
    }
    Ok(())
}

struct Setup<'a> {
    tx: &'a mut Transaction,
    repo: &'a Path,
    source: &'a Path,
    binary: &'a Path,
    temporary: bool,
    maintenance: bool,
}

impl Actions for Setup<'_> {
    fn openmono(&mut self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        return crate::darwin::openmono(&self.tx.home, false);
        #[cfg(not(target_os = "macos"))]
        Err(Error::other("OpenMono requires macOS"))
    }
    fn workstation_apps(&mut self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        return crate::darwin::apps::run(&self.tx.home, self.tx.target(), false);
        #[cfg(not(target_os = "macos"))]
        Err(Error::other("Workstation apps require macOS"))
    }
    fn browse(&mut self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        return crate::darwin::browse(&self.tx.home, false);
        #[cfg(not(target_os = "macos"))]
        Err(Error::other("Browse requires macOS"))
    }
    fn files(&mut self) -> io::Result<()> {
        self.tx
            .install_files(self.source, self.binary.to_owned(), self.temporary)
    }
    fn photos(&mut self) -> Result<(), (u8, String)> {
        #[cfg(target_os = "macos")]
        return crate::darwin::apply_photos(self.tx.target());
        #[cfg(not(target_os = "macos"))]
        Err((1, "Photos analysis requires macOS".into()))
    }
    fn services(&mut self) -> io::Result<()> {
        self.tx.converge_services()
    }
    fn publish(&mut self) -> io::Result<()> {
        self.tx.publish()
    }
    fn runtimes(&mut self) -> io::Result<()> {
        self.tx.converge_runtimes(true)
    }
    fn codex(&mut self) -> io::Result<()> {
        env::set_current_dir(&self.tx.home)?;
        crate::codex::configure(&self.tx.home)?;
        self.tx.check()
    }
    fn agents(&mut self) -> io::Result<()> {
        self.tx.sync_agents(self.repo, self.maintenance)
    }
    fn render_settings(&mut self) -> io::Result<()> {
        self.tx.render_settings(self.source, self.temporary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Observed {
        calls: Vec<&'static str>,
        reject_photos: bool,
    }

    impl Actions for Observed {
        fn openmono(&mut self) -> io::Result<()> {
            self.calls.push("install-openmono");
            Ok(())
        }
        fn workstation_apps(&mut self) -> io::Result<()> {
            self.calls.push("install-workstation-apps");
            Ok(())
        }
        fn browse(&mut self) -> io::Result<()> {
            self.calls.push("install-browse");
            Ok(())
        }
        fn files(&mut self) -> io::Result<()> {
            self.calls.push("apply-dotfiles");
            Ok(())
        }
        fn photos(&mut self) -> Result<(), (u8, String)> {
            self.calls.push("disable-photo-analysis");
            if self.reject_photos {
                return Err((91, "launchctl rejected the policy".into()));
            }
            Ok(())
        }
        fn services(&mut self) -> io::Result<()> {
            self.calls.push("services");
            Ok(())
        }
        fn publish(&mut self) -> io::Result<()> {
            self.calls.push("publish");
            Ok(())
        }
        fn runtimes(&mut self) -> io::Result<()> {
            self.calls.push("install-runtimes");
            Ok(())
        }
        fn codex(&mut self) -> io::Result<()> {
            self.calls.push("configure-codex");
            Ok(())
        }
        fn agents(&mut self) -> io::Result<()> {
            self.calls.push("sync-agents");
            Ok(())
        }
        fn render_settings(&mut self) -> io::Result<()> {
            self.calls.push("render-settings");
            Ok(())
        }
    }

    #[test]
    fn preview_matches_dispatched_actions_on_both_platforms() {
        use Selection::*;
        assert!(matches!(Agent.installation(), Installation::AgentRuntime));
        for (macos, target, first, browse) in [
            (false, Base, None, false),
            (false, BasePersonal, None, false),
            (false, Devbox, None, false),
            (false, DevboxManaged, None, false),
            (false, DevboxPersonal, None, false),
            (true, Base, None, false),
            (true, BasePersonal, None, false),
            (true, Devbox, None, false),
            (true, DevboxPersonal, Some("install-openmono"), false),
            (true, Workstation, None, true),
            (true, WorkstationPersonal, Some("install-openmono"), true),
        ] {
            let mut expected = Vec::from_iter(first);
            if macos && matches!(target, Workstation | WorkstationPersonal) {
                expected.push("install-workstation-apps");
            }
            expected.push("apply-dotfiles");
            let photos = macos && matches!(target, Devbox | DevboxPersonal);
            if photos {
                expected.push("disable-photo-analysis");
            }
            expected.extend(["services", "publish", "install-runtimes", "configure-codex"]);
            if browse {
                expected.push("install-browse");
            }
            expected.extend(["sync-agents", "render-settings"]);
            let Installation::Human(steps) = target.installation_for(macos) else {
                panic!()
            };
            let preview = Step::preview(&steps);
            let mut observed = Observed::default();
            install(&steps, &mut observed).unwrap();
            assert_eq!(observed.calls, expected, "{target:?}, macos={macos}");
            observed
                .calls
                .retain(|name| !matches!(*name, "services" | "publish"));
            assert_eq!(
                preview,
                observed.calls.join("\n"),
                "{target:?}, macos={macos}"
            );
        }
    }

    #[test]
    fn rejected_photos_stops_before_services_and_publication() {
        for target in [Selection::Devbox, Selection::DevboxPersonal] {
            let Installation::Human(steps) = target.installation_for(true) else {
                panic!()
            };
            let mut observed = Observed {
                reject_photos: true,
                ..Default::default()
            };
            let mut expected = vec![];
            if target == Selection::DevboxPersonal {
                expected.push("install-openmono");
            }
            expected.extend(["apply-dotfiles", "disable-photo-analysis"]);
            assert_eq!(
                install(&steps, &mut observed),
                Err((91, "launchctl rejected the policy".into()))
            );
            assert_eq!(observed.calls, expected);
        }
    }
}
