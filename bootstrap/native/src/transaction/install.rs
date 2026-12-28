use super::{Request, Selection, Transaction, inspect, managed};
use std::{
    env,
    io::{self, Error},
    os::unix::process::CommandExt,
    path::Path,
    process::Command,
};

fn environment(home: &Path, profile: Selection) -> io::Result<()> {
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
    args.insert(0, "plan".into());
    let request = Request::parse(&args)?;
    let conflict = |e: Error| (3, e.to_string());
    let state = inspect(home).map_err(conflict)?;
    let target = request.decide(state)?.target;
    let check = args[1] == "check";
    if check && state.recorded != Some(target) {
        return Err((3, "Expected a matching installed profile".into()));
    }
    if target == Selection::Agent {
        return crate::agent::run(home, &args[1]);
    }
    environment(home, target).map_err(fail)?;
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
    let repo = env::current_dir().map_err(fail)?;
    let source = repo.join("chezmoi").canonicalize().map_err(fail)?;
    let binary = managed::renderer(&source).map_err(fail)?;
    let mut temporary = env::var_os("DOTFILES_TEMPORARY_SOURCE").is_some_and(|v| v == "1");
    if !temporary
        && target != Selection::DevboxManaged
        && repo.join("maintenance/run.ts").try_exists().map_err(fail)?
        && ![
            "node_modules/effect/package.json",
            "node_modules/@effect/platform-node/package.json",
        ]
        .iter()
        .all(|file| repo.join(file).is_file())
    {
        temporary = true;
        eprintln!(
            "Scheduled updates omitted: this checkout lacks the current updater dependencies"
        );
    }
    let mut tx = if check {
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
        let config = std::fs::read_to_string(home.join(".codex/config.toml")).map_err(fail)?;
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
            eprintln!("to do: Git identity: run ./identity/configure-git.ts");
        }
        #[cfg(target_os = "macos")]
        {
            if target.facts().personal_host {
                crate::darwin::openmono(home, true).map_err(fail)?;
            }
            if target == Selection::Workstation {
                crate::darwin::slopwake(home, true).map_err(fail)?;
            }
            if target.facts().workstation {
                crate::darwin::browse(home, true).map_err(fail)?;
            }
        }
        tx.check_shell().map_err(fail)?;
        #[cfg(target_os = "macos")]
        crate::darwin::check_host(&repo, target).map_err(fail)?;
        return Ok(format!(
            "Checked {} files, agents, runtimes and shell",
            target.name()
        ));
    }
    #[cfg(target_os = "macos")]
    match target {
        Selection::WorkstationPersonal | Selection::DevboxPersonal => {
            crate::darwin::openmono(home, false).map_err(fail)?
        }
        Selection::Workstation => crate::darwin::slopwake(home, false).map_err(fail)?,
        _ => (),
    }
    tx.install_files(&source, binary, temporary).map_err(fail)?;
    tx.converge_runtimes(true).map_err(fail)?;
    env::set_current_dir(home).map_err(fail)?;
    crate::codex::configure(home).map_err(fail)?;
    tx.check().map_err(fail)?;
    #[cfg(target_os = "macos")]
    if matches!(
        target,
        Selection::Workstation | Selection::WorkstationPersonal
    ) {
        crate::darwin::browse(home, false).map_err(fail)?;
    }
    tx.sync_agents(&repo, false).map_err(fail)?;
    tx.render_settings(&source, temporary).map_err(fail)?;
    tx.finish().map_err(fail)?;
    Ok(format!("Applied {}", target.name()))
}
