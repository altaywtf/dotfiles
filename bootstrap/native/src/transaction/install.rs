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

pub(crate) fn profile_command(home: &Path, mut args: Vec<String>) -> Result<String, (u8, String)> {
    let fail = |e: Error| (1, e.to_string());
    let desktop = if args[0] == "check"
        && let Some(i) = args.iter().position(|a| a == "--desktop")
    {
        args.remove(i);
        true
    } else {
        false
    };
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
    let target = request.decide(state)?.target;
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
    let temporary = super::services::omit_updater(&repo, target).map_err(fail)?;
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
                Step::Slopwake => crate::darwin::slopwake(home, true).map_err(fail)?,
                Step::Browse => crate::darwin::browse(home, true).map_err(fail)?,
                Step::Files | Step::Runtimes | Step::Codex | Step::Agents => (),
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
    for step in steps {
        match step {
            #[cfg(target_os = "macos")]
            Step::OpenMono => crate::darwin::openmono(home, false).map_err(fail)?,
            #[cfg(target_os = "macos")]
            Step::Slopwake => crate::darwin::slopwake(home, false).map_err(fail)?,
            Step::Files => {
                tx.install_files(&source, binary.clone(), temporary)
                    .map_err(fail)?;
                #[cfg(target_os = "macos")]
                crate::darwin::apply_photos(target)?;
                tx.converge_services().map_err(fail)?;
                tx.publish().map_err(fail)?;
            }
            Step::Runtimes => tx.converge_runtimes(true).map_err(fail)?,
            Step::Codex => {
                env::set_current_dir(home).map_err(fail)?;
                crate::codex::configure(home).map_err(fail)?;
                tx.check().map_err(fail)?;
            }
            #[cfg(target_os = "macos")]
            Step::Browse => crate::darwin::browse(home, false).map_err(fail)?,
            Step::Agents => {
                tx.sync_agents(&repo, maintenance).map_err(fail)?;
                tx.render_settings(&source, temporary).map_err(fail)?;
            }
        }
    }
    tx.finish().map_err(fail)?;
    Ok(format!("Applied {}", target.name()))
}
