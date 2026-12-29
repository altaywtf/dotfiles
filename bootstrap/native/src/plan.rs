use super::{Pending, Selection, State};
use serde::{Deserialize, Serialize};

type Failure = (u8, String);

pub(crate) enum Installation {
    AgentRuntime,
    Human(Vec<Step>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    OpenMono,
    WorkstationApps,
    Files { photos: bool },
    Runtimes,
    Codex,
    Browse,
    Agents,
    RenderSettings,
}

impl Step {
    pub(crate) fn preview(steps: &[Self]) -> String {
        steps
            .iter()
            .map(|step| step.name())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn name(self) -> &'static str {
        match self {
            Self::OpenMono => "install-openmono",
            Self::WorkstationApps => "install-workstation-apps",
            Self::Files { photos: false } => "apply-dotfiles",
            Self::Files { photos: true } => "apply-dotfiles\ndisable-photo-analysis",
            Self::Runtimes => "install-runtimes",
            Self::Codex => "configure-codex",
            Self::Browse => "install-browse",
            Self::Agents => "sync-agents",
            Self::RenderSettings => "render-settings",
        }
    }
}

const USAGE: &str = "Usage: dotfiles profile | plan maintain | plan apply|diff|check [ROLE [--personal|--managed]] [--switch-profile] [--agent-source DIR]";

#[derive(PartialEq)]
enum Action {
    Inspect,
    Preview,
    Apply,
    Maintain,
}

pub struct Request {
    action: Action,
    requested: Option<Selection>,
    guarded: bool,
    pub source: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Plan {
    pub target: Selection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<Pending>,
    mise_env: String,
}

impl Selection {
    pub(crate) fn profile_args(name: &str) -> Result<Vec<String>, Failure> {
        let profile: Self =
            serde_json::from_value(name.into()).map_err(|_| (2, "Invalid profile".to_owned()))?;
        Ok(profile
            .name()
            .replace(' ', " --")
            .split_whitespace()
            .map(String::from)
            .collect())
    }

    pub(crate) fn installation(self) -> Installation {
        self.installation_for(cfg!(target_os = "macos"))
    }

    pub(crate) fn installation_for(self, macos: bool) -> Installation {
        if self == Self::Agent {
            return Installation::AgentRuntime;
        }
        let mut steps = Vec::new();
        if macos && self.facts().personal_host {
            steps.push(Step::OpenMono);
        }
        if macos && self.facts().workstation {
            steps.push(Step::WorkstationApps);
        }
        steps.extend([
            Step::Files {
                photos: macos && matches!(self, Self::Devbox | Self::DevboxPersonal),
            },
            Step::Runtimes,
            Step::Codex,
        ]);
        if macos && self.facts().workstation {
            steps.push(Step::Browse);
        }
        steps.extend([Step::Agents, Step::RenderSettings]);
        Installation::Human(steps)
    }

    pub(crate) fn mise_env(self) -> String {
        self.name().replace(' ', ",")
    }

    pub fn name(self) -> String {
        serde_json::to_value(self)
            .expect("string enum")
            .as_str()
            .expect("string enum")
            .to_owned()
    }

    fn recovery(self) -> String {
        format!(
            "./dotfiles apply {} --switch-profile",
            self.name().replace(' ', " --")
        )
    }

