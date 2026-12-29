use std::io::{self, Read, Seek};
use std::process::{Command, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt;

pub(super) struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub(super) fn query(command: &mut Command) -> io::Result<Output> {
    execute(command, true, Duration::from_secs(30))
}

pub(super) fn scan(command: &mut Command) -> io::Result<Option<i32>> {
    execute(command, false, Duration::from_secs(600)).map(|o| o.code)
}

// Anonymous files keep both streams private and avoid hanging on inherited pipe descriptors.
pub(super) fn execute(
    command: &mut Command,
    capture: bool,
    timeout: Duration,
) -> io::Result<Output> {
    let stream = || capture.then(tempfile::tempfile).transpose();
    let stdout = stream()?;
    let stderr = stream()?;
    let sink = |file: &Option<std::fs::File>| match file {
        Some(file) => file.try_clone().map(Stdio::from),
        None => Ok(Stdio::null()),
    };
    let mut child = command
        .stdin(Stdio::null())
        .stdout(sink(&stdout)?)
        .stderr(sink(&stderr)?)
        .spawn()?;
    let status = match child.wait_timeout(timeout) {
        Ok(Some(status)) => status,
        result => {
            let _ = child.kill();
            child.wait()?;
            result?;
            return Err(io::ErrorKind::TimedOut.into());
        }
    };
    fn read(file: Option<std::fs::File>) -> io::Result<String> {
        const LIMIT: u64 = 16 * 1024 * 1024;
        let Some(mut file) = file else {
            return Ok(String::new());
        };
        file.rewind()?;
        let mut text = String::new();
        file.take(LIMIT + 1).read_to_string(&mut text)?;
        if text.len() as u64 > LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(text)
    }
    Ok(Output {
        code: status.code(),
        stdout: read(stdout)?,
        stderr: read(stderr)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_capture_and_discard() {
        let mut command = Command::new("head");
        command.args(["-c", "2097152", "/dev/zero"]);
        let output = query(&mut command).unwrap();
        assert_eq!(output.code, Some(0));
        assert_eq!(output.stdout.len(), 2097152);
        let mut large = Command::new("head");
        large.args(["-c", "16777217", "/dev/zero"]);
        assert_eq!(
            query(&mut large).err().unwrap().kind(),
            io::ErrorKind::InvalidData
        );
        let discarded = execute(&mut large, false, Duration::from_secs(10)).unwrap();
        assert_eq!(discarded.code, Some(0));
        assert!(discarded.stdout.is_empty());
    }
    #[test]
    fn strict_utf8() {
        assert_eq!(
            query(Command::new("printf").arg("report-�.txt"))
                .unwrap()
                .stdout,
            "report-�.txt"
        );
        assert_eq!(
            query(Command::new("printf").arg(r"report-\377.txt"))
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    #[test]
    fn ignores_term() {
        let start = std::time::Instant::now();
        let result = execute(
            Command::new("sh").args(["-c", "trap '' TERM; exec sleep 5"]),
            true,
            Duration::from_millis(150),
        );
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}
