use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::env;
use std::fs::{self, DirBuilder};
use std::io::{self, BufRead, BufReader, Error, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use wait_timeout::ChildExt;

mod projects;

#[derive(Deserialize)]
struct LayerName {
    #[serde(rename = "type")]
    kind: String,
    file: Option<PathBuf>,
}
#[derive(Deserialize)]
struct LayerConfig {
    #[serde(default)]
    projects: Map<String, Value>,
}
#[derive(Deserialize)]
struct Layer {
    name: LayerName,
    version: String,
    config: LayerConfig,
}
#[derive(Deserialize)]
struct Config {
    layers: Vec<Layer>,
}

fn edit(key: &str, value: Value, strategy: &str) -> Value {
    json!({"keyPath":key,"value":value,"mergeStrategy":strategy})
}

fn defaults(home: &Path) -> io::Result<Vec<Value>> {
    let local = home.join(".config/dotfiles/codex.json");
    let invalid = || Error::other("codex.json must be a JSON object of Codex key paths to values");
    let overrides: Map<String, Value> = if local.try_exists()? {
        let target = local.canonicalize()?;
        if !crate::checked(&target, false)? {
            return Err(invalid());
        }
        serde_json::from_slice(&fs::read(target)?).map_err(|_| invalid())?
    } else {
        Map::new()
    };
    let mut edits = Vec::new();
    let managed: Vec<(&str, Value, &str)> =
        serde_json::from_str(include_str!("../../../agents/codex/defaults.json"))?;
    for (key, value, strategy) in managed {
        if !overrides.contains_key(key) {
            edits.push(edit(key, value, strategy));
        }
    }
    for (key, value) in overrides {
        if value
            .as_object()
            .is_some_and(|m| !m.values().all(Value::is_string))
            || value
                .as_array()
                .is_some_and(|a| !a.iter().all(Value::is_string))
        {
            return Err(invalid());
        }
        edits.push(edit(&key, value, "upsert"));
    }
    Ok(edits)
}

fn send(out: &mut impl Write, message: Value) -> io::Result<()> {
    writeln!(out, "{message}")?;
    out.flush()
}

fn response(input: &mut impl BufRead, id: u64) -> io::Result<Value> {
    let invalid = || Error::other("Invalid Codex app-server response");
    loop {
        let mut line = String::new();
        if input.take(16 * 1024 * 1024).read_line(&mut line)? == 0 || !line.ends_with('\n') {
            return Err(invalid());
        }
        let message: Value = serde_json::from_str(&line).map_err(|_| invalid())?;
        if message.get("id").is_none() && message["method"].is_string() {
            continue;
        }
        if message["id"] != id || !message["error"].is_null() {
            return Err(Error::other("Codex configuration request failed"));
        }
        return message.get("result").cloned().ok_or_else(invalid);
    }
}

fn exchange(
    mut out: impl Write,
    mut input: impl BufRead,
    home: &Path,
    root: &Path,
    file: &Path,
    mut edits: Vec<Value>,
) -> io::Result<()> {
    send(
        &mut out,
        json!({"method":"initialize","id":0,"params":{"clientInfo":{"name":"dotfiles_bootstrap","title":"Dotfiles Bootstrap","version":"1"}}}),
    )?;
    response(&mut input, 0)?;
    send(&mut out, json!({"method":"initialized","params":{}}))?;
    send(
        &mut out,
        json!({"method":"config/read","id":2,"params":{"includeLayers":true}}),
    )?;
    let config: Config = serde_json::from_value(response(&mut input, 2)?)
        .map_err(|_| Error::other("Unexpected Codex configuration"))?;
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
    let layer = config.layers.into_iter().find(|l| {
        l.name.kind == "user" && l.name.file.as_ref().is_some_and(|p| real(p) == real(file))
    });
    let mut params = json!({"filePath":file});
    let existing = if let Some(layer) = layer {
        if !layer.version.is_empty() {
            params["expectedVersion"] = json!(layer.version);
        }
        layer.config.projects
    } else {
        Map::new()
    };
    projects::trust(home, root, &existing, &mut edits)?;
    params["edits"] = Value::Array(edits);
    send(
        &mut out,
        json!({"method":"config/batchWrite","id":1,"params":params}),
    )?;
    response(&mut input, 1)?;
    Ok(())
}

fn update(
    home: &Path,
    root: &Path,
    file: &Path,
    edits: Vec<Value>,
    limit: Duration,
) -> io::Result<()> {
    let binary = env::var_os("CODEX_BIN")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "codex".into());
    write_config(Command::new(binary), home, root, file, edits, limit)
}

