use super::*;

fn success(command: &mut Command) -> Option<String> {
    query(command)
        .ok()
        .filter(|o| o.code == Some(0))
        .map(|o| o.stdout)
}

fn identities(report: &mut Report<'_>, home: &Path) -> io::Result<()> {
    let file = home.join(".config/git/identities");
    if !file.exists() {
        return Ok(());
    }
    let result = query(
        Command::new("git")
            .args(["config", "--file"])
            .arg(&file)
            .args(["--null", "--get-regexp", r"^includeif\..*\.path$"]),
    );
    let Ok(out) = result else {
        return report.finding(Warn, "cannot read directory identities");
    };
    if !matches!(out.code, Some(0 | 1)) {
        return report.finding(Warn, "cannot read directory identities");
    }
    for entry in out.stdout.split_terminator('\0') {
        let Some((_, value)) = entry.split_once('\n') else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        let path = if value == "~" {
            home.to_owned()
        } else if let Some(relative) = value.strip_prefix("~/") {
            home.join(relative)
        } else {
            file.parent().unwrap().join(value)
        };
        if !path.exists() {
            report.finding(
                Warn,
                &format!(
                    "directory identity include file is missing: {}",
                    path.display()
                ),
            )?;
        }
    }
    Ok(())
}

pub(super) fn git(
    report: &mut Report<'_>,
    home: &Path,
    policy: &Settings,
    devbox: bool,
) -> io::Result<()> {
    report.section("Git and GitHub identity")?;
    let value = |key: &str| {
        success(
            Command::new("git")
                .args(["config", "--file"])
                .arg(home.join(".gitconfig"))
                .args(["--includes", "--get", key]),
        )
        .unwrap_or_default()
        .trim()
        .to_owned()
    };
    let name = value("user.name");
    let email = value("user.email");
    if !name.is_empty() && !email.is_empty() {
        report.finding(Pass, "git identity is configured")?;
    } else if devbox {
        if name.is_empty() {
            report.finding(Fail, "missing git user.name")?;
        }
        if email.is_empty() {
            report.finding(Fail, "missing git user.email")?;
        }
    } else {
        report.finding(Warn, "git identity is incomplete")?;
    }
    let missing = if devbox { Fail } else { Warn };
    if value("user.signingkey").is_empty() {
        report.finding(missing, "git signing key is not configured")?;
    }
    if value("commit.gpgsign") != "true" {
        report.finding(missing, "git commit signing is not enabled")?;
    }
    if !devbox {
        identities(report, home)?;
    }
    match query(Command::new("gh").args(["auth", "status", "-h", "github.com"])) {
        Ok(o) if o.code == Some(0) => {
            report.finding(Pass, "gh auth works for github.com")?;
            const DEFAULT_SCOPES: &str =
                "delete_repo workflow admin:org admin:public_key admin:repo_hook write:packages";
            let sensitive = policy
                .get("GH_SENSITIVE_SCOPES")
                .map(String::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_SCOPES);
            let accepted = policy
                .get("GH_ACCEPTED_SCOPES")
                .map(String::as_str)
                .unwrap_or("");
            for line in o.stderr.lines().chain(o.stdout.lines()) {
                if let Some((_, scopes)) = line.split_once("Token scopes:") {
                    for scope in scopes.split(|c: char| c.is_whitespace() || c == ',' || c == '\'')
                    {
                        if sensitive.split_whitespace().any(|s| s == scope)
                            && !accepted.split_whitespace().any(|s| s == scope)
                        {
                            report.finding(Warn, "gh token has broad scope outside policy")?;
                        }
                    }
                }
            }
        }
        _ => report.finding(Fail, "gh auth is not working for github.com")?,
    }
    if devbox {
        let auth = query(Command::new("ssh").args(["-o", "BatchMode=yes", "-T", "git@github.com"]));
        if auth.is_ok_and(|o| {
            matches!(o.code, Some(0 | 1))
                && (o.stdout.contains("successfully authenticated")
                    || o.stderr.contains("successfully authenticated"))
        }) {
            report.finding(Pass, "git@github.com SSH auth works")?;
        } else {
            report.finding(Fail, "git@github.com SSH auth failed")?;
        }
    }
    Ok(())
}

fn resolves(name: &str) -> bool {
    for (cmd, args) in [
        ("dscacheutil", &["-q", "host", "-a", "name", name][..]),
        ("getent", &["hosts", name]),
        ("host", &[name]),
    ] {
        match query(Command::new(cmd).args(args)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Ok(o) => {
                return o.code == Some(0)
                    && (cmd != "dscacheutil" || o.stdout.contains("ip_address:"));
            }
            Err(_) => return false,
        }
    }
    false
}

pub(super) fn network(report: &mut Report<'_>, ctx: &Context<'_>, devbox: bool) -> io::Result<()> {
    report.section("Tailscale")?;
    let status = success(Command::new("tailscale").args(["status", "--peers=false"]));
    if !devbox {
        if status.is_none() {
            report.finding(Warn, "tailscale status failed")?;
        }
        report.section("application firewall")?;
        let fw = ctx
            .system
            .join("usr/libexec/ApplicationFirewall/socketfilterfw");
        return match success(Command::new(fw).arg("--getglobalstate")) {
            Some(text) if text.contains("State = 1") || text.contains("State = 2") => {
                report.finding(Pass, "application firewall is enabled")
            }
            Some(_) => report.finding(Warn, "application firewall is disabled"),
            None => report.finding(Warn, "application firewall state unavailable"),
        };
    }
    if status.is_none() {
        return report.finding(Fail, "tailscale status failed");
    }
    let Some(json) = success(Command::new("tailscale").args(["status", "--json"])) else {
        return report.finding(Fail, "tailscale JSON status failed");
    };
    let value = serde_json::from_str::<serde_json::Value>(&json).unwrap_or_default();
    let name = value["Self"]["DNSName"]
        .as_str()
        .unwrap_or("")
        .trim_end_matches('.');
    if name.len() > 253
        || !name.contains('.')
        || !name.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return report.finding(Fail, "tailscale self DNS name is unavailable");
    }
    if !success(Command::new("dig").args([
        "+time=2",
        "+tries=1",
        "+short",
        "@100.100.100.100",
        name,
        "A",
    ]))
    .is_some_and(|out| {
        out.lines()
            .any(|line| line.parse::<std::net::Ipv4Addr>().is_ok())
    }) {
        return report.finding(
            Fail,
            "direct MagicDNS lookup failed through 100.100.100.100",
        );
    }
    if resolves(name.split('.').next().unwrap()) {
        report.finding(Pass, "system resolver handles MagicDNS short hostnames")
    } else if resolves(name) {
        report.finding(
            Fail,
            "system resolver handles MagicDNS FQDNs but not short hostnames",
        )
    } else {
        report.finding(Fail, "system resolver is not using Tailscale MagicDNS")
    }
}