    fn validate(self, os: &str) -> Result<(), Failure> {
        match self {
            Self::Agent if os != "linux" => {
                Err((2, "agent requires Linux and a dedicated account".into()))
            }
            Self::DevboxManaged if os != "linux" => {
                Err((2, "devbox --managed requires Linux".into()))
            }
            Self::Workstation | Self::WorkstationPersonal if os != "macos" => {
                Err((2, "workstation requires macOS".into()))
            }
            _ => Ok(()),
        }
    }
}

impl Request {
    pub fn parse(args: &[String]) -> Result<Self, Failure> {
        let usage = || (2, USAGE.to_owned());
        let (action, rest) = match args {
            [cmd] if cmd == "profile" => (Action::Inspect, &[][..]),
            [cmd, op, rest @ ..] if cmd == "plan" => (
                match op.as_str() {
                    "apply" => Action::Apply,
                    "diff" | "check" => Action::Preview,
                    "maintain" if rest.is_empty() => Action::Maintain,
                    _ => return Err(usage()),
                },
                rest,
            ),
            _ => return Err(usage()),
        };
        let mut role = None;
        let mut modifier = None;
        let mut guarded = false;
        let mut source = None;
        let mut iter = rest.iter().map(String::as_str);
        while let Some(arg) = iter.next() {
            match arg {
                "base" | "devbox" | "workstation" | "agent" if role.is_none() => role = Some(arg),
                "--personal" | "--managed" if modifier.is_none() => modifier = Some(&arg[2..]),
                "--switch-profile" if action == Action::Apply && !guarded => guarded = true,
                "--agent-source" if action == Action::Apply && source.is_none() => {
                    let path = iter
                        .next()
                        .filter(|p| !p.is_empty() && !p.starts_with("--"))
                        .ok_or_else(usage)?;
                    source = Some(path.to_owned());
                }
                _ => return Err(usage()),
            }
        }
        let requested = match role {
            None if guarded || modifier.is_some() => return Err(usage()),
            None => None,
            Some(role) => {
                let name = modifier.map_or_else(|| role.to_owned(), |m| format!("{role} {m}"));
                Some(Selection::deserialize(serde_json::Value::from(name)).map_err(|_| usage())?)
            }
        };
        Ok(Self {
            action,
            requested,
            guarded,
            source,
        })
    }

    pub fn resolve(self, state: State) -> Result<String, Failure> {
        let inspect = self.action == Action::Inspect;
        let plan = self.decide(state)?;
        if inspect {
            return Ok(plan.target.name());
        }
        serde_json::to_string(&plan).map_err(|e| (3, e.to_string()))
    }

    pub fn writing(&self) -> bool {
        matches!(self.action, Action::Apply | Action::Maintain)
    }

    pub fn decide(self, state: State) -> Result<Plan, Failure> {
        self.decide_for(state, std::env::consts::OS)
    }

