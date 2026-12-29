mod hygiene;
mod portable;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const FRAGMENT: &str = "Microsoft/Windows Terminal/Fragments/Dotfiles/terminal.json";
const FONTS: &str = "Microsoft/Windows/Fonts";

#[derive(Deserialize)]
struct Release {
    url: String,
    sha256: String,
    directory: String,
    files: BTreeMap<String, String>,
}

fn pins() -> Result<Release> {
    Ok(serde_json::from_str(include_str!("../../openmono.json"))?)
}

fn fragment(name: &str) -> Result<String> {
    if name.is_empty()
        || name.len() > 64
        || name.starts_with('-')
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("Use a profile name with letters, digits and hyphens".into());
    }
    // Match the original installer's bytes even with a CRLF checkout.
    Ok(include_str!("terminal.json.tmpl")
        .replace("\r\n", "\n")
        .replace("@NAME@", name))
}

fn registration(file: &str) -> Result<String> {
    let style = match file {
        "OpenMonoNerd-BoldItalic.ttf" => "Bold Italic",
        "OpenMonoNerd-Bold.ttf" => "Bold",
        "OpenMonoNerd-Italic.ttf" => "Italic",
        "OpenMonoNerd-Regular.ttf" => "Regular",
        _ => return Err(format!("Unknown font: {file}").into()),
    };
    Ok(format!("OpenMono Nerd {style} (TrueType)"))
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Also refuse junctions and other reparse points.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn check_directories(local: &Path, path: &Path) -> Result<()> {
    if path != local {
        check_directories(local, path.parent().ok_or("Invalid installation path")?)?;
    }
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() && !linked(&meta) => Ok(()),
        Ok(_) => Err(format!("Expected a real directory: {}", path.display()).into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display()).into()),
    }
}

fn present(path: &Path, check: bool) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() && !linked(&meta) => Ok(true),
        Ok(_) => Err(format!("Expected a regular file: {}", path.display()).into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound && !check => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display()).into()),
    }
}

fn verify(path: &Path, hash: &str) -> Result<()> {
    if hex::encode(Sha256::digest(fs::read(path)?)) != hash {
        return Err(format!(
            "{} failed SHA-256 verification; review before applying",
            path.display()
        )
        .into());
    }
    Ok(())
}

trait Windows {
    fn download(&self, url: &str, archive: &Path) -> Result<()>;
    fn extract(&self, archive: &Path, stage: &Path, members: &[String]) -> Result<()>;
    fn registered(&self, name: &str, path: &Path) -> Result<bool>;
    fn register(&self, name: &str, path: &Path) -> Result<()>;
}

fn terminal(
    windows: &impl Windows,
    local: &Path,
    name: &str,
    check: bool,
    release: &Release,
) -> Result<()> {
    let text = fragment(name)?;
    let target = local.join(FRAGMENT);
    check_directories(local, target.parent().unwrap())?;
    check_directories(local, &local.join(FONTS))?;
    let installed = present(&target, check)?;
    if installed && fs::read(&target)? != text.as_bytes() {
        return Err(format!(
            "{} differs; review it and move it outside Fragments before applying",
            target.display()
        )
        .into());
    }

    let fonts = local.join(FONTS).components().collect::<PathBuf>();
    let mut missing = Vec::new();
    let mut registrations = Vec::new();
    for (file, hash) in &release.files {
        let label = registration(file)?;
        let path = fonts.join(file);
        if present(&path, check)? {
            verify(&path, hash)?;
        } else {
            missing.push((file, hash, path.clone()));
        }
        if !windows.registered(&label, &path)? {
            if check {
                return Err(format!("Missing registration: {label}").into());
            }
            registrations.push((label, path));
        }
    }

    if !missing.is_empty() {
        fs::create_dir_all(&fonts)?;
        let stage = tempfile::Builder::new()
            .prefix(".openmono-")
            .tempdir_in(&fonts)?;
        let archive = stage.path().join("OpenMonoNerd.zip");
        windows.download(&release.url, &archive)?;
        verify(&archive, &release.sha256)?;
        let members: Vec<_> = missing
            .iter()
            .map(|(file, _, _)| format!("{}/{file}", release.directory))
            .collect();
        windows.extract(&archive, stage.path(), &members)?;
        let source = stage.path().join(&release.directory);
        for (file, hash, _) in &missing {
            verify(&source.join(file), hash)?;
        }
        for (file, _, path) in missing {
            fs::hard_link(source.join(file), path)?;
        }
    }
    for (label, path) in registrations {
        windows.register(&label, &path)?;
    }
    if !installed {
        let parent = target.parent().unwrap();
        fs::create_dir_all(parent)?;
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        staged.write_all(text.as_bytes())?;
        staged.persist_noclobber(target)?;
    }
    Ok(())
}

