use super::{Pending, Selection, State};
use serde::{Deserialize, Serialize};

type Failure = (u8, String);

pub(crate) enum Installation {
    AgentRuntime,
    Human(Vec<Step>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    #[cfg(target_os = "macos")]
    OpenMono,
    #[cfg(target_os = "macos")]
    Slopwake,
    Files,
    Runtimes,
    Codex,
    #[cfg(target_os = "macos")]
    Browse,
    Agents,
}

impl Step {
    pub(crate) fn name(self) -> &'static str {
        match self {
            #[cfg(target_os = "macos")]
            Self::OpenMono => "install-openmono",
            #[cfg(target_os = "macos")]
            Self::Slopwake => "install-slopwake",
            Self::Files => "apply-dotfiles",
            Self::Runtimes => "install-runtimes",
            Self::Codex => "configure-codex",
            #[cfg(target_os = "macos")]
            Self::Browse => "install-browse",
            Self::Agents => "sync-agents",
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
    pub(crate) fn installation(self) -> Installation {
        if self == Self::Agent {
            return Installation::AgentRuntime;
        }
        let mut steps = Vec::new();
        #[cfg(target_os = "macos")]
        if self.facts().personal_host {
            steps.push(Step::OpenMono);
        } else if self == Self::Workstation {
            steps.push(Step::Slopwake);
        }
        steps.extend([Step::Files, Step::Runtimes, Step::Codex]);
        #[cfg(target_os = "macos")]
        if self.facts().workstation {
            steps.push(Step::Browse);
        }
        steps.push(Step::Agents);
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

    fn validate(self) -> Result<(), Failure> {
        match self {
            Self::Agent if !cfg!(target_os = "linux") => {
                Err((2, "agent requires Linux and a dedicated account".into()))
            }
            Self::DevboxManaged if !cfg!(target_os = "linux") => {
                Err((2, "devbox --managed requires Linux".into()))
            }
            Self::Workstation | Self::WorkstationPersonal if !cfg!(target_os = "macos") => {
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

    pub fn decide(self, State { recorded, pending }: State) -> Result<Plan, Failure> {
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
        target.validate()?;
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