fn write_config(
    mut command: Command,
    home: &Path,
    root: &Path,
    file: &Path,
    edits: Vec<Value>,
    limit: Duration,
) -> io::Result<()> {
    use rustix::process::{Pid, Signal, kill_process};
    let deadline = Instant::now() + limit;
    let mut child = command
        .arg("app-server")
        .env("CODEX_HOME", root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| Error::other("Missing Codex input"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::other("Missing Codex output"))?;
    let (tx, rx) = std::sync::mpsc::channel();
    let (home, root, target) = (home.to_owned(), root.to_owned(), file.to_owned());
    std::thread::spawn(move || {
        let _ = tx.send(exchange(
            stdin,
            BufReader::new(stdout),
            &home,
            &root,
            &target,
            edits,
        ));
    });
    let timeout = || {
        Error::new(
            io::ErrorKind::TimedOut,
            format!("Codex app-server timed out after {}ms", limit.as_millis()),
        )
    };
    let result = (|| {
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| timeout())??;
        let status = child
            .wait_timeout(deadline.saturating_duration_since(Instant::now()))?
            .ok_or_else(timeout)?;
        if !status.success() {
            return Err(Error::other(format!("Codex app-server failed: {status}")));
        }
        Ok(())
    })();
    if let Err(error) = result {
        // A reply can arrive before the server flushes its write and exits.
        // Give a stalled server a chance to shut down before escalation.
        if let Ok(Some(status)) = child.wait_timeout(Duration::from_millis(100)) {
            if !status.success() {
                return Err(Error::other(format!("Codex app-server failed: {status}")));
            }
        } else {
            if let Some(pid) = Pid::from_raw(child.id() as i32) {
                let _ = kill_process(pid, Signal::TERM);
            }
            if !matches!(child.wait_timeout(Duration::from_secs(1)), Ok(Some(_))) {
                let _ = child.kill();
                child.wait()?;
            }
        }
        return Err(error);
    }
    projects::restrict(file, false, 0o600, &mut String::new())
}

pub(super) fn paths(home: &Path, cwd: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let resolve = |name: &str, default: PathBuf| {
        std::path::absolute(
            cwd.join(
                env::var_os(name)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or(default),
            ),
        )
    };
    let root = resolve("CODEX_HOME", home.join(".codex"))?;
    let file = resolve("CODEX_CONFIG_PATH", root.join("config.toml"))?;
    if !home.is_absolute()
        || [home, &root, &file].iter().any(|p| p.to_str().is_none())
        || root == home
        || root.parent().is_none()
    {
        return Err(Error::other("Invalid Codex paths"));
    }
    Ok((root, file))
}