struct Desktop;

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.status()?;
    if !status.success() {
        return Err(format!("{} failed: {status}", cmd.get_program().to_string_lossy()).into());
    }
    Ok(())
}

fn pwsh(script: &str) -> Command {
    let mut cmd = Command::new("pwsh.exe");
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        script,
    ]);
    cmd
}

impl Windows for Desktop {
    fn download(&self, url: &str, archive: &Path) -> Result<()> {
        run(Command::new("curl.exe")
            .args(["-q", "-fsSL", "--max-time", "120", "-o"])
            .arg(archive)
            .arg(url))
    }

    fn extract(&self, archive: &Path, stage: &Path, members: &[String]) -> Result<()> {
        run(Command::new("tar.exe")
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(stage)
            .args(members))
    }

    fn registered(&self, name: &str, path: &Path) -> Result<bool> {
        let status = pwsh(
            r"
            $ErrorActionPreference = 'Stop'
            $key = 'HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Fonts'
            if (!(Test-Path $key)) { exit 3 }
            $fonts = Get-Item $key
            $value = $fonts.GetValue($env:FONT_NAME)
            if ($null -eq $value) { exit 3 }
            if ($fonts.GetValueKind($env:FONT_NAME) -ne 'String' -or
                $value -ne $env:FONT_PATH) { exit 2 }
        ",
        )
        .env("FONT_NAME", name)
        .env("FONT_PATH", path)
        .status()?;
        match status.code() {
            Some(0) => Ok(true),
            Some(3) => Ok(false),
            _ => Err(format!("Check registration of {name}: {status}").into()),
        }
    }

    fn register(&self, name: &str, path: &Path) -> Result<()> {
        run(pwsh(r"
            $ErrorActionPreference = 'Stop'
            $key = 'HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Fonts'
            if (!(Test-Path $key)) { New-Item -Path $key | Out-Null }
            New-ItemProperty -Path $key -Name $env:FONT_NAME -Value $env:FONT_PATH -PropertyType String | Out-Null
        ").env("FONT_NAME",name).env("FONT_PATH",path))
    }
}

fn execute(name: &str, check: bool) -> Result<()> {
    let local = PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default());
    if !cfg!(windows) || !local.is_absolute() {
        return Err("Run from Windows with LOCALAPPDATA set to an absolute path".into());
    }
    run(&mut pwsh(
        "if ($PSVersionTable.PSVersion.Major -ne 7) { exit 1 }",
    ))?;
    terminal(&Desktop, &local, name, check, &pins()?)
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let result = match args.as_slice() {
        [cmd, flag] if cmd == "hygiene" && flag == "--worktrees" => hygiene::run(),
        [cmd, ..] if cmd == "hygiene" => {
            eprintln!("Usage: dotfiles-windows hygiene --worktrees");
            return ExitCode::from(2);
        }
        [flag, target] if flag == "--portable-sources" && !target.is_empty() => {
            portable::stage(Path::new(target))
        }
        [flag, ..] if flag == "--portable-sources" => {
            eprintln!("Usage: dotfiles-windows --portable-sources NEW_DIRECTORY");
            return ExitCode::from(2);
        }
        [name] if !name.is_empty() => execute(name, false),
        [name, flag] if !name.is_empty() && flag == "--check" => execute(name, true),
        _ => {
            eprintln!("Usage: dotfiles-windows NAME [--check]");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
