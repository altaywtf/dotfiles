#[path = "support/terminal.rs"]
mod terminal;

use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};
use terminal::{Installer, Registry};

struct Hosted;

fn registry(script: &str, expected: Option<&Path>) -> Vec<u8> {
    let mut command = Command::new("pwsh.exe");
    if let Some(path) = expected {
        command.env("EXPECTED_FONT", path);
    }
    let output = command
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!(
            r"
            $ErrorActionPreference = 'Stop'
            $key = 'HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Fonts'
            {script}
        "
        ))
        .output()
        .unwrap();
    assert!(output.status.success(), "Font registry operation failed");
    output.stdout
}

impl Installer for Hosted {
    fn invoke(&self, local: &Path, check: bool) -> Result<(), String> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dotfiles-windows"));
        command.env("LOCALAPPDATA", local).arg("my-terminal");
        if check {
            command.arg("--check");
        }
        let output = command.output().unwrap();
        if output.status.success() {
            return Ok(());
        }
        assert_eq!(output.status.code(), Some(1));
        Err(String::from_utf8(output.stderr).unwrap().trim().to_owned())
    }

    fn fonts(&self) -> Registry {
        let bytes = registry(
            r"
            $values = @{}
            if (Test-Path -LiteralPath $key) {
                $fonts = Get-Item -LiteralPath $key
                foreach ($name in $fonts.GetValueNames()) {
                    $values[$name] = @{
                        kind = $fonts.GetValueKind($name).ToString()
                        value = $fonts.GetValue($name, $null, 'DoNotExpandEnvironmentNames')
                    }
                }
            }
            ConvertTo-Json -InputObject $values -Depth 5 -Compress
        ",
            None,
        );
        serde_json::from_slice(&bytes).unwrap()
    }

    fn remove_regular(&self, expected: &Path) {
        registry(
            r"
            $name = 'OpenMono Nerd Regular (TrueType)'
            $fonts = Get-Item -LiteralPath $key
            if ($fonts.GetValueKind($name) -ne 'String' -or
                $fonts.GetValue($name) -cne $env:EXPECTED_FONT) { throw 'Unexpected registration' }
            Remove-ItemProperty -LiteralPath $key -Name $name
        ",
            Some(expected),
        );
    }
}

#[test]
#[ignore = "writes HKCU only on a disposable GitHub-hosted Windows runner"]
fn hosted_terminal() {
    assert!(
        env::var("RUNNER_OS").as_deref() == Ok("Windows")
            && cfg!(all(windows, target_env = "msvc", not(debug_assertions))),
        "Use the release executable on a native MSVC runner"
    );
    assert_eq!(env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(
        env::var("DOTFILES_RUNNER_ENVIRONMENT").as_deref(),
        Ok("github-hosted")
    );
    let arch = match env::consts::ARCH {
        "x86_64" => "X64",
        "aarch64" => "ARM64",
        _ => panic!("Unsupported Windows target"),
    };
    assert_eq!(env::var("RUNNER_ARCH").as_deref(), Ok(arch));
    let temp = PathBuf::from(env::var_os("RUNNER_TEMP").unwrap());
    assert!(temp.is_absolute());
    // The runner owns cleanup. Registered files must remain in place until disposal.
    let root = tempfile::tempdir_in(temp).unwrap().keep();
    terminal::verify(&Hosted, &root);
}