    fn decide_for(self, State { recorded, pending }: State, os: &str) -> Result<Plan, Failure> {
        if let Some(change) = pending
            && (!self.guarded || self.requested != Some(change.to) || self.source.is_some())
        {
            return Err((
                3,
                format!(
                    "profile switch pending; resume with {}",
                    change.to.recovery()
                ),
            ));
        }
        if self.action == Action::Inspect {
            let target = recorded.ok_or_else(|| (3, "no recorded profile".to_owned()))?;
            return Ok(Plan {
                target,
                change: None,
                mise_env: target.mise_env(),
            });
        }
        if self.guarded && self.source.is_some() {
            return Err((
                2,
                "--switch-profile requires a complete apply target without --agent-source".into(),
            ));
        }
        if self.action == Action::Maintain && recorded.is_none() {
            return Err((2, "maintenance requires an installed profile".into()));
        }
        let target = self.requested.or(recorded).unwrap_or(Selection::Base);
        let mut change = pending;
        if let Some(from) = recorded
            && from != target
        {
            if ![from, target].contains(&Selection::Agent) {
                change = Some(Pending { from, to: target });
            } else if self.action == Action::Apply {
                return Err((2, "agent requires a separate account; cannot switch between agent and human profiles".into()));
            }
        }
        if target == Selection::Agent && self.source.is_some() {
            return Err((2, "agent does not install personal sources".into()));
        }
        target.validate(os)?;
        if let Some(change) = change
            && self.action == Action::Apply
            && !self.guarded
        {
            return Err((
                2,
                format!(
                    "this user is recorded as {}; run {} to change it",
                    change.from.name(),
                    target.recovery()
                ),
            ));
        }
        let mise_env = target.mise_env();
        Ok(Plan {
            target,
            change,
            mise_env,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Selection::*;

    const PROFILES: [Selection; 8] = [
        Agent,
        Base,
        BasePersonal,
        Devbox,
        DevboxManaged,
        DevboxPersonal,
        Workstation,
        WorkstationPersonal,
    ];

    fn apply(requested: Option<Selection>, guarded: bool) -> Request {
        Request {
            action: Action::Apply,
            requested,
            guarded,
            source: None,
        }
    }

    #[test]
    fn profile_arguments_markers_template_facts_and_layers_agree() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        std::fs::create_dir(home.join("agents"))?;
        let mut catalog = serde_json::Map::new();
        for layer in ["base", "devbox", "workstation", "personal"] {
            catalog.insert(
                layer.into(),
                serde_json::json!({"plugins":[{"name":layer,"marketplace":"example/tools"}]}),
            );
        }
        std::fs::write(
            home.join("agents/layers.json"),
            serde_json::to_vec(&catalog)?,
        )?;
        for (selection, name, layers) in [
            (Agent, "agent", &[][..]),
            (Base, "base", &["base"]),
            (BasePersonal, "base personal", &["base", "personal"]),
            (Devbox, "devbox", &["base", "devbox"]),
            (DevboxManaged, "devbox managed", &["base", "devbox"]),
            (
                DevboxPersonal,
                "devbox personal",
                &["base", "devbox", "personal"],
            ),
            (Workstation, "workstation", &["base", "workstation"]),
            (
                WorkstationPersonal,
                "workstation personal",
                &["base", "workstation", "personal"],
            ),
        ] {
            assert_eq!(selection.name(), name);
            let args = format!("plan apply {}", name.replace(' ', " --"))
                .split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>();
            assert_eq!(Request::parse(&args).unwrap().requested, Some(selection));
            assert_eq!(serde_json::from_value::<Selection>(name.into())?, selection);
            assert_eq!(
                serde_json::to_value(selection.facts())?,
                serde_json::json!({
                    "personal": layers.contains(&"personal"),
                    "devbox": layers.contains(&"devbox"),
                    "workstation": layers.contains(&"workstation"),
                    "managed": name == "devbox managed",
                    "agent": layers.is_empty(),
                    "personalHost": matches!(name, "devbox personal"|"workstation personal"),
                    "tailscale": matches!(name, "devbox"|"devbox personal"|"workstation personal"),
                }),
                "{name}"
            );
            let loaded = crate::catalog::load(home, home, selection);
            if selection == Agent {
                assert!(loaded.is_err());
            } else {
                assert_eq!(
                    loaded?
                        .plugins
                        .entries
                        .into_iter()
                        .map(|entry| entry.item.name)
                        .collect::<Vec<_>>(),
                    layers
                );
            }
            for os in ["macos", "linux"] {
                let result = apply(None, false).decide_for(
                    State {
                        recorded: Some(selection),
                        pending: None,
                    },
                    os,
                );
                if (os == "macos" && matches!(selection, Agent | DevboxManaged))
                    || (os == "linux" && layers.contains(&"workstation"))
                {
                    assert!(result.err().unwrap().1.contains("requires"));
                } else {
                    assert_eq!(result.unwrap().target, selection);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn only_the_exact_guarded_target_resumes_each_pending_switch() {
        for from in PROFILES {
            for to in PROFILES {
                let os = if matches!(to, Agent | DevboxManaged) {
                    "linux"
                } else {
                    "macos"
                };
                let result = apply(Some(to), true).decide_for(
                    State {
                        recorded: Some(from),
                        pending: None,
                    },
                    os,
                );
                if (from == Agent) != (to == Agent) {
                    assert!(result.err().unwrap().1.contains("separate account"));
                    continue;
                }
                assert_eq!(result.unwrap().target, to);
                if from == to {
                    continue;
                }
                let pending = Some(Pending { from, to });
                for recorded in [Some(from), Some(to)] {
                    for requested in std::iter::once(None).chain(PROFILES.map(Some)) {
                        for guarded in [false, true] {
                            let result = apply(requested, guarded)
                                .decide_for(State { recorded, pending }, os);
                            if guarded && requested == Some(to) {
                                let plan = result.unwrap();
                                assert_eq!((plan.target, plan.change), (to, pending));
                            } else {
                                let (code, message) = result.err().unwrap();
                                assert_eq!(code, 3);
                                assert!(message.contains("--switch-profile"));
                            }
                        }
                    }
                }
            }
        }
    }
}
