//! Run from the checkout root with the profile Rust pin:
//! ```sh
//! rust=$(sed -nE 's/^rust = "([^"]+)"$/rust@\1/p' chezmoi/.chezmoitemplates/mise.toml)
//! mkdir -p bootstrap/native/target
//! mise --no-config x "$rust" -- rustc --edition=2024 verify/tooling/main.rs -o bootstrap/native/target/tooling
//! bootstrap/native/target/tooling
//! ```
//! Default: report review leads. Add --fail-on-findings for retirement rehearsals.
//! Exit 1 for findings in that mode, 2 for usage errors or incomplete scans.

mod inventory;

use std::{
    env, fs,
    io::{self, Write},
    process::{Command, ExitCode, Stdio},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// Only these reviewed blobs contain binary artwork or the detector's own
// vocabulary and controls. A changed file is scanned, even at the same path.
// Review the diff before refreshing with `git hash-object --no-filters FILE`.
fn reviewed(path: &str, bytes: &[u8]) -> Result<bool> {
    let expected = match path {
        "assets/banner.png" => "47694f4a5772fc7f72a200d8d3638e7df51c1afb",
        "assets/icon.png" => "a203070785ace147a6bae2f8d912ee40f99358a4",
        "verify/tooling/inventory.rs" => "6222087d3bb40552f1e50525eef726f17a03e9c0",
        "bootstrap/native/tests/tooling.rs" => "e44afcf175c26660c674cf547ce9ab7facfacf75",
        _ => return Ok(false),
    };
    matches_blob(path, bytes, expected)
}

fn matches_blob(path: &str, bytes: &[u8], expected: &str) -> Result<bool> {
    let mut child = Command::new("git")
        .args(["hash-object", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child.stdin.take().unwrap().write_all(bytes)?;
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(format!("could not identify {path:?}").into());
    }
    Ok(str::from_utf8(&output.stdout)?.trim_end() == expected)
}

// Review individual findings against the working bytes, never the index.
// A new match on a different line remains visible even if only the detector changed.
fn reviewed_lines(path: &str, bytes: &[u8]) -> Result<&'static [usize]> {
    let (expected, lines): (&str, &[usize]) = match path {
        // Profile package installation, runtime repair and their assertions.
        ".github/workflows/verify.yml" => (
            "9668ff3bfa7578545c4143d7e0378da17d2bc708",
            &[
                46, 47, 94, 225, 255, 260, 262, 264, 265, 278, 282, 283, 286, 297, 301, 306, 310,
            ],
        ),
        "bootstrap/native/src/agent.rs" => (
            "6afae42da1e81fd552decb5313d2c40f03c73ed7",
            &[
                20, 33, 35, 44, 46, 91, 92, 101, 105, 128, 130, 131, 135, 143, 144, 146, 161, 199,
                316, 317, 318, 320, 321, 325, 329, 330, 331, 332, 347, 353, 354,
            ],
        ),
        "bootstrap/native/src/transaction/probes.rs" => (
            "a9096f074018bfb45c8cb15c5b43b56768d91a1e",
            &[
                59, 172, 173, 174, 181, 216, 217, 254, 262, 263, 264, 267, 268, 272, 276, 277, 278,
                279, 281, 282, 288, 374, 376, 377, 378, 382, 383, 384, 385, 391, 399, 401, 402,
                418, 426, 427, 428, 481, 482, 483, 490, 524, 525, 526, 527, 528, 529,
            ],
        ),
        "bootstrap/native/src/transaction/runtimes.rs" => (
            "dc16700749ab222e0bf83594af78e61fb825acab",
            &[
                127, 128, 129, 131, 133, 135, 142, 155, 157, 187, 188, 194, 195, 204,
            ],
        ),
        "bootstrap/native/tests/install.rs" => (
            "b4c6490ab1153fff80d5d878037cccde2e8b6768",
            &[
                24, 26, 36, 37, 38, 68, 169, 171, 172, 173, 265, 321, 520, 521, 522,
            ],
        ),
        "bootstrap/native/tests/mise_path_isolation.rs" => (
            "ca11089af91789ea1f182515bd5ddb27eb6f5c48",
            &[24, 50, 51, 52, 53],
        ),
        "bootstrap/native/tests/mise_tasks.rs" => {
            ("36cffa8f2175f2c7046c17751f2f2a3e3d2354f2", &[61, 91])
        }
        "bootstrap/native/tests/repository_checks.rs" => (
            "1f15e031ea1154ed47aefefd5c7c529d3f92bdbb",
            &[
                127, 132, 137, 138, 162, 195, 200, 201, 301, 302, 317, 318, 395,
            ],
        ),
        "bootstrap/native/tests/repository_roles.rs" => (
            "b6006b11adc96a76317d5f9f7e4d0bbdef946e4e",
            &[23, 24, 25, 90, 91],
        ),
        "chezmoi/.chezmoitemplates/darwin/mise.toml" => {
            ("9e82fb145a7f69c9e696add2c7e129cc0b2bd39e", &[2, 3])
        }
        "chezmoi/.chezmoitemplates/mise-tasks.toml" => {
            ("37fd938284510c762ee82cf4786d9f053c5ebaca", &[6])
        }
        "chezmoi/private_dot_config/mise/config.toml.tmpl" => (
            "cd8c0d2727af05250c9eb0dc63ed501a106bcbea",
            &[17, 18, 22, 26],
        ),
        "mise.toml" => ("7ebc7c160f698955b1ad2b0aad706f38a606f79b", &[51]),
        "renovate.json" => (
            "1e602cace752839dadb11465ca2c36b27e1b7eb1",
            &[9, 10, 11, 20, 42, 43, 44, 64, 66, 67, 81],
        ),
        "verify/lab/fixture.rs" => (
            "4860f5a8db8b2ae543f933e610c354e9125f544d",
            &[
                15, 72, 96, 140, 173, 175, 177, 179, 184, 188, 189, 191, 193, 210, 227, 236, 240,
                241, 242, 244, 247, 251, 252, 253, 276, 280, 286, 292, 451, 472, 484, 486, 496,
            ],
        ),
        "verify/lab/main.rs" => (
            "f1db04ee900d3e00069e0a8975582cec37a04a99",
            &[48, 49, 89, 98, 108, 122, 124],
        ),
        // Audit fixtures, history locations, user caches and their cleanup.
        ".gitignore" => ("b6ccb511f5d28b6a39c9de4ddaa48064d7c4b63b", &[4, 15]),
        "audit/secrets/trufflehog-allowlist.json" => {
            ("89972c305903370d0c2ac000e132f7d904b5f027", &[6, 13, 20])
        }
        "bootstrap/native/src/audit/adapters.rs" => (
            "30d91d4e3055c9b5df4b78795d47bbab87071ea2",
            &[250, 251, 252, 264, 265, 266, 287, 288, 542, 628, 654, 660],
        ),
        "bootstrap/native/src/audit/local.rs" => (
            "427b86608f329982ce53d2872bfa0be82e7f0ac5",
            &[109, 110, 112, 113],
        ),
        "bootstrap/native/src/audit/local/files.rs" => (
            "c035338e071f054cd9b27064c5b6300429f643b4",
            &[49, 276, 277, 278, 279, 300],
        ),
        "bootstrap/native/src/audit/repo.rs" => (
            "88198c8d26ad78970c63c85ae45d964c0b31fd31",
            &[345, 347, 362, 363, 367],
        ),
        "bootstrap/native/src/hygiene/cache.rs" => (
            "d477b4d94ab6d2a1ae1a4dbd5caf3c4ab3fc1803",
            &[199, 370, 371, 372],
        ),
        "bootstrap/native/src/hygiene/repositories.rs" => {
            ("0710882dcfc7d71e01060bb09a88817bdb4a1c27", &[396, 482])
        }
        "bootstrap/native/src/hygiene/tests.rs" => (
            "206e8d2e8648695e51f3f18ece24ba3fe1247f79",
            &[341, 351, 367, 376, 377, 610, 615],
        ),
        "bootstrap/native/src/hygiene/tests/worktrees.rs" => {
            ("43c3c1c209da694bedd53f3e751d8e33b43832f7", &[86, 87])
        }
        // Rust require helpers, obsolete job diagnostics and simulated manager output.
        "bootstrap/native/src/darwin.rs" => (
            "dbf9809026ffcc6335e1e48b1e867303c9707150",
            &[23, 63, 113, 152, 173, 192, 198, 203, 280, 300],
        ),
        "bootstrap/native/src/darwin/brew.rs" => {
            ("7ca0d174d5aa244733dceb7d726f781ce69b8d7d", &[431, 459])
        }
        "bootstrap/native/src/darwin/host.rs" => {
            ("749078dd3479ffe7438c5b4f344a56d6ea9e0f6e", &[152])
        }
        "bootstrap/native/src/schedule.rs" => {
            ("8c659d32f657b5c67b6b2b80979c0977cbd6f12d", &[21, 45])
        }
        "bootstrap/native/src/schedule/darwin.rs" => (
            "bd7e7edda344df92b17b60727e516051b7f2b9b0",
            &[9, 28, 88, 95, 97, 99, 109, 111, 132],
        ),
        "bootstrap/native/src/schedule/darwin/status.rs" => {
            ("fb11ed2fcd528459ab2d28ea30fa6f0d5479d29d", &[308])
        }
        "bootstrap/native/src/schedule/linux.rs" => (
            "8f1b7285390bdc4fa6c54da1efe01d4814658140",
            &[22, 45, 54, 193],
        ),
        "bootstrap/native/src/schedule/tests.rs" => (
            "f53b4f6f6174e099a3017d7724ce93b729d3729b",
            &[257, 266, 271, 300, 301, 1124, 1234, 1253, 1254],
        ),
        "bootstrap/native/src/transaction/services.rs" => (
            "8d05a2479cbc7ba75394f77391ee1002312d6c77",
            &[42, 108, 145, 149, 187, 194],
        ),
        "bootstrap/native/tests/consumers.rs" => {
            ("59ebe403c274d0a9412003bfc40ca729f370912e", &[22, 221])
        }
        "bootstrap/native/tests/install/obsolete_repair.rs" => (
            "539184ec08d82241023139e1e7b984abe2bea98c",
            &[76, 140, 145, 154, 180, 206, 233],
        ),
        "verify/lab/managers.rs" => (
            "1cd53a86b762ab693e5a81e46ce3bb0d71a0398a",
            &[
                13, 30, 35, 40, 43, 72, 91, 96, 101, 111, 116, 126, 147, 152, 215, 231, 239, 282,
            ],
        ),
        // Runtime absence checks and profile repair only; keep upgrade commands visible.
        "bootstrap/native/tests/updates.rs" => ("cba4215013369419d5b7daac01f7af0113980967", &[80]),
        "bootstrap/native/tests/caller_converge.rs" => {
            ("2dfea5d20ec5495c59d1685ec3a23d23a00e9b50", &[136])
        }
        "bootstrap/native/tests/caller_bridges.rs" => {
            ("0797d1a958942f3ee2b7b976eb4ca29e74102df5", &[30])
        }
        "bootstrap/native/tests/entry.rs" => ("646ac470b6d5b9d6cbbb58ab15783b2e2e8d9887", &[35]),
        "verify/lab/published.rs" => ("9e3d2687f4751c42b0c23fb9fcb312006a8e678e", &[172, 180]),
        "verify/release.sh" => ("39bbfb5266e4805b26378ddbc178bce759773e99", &[31, 43]),
        "verify/sandbox.sh" => (
            "436e68711314e2a44b65f7352ec84b33f217b915",
            &[
                149, 159, 163, 192, 271, 287, 320, 321, 322, 326, 332, 345, 359, 372, 374,
            ],
        ),
        // Profile guidance, historical recovery notes and ordinary prose.
        "AGENTS.md" => ("5ab7682f4fd80438e6d9ff0fb060d4677d5c78bb", &[19]),
        "CONTRIBUTING.md" => (
            "2bdb80202a06a5eb85735a715ed81bad34594b2e",
            &[62, 64, 65, 69],
        ),
        "chezmoi/.chezmoitemplates/zshenv" => ("80a9e7908679f02908a853348540718dd112df12", &[1]),
        "docs/bootstrap.md" => ("754e8cf3e2cac7a571ff4e74775e90882fbdf923", &[234, 266]),
        "docs/managed-files.md" => (
            "7324bc2c83258a40a377b4cfaaf16ee51cf27e98",
            &[87, 137, 153, 154, 165, 181],
        ),
        "docs/software-updates.md" => ("821a22fc4ce9cab5024ef9c6ae1251a41b64c5e3", &[23, 65]),
        "verify/lab/PUBLISHED.md" => ("dbd5b7cdfb9f3ed68088a7745c08c3b2f890176e", &[81]),
        _ => return Ok(&[]),
    };
    // Restoring automatic promotion changes only the job after these profile checks.
    let restored = path == ".github/workflows/verify.yml"
        && matches_blob(path, bytes, "cda2babc53b62c5fb7318e873494087a4921e938")?;
    Ok(if restored || matches_blob(path, bytes, expected)? {
        lines
    } else {
        &[]
    })
}

fn scan() -> Result<bool> {
    let strict = match env::args_os().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [flag] if flag == "--fail-on-findings" => true,
        _ => return Err("usage: tooling [--fail-on-findings]".into()),
    };
    let files = Command::new("git")
        .args(["ls-files", "-z", "--cached", "--deduplicate", "--full-name"])
        .output()?;
    if !files.status.success() {
        return Err(String::from_utf8_lossy(&files.stderr).into_owned().into());
    }
    let paths = str::from_utf8(&files.stdout)?;
    if !paths
        .split_terminator('\0')
        .any(|path| path == "verify/tooling/main.rs")
        || !std::path::Path::new(".git").try_exists()?
    {
        return Err("run from the checkout root with the audit tracked".into());
    }
    let mut found = false;
    let mut out = io::stdout().lock();
    for path in paths.split_terminator('\0') {
        if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
            return Err(format!("expected a regular file: {path:?}").into());
        }
        let bytes = fs::read(path).map_err(|e| format!("{path:?}: {e}"))?;
        if reviewed(path, &bytes)? {
            continue;
        }
        if bytes.contains(&0) {
            return Err(format!("unexpected NUL in {path:?}").into());
        }
        let text = str::from_utf8(&bytes).map_err(|e| format!("{path:?}: {e}"))?;
        let reviewed = reviewed_lines(path, &bytes)?;
        for (line, kind) in inventory::findings(path, text) {
            if reviewed.contains(&line) {
                continue;
            }
            writeln!(out, "{kind}\t{path:?}:{line}")?;
            found |= kind != "profile-pin";
        }
    }
    out.flush()?;
    Ok(strict && found)
}

fn main() -> ExitCode {
    match scan() {
        Ok(false) => ExitCode::SUCCESS,
        Ok(true) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("tooling: {error}");
            ExitCode::from(2)
        }
    }
}
