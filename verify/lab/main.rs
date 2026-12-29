//! Standalone so ordinary Cargo test and clippy runs never build the lab.
mod fixture;

use std::fs::File;
use std::io::{self, Error, Write};
use std::path::PathBuf;
use std::process::ExitCode;

const WORKLOADS: [&str; 4] = [
    "clean-install",
    "repeat-apply",
    "runtime-repair",
    "update-recovery",
];
type Samples = [u128; 5];

fn summary(mut samples: Samples) -> (u128, u128, u128) {
    samples.sort_unstable();
    (samples[2], samples[0], samples[4])
}

fn regressed(before: u128, after: u128) -> bool {
    after * 10 > before * 11
}

fn measurement(samples: Samples) -> String {
    let (median, min, max) = summary(samples);
    format!(r#"{{"samples_us":{samples:?},"median_us":{median},"min_us":{min},"max_us":{max}}}"#)
}

fn run() -> io::Result<ExitCode> {
    let mut args = std::env::args().skip(1);
    let tmp = PathBuf::from(args.next().unwrap()).canonicalize()?;
    let control = args.next().unwrap();
    let control = match control.as_str() {
        "" => "none",
        "lost-backup" | "delay" => &control,
        _ => return Err(Error::other("invalid control")),
    };
    let output = std::env::var_os("MIGRATION_LAB_OUTPUT").map(PathBuf::from);
    if let Some(path) = &output
        && (!path.is_absolute() || path.try_exists()?)
    {
        return Err(Error::other("expected a fresh absolute output path"));
    }
    let lab = fixture::Lab::prepare(&tmp)?;
    println!(
        "Runtime fixture: native version probe for profile Node {}",
        lab.node
    );
    let mut samples = [[[0; 5]; 4]; 2];
    for i in 0..5 {
        // Alternate which executable goes first on this runner.
        for side in [i % 2, 1 - i % 2] {
            let name = ["baseline", "candidate"][side];
            println!("{name} {}/5", i + 1);
            let home = tmp.join(format!("{name}-{i}"));
            std::fs::create_dir(&home)?;
            let times = lab.measure(&home, side == 1, if side == 1 { control } else { "none" })?;
            for (row, time) in samples[side].iter_mut().zip(times) {
                row[i] = time;
            }
            std::fs::remove_dir_all(home)?;
        }
    }
    println!("BEHAVIOR passed");
    let mut failed = false;
    let mut rows = Vec::new();
    for (i, workload) in WORKLOADS.iter().enumerate() {
        let baseline = samples[0][i];
        let candidate = samples[1][i];
        let before = summary(baseline).0;
        let after = summary(candidate).0;
        let delta = (after as f64 / before as f64 - 1.0) * 100.0;
        let slow = regressed(before, after);
        rows.push(format!(
            r#"    "{workload}":{{"baseline":{},"candidate":{},"change_pct":{delta:.2},"regression":{slow}}}"#,
            measurement(baseline), measurement(candidate)
        ));
        println!("BENCHMARK {workload}: {before} -> {after} us ({delta:+.2}%)");
        if slow {
            eprintln!("BENCHMARK regression: {workload} exceeds 10%");
            failed = true;
        }
    }
    if let Some(path) = output {
        // Only constants, numeric measurements, digests and dotted versions
        // may reach the CI artifact. Never serialize the process environment.
        for version in [lab.mise.as_str(), lab.chezmoi, lab.node] {
            if !version.split('.').all(|s| s.parse::<u32>().is_ok()) {
                return Err(Error::other("invalid tool version"));
            }
        }
        writeln!(
            File::create_new(path)?,
            r#"{{
  "platform":"{}","baseline":"{}","candidate_sha256":"{}",
  "mise":"{}","chezmoi":"{}","node":"{}","control":"{control}",
  "release_download_us":{},
  "workloads":{{
{}
  }}
}}"#,
            lab.platform,
            fixture::BASELINE,
            lab.candidate_digest,
            lab.mise,
            lab.chezmoi,
            lab.node,
            lab.download_us,
            rows.join(",\n")
        )?;
    }
    Ok(if failed {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}

fn main() -> ExitCode {
    let mut args = std::env::args_os();
    if PathBuf::from(args.next().unwrap()).ends_with("node") {
        if args.eq(["--version"]) {
            println!("v{}", fixture::version("node"));
            return ExitCode::SUCCESS;
        }
        return ExitCode::FAILURE;
    }
    run().unwrap_or_else(|e| {
        eprintln!("BEHAVIOR or setup failed: {e}");
        ExitCode::FAILURE
    })
}

#[test]
fn compare_medians_and_report_full_range() {
    let (median, min, max) = summary([101, 95, 999, 100, 92]);
    assert_eq!((median, min, max), (100, 92, 999));
    assert!(!regressed(median, 110));
    assert!(regressed(median, 111));
}