pub(super) fn configure(home: &Path) -> io::Result<String> {
    let (root, file) = paths(home, &env::current_dir()?)?;
    let edits = defaults(home)?;
    let mut restricted = String::new();
    if root.try_exists()? || root.is_symlink() {
        projects::restrict(&root, true, 0o700, &mut restricted)?;
    }
    if file.try_exists()? || file.is_symlink() {
        projects::restrict(&file, false, 0o600, &mut String::new())?;
    }
    DirBuilder::new().recursive(true).mode(0o700).create(
        file.parent()
            .ok_or_else(|| Error::other("Invalid config path"))?,
    )?;
    update(home, &root, &file, edits, Duration::from_secs(120))?;
    let mut report = format!(
        "configured Codex defaults in {}{restricted}",
        file.display()
    );
    projects::protect(&root, &mut report)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_only_after_reading_the_matching_user_version() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path();
        let root = home.join(".codex");
        let file = root.join("config.toml");
        let repo = home.join("projects/repo");
        fs::create_dir_all(repo.join(".git"))?;
        let replies = [
            json!({"id":0,"result":{}}),
            json!({"method":"notice"}),
            json!({"id":2,"result":{"layers":[
                {"name":{"type":"system","file":file},"config":{},"version":"system"},
                {"name":{"type":"user","file":file},"config":{"projects":{(repo.to_str().unwrap()):{"trust_level":"untrusted"}}},"version":"user"}
            ]}}),
            json!({"id":1,"result":{}}),
        ];
        let mut input = Vec::new();
        for reply in replies {
            send(&mut input, reply)?;
        }
        let mut out = Vec::new();
        exchange(&mut out, input.as_slice(), home, &root, &file, Vec::new())?;
        let commands: Vec<Value> = out
            .as_slice()
            .lines()
            .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
            .collect();
        assert_eq!(commands.len(), 4);
        assert_eq!(
            commands[3]["params"],
            json!({"filePath":file,"expectedVersion":"user","edits":[]})
        );
        for bad in [
            "not json",
            r#"{"id":1,"result":{}}"#,
            r#"{"id":2,"result":{}}"#,
            r#"{"id":2,"error":{"message":"private"}}"#,
        ] {
            let mut out = Vec::new();
            let input = format!("{{\"id\":0,\"result\":{{}}}}\n{bad}\n");
            let failure =
                exchange(&mut out, input.as_bytes(), home, &root, &file, Vec::new()).unwrap_err();
            assert!(!failure.to_string().contains("private"));
            assert!(!String::from_utf8_lossy(&out).contains("batchWrite"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod server_tests {
    use super::*;

    fn fixture(home: &Path, stage: &str, limit: Duration) -> io::Result<()> {
        let root = home.join("custom");
        fs::create_dir_all(&root)?;
        let file = root.join("config.toml");
        fs::write(&file, "# preserved\n")?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
        let binary = home.join("codex");
        fs::write(
            &binary,
            r#"#!/bin/sh
set -eu
test "$*" = app-server
cd "$CODEX_HOME"
stop() {
  trap 'echo terminated > terminated' TERM
  echo $$ > pid
  while :; do /bin/sleep 0.05; done
}
read -r init
case "$stage" in
  malformed) echo '{"id":"bad"}'; exit 0 ;;
  failed) echo 'private-value' >&2; exit 17 ;;
  initialize) stop ;;
esac
echo '{"id":0,"result":{}}'
read -r initialized
read -r request
echo '{"id":2,"result":{"layers":[]}}'
read -r write
printf '%s\n' "$write" > request.json
echo '{"id":1,"result":{}}'
if [ "$stage" = batch ]; then stop; fi
if read -r extra; then exit 3; fi
echo '# updated' > config.toml
"#,
        )?;
        // A concurrent fork can briefly retain a writable descriptor for the script.
        let mut command = Command::new("/bin/sh");
        command.arg(binary).env_clear().env("stage", stage);
        write_config(
            command,
            home,
            &root,
            &file,
            vec![edit("example", json!(true), "upsert")],
            limit,
        )
    }

    #[test]
    fn app_server_finishes_writing_before_returning_private_config() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        fixture(tmp.path(), "success", Duration::from_secs(5))?;
        let root = tmp.path().join("custom");
        let file = root.join("config.toml");
        assert_eq!(fs::read_to_string(&file)?, "# updated\n");
        assert_eq!(fs::metadata(&file)?.mode() & 0o777, 0o600);
        let request: Value = serde_json::from_slice(&fs::read(root.join("request.json"))?)?;
        assert_eq!(
            request,
            json!({"id":1,"method":"config/batchWrite","params":{"filePath":file,"edits":[{"keyPath":"example","value":true,"mergeStrategy":"upsert"}]}})
        );
        Ok(())
    }

    #[test]
    fn malformed_replies_and_failed_servers_preserve_the_previous_file() -> io::Result<()> {
        for stage in ["malformed", "failed"] {
            let tmp = tempfile::tempdir()?;
            let error = fixture(tmp.path(), stage, Duration::from_secs(5))
                .unwrap_err()
                .to_string();
            assert!(!error.contains("private-value"));
            if stage == "malformed" {
                assert!(
                    error.contains("Codex configuration request failed"),
                    "{error}"
                );
            } else {
                assert!(error.contains("17"), "{error}");
            }
            let file = tmp.path().join("custom/config.toml");
            assert_eq!(fs::read_to_string(&file)?, "# preserved\n");
            assert_eq!(fs::metadata(&file)?.mode() & 0o777, 0o644);
        }
        Ok(())
    }

    #[test]
    fn timeout_escalates_and_reaps_before_and_after_write_acknowledgement() -> io::Result<()> {
        for stage in ["initialize", "batch"] {
            let tmp = tempfile::tempdir()?;
            let err = fixture(tmp.path(), stage, Duration::from_millis(500)).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::TimedOut);
            assert!(err.to_string().contains("timed out after 500ms"));
            let root = tmp.path().join("custom");
            assert_eq!(root.join("request.json").exists(), stage == "batch");
            assert!(root.join("terminated").exists());
            let pid = fs::read_to_string(root.join("pid"))?;
            assert!(
                !Command::new("/bin/kill")
                    .args(["-0", pid.trim()])
                    .output()?
                    .status
                    .success()
            );
            let file = root.join("config.toml");
            assert_eq!(fs::read_to_string(&file)?, "# preserved\n");
            assert_eq!(fs::metadata(file)?.mode() & 0o777, 0o644);
        }
        Ok(())
    }
}
