//! Synthetic fixtures only. Keep a writer open to exercise committed WAL pages.
use std::io::{self, BufRead, BufReader, Error, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

fn sqlite() -> Command {
    let mut cmd = Command::new("sqlite3");
    cmd.args(["-batch", "-bail", "-init", "/dev/null"]);
    cmd
}

pub struct Writer {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Writer {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let mut child = sqlite()
            .arg(path.as_ref())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let output = BufReader::new(child.stdout.take().unwrap());
        Ok(Self { child, output })
    }

    pub fn execute_batch(&mut self, sql: &str) -> io::Result<()> {
        writeln!(self.child.stdin.as_mut().unwrap(), "{sql}\n.print ready")?;
        for line in self.output.by_ref().lines() {
            if line? == "ready" {
                return Ok(());
            }
        }
        Err(Error::other(
            "sqlite3 stopped before completing the fixture",
        ))
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        self.child.wait().unwrap();
    }
}

pub fn restored(path: &Path, query: &str) -> io::Result<String> {
    let output = sqlite()
        .arg("-readonly")
        .arg(path)
        .arg(format!("PRAGMA quick_check; {query}"))
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).map_err(Error::other)?;
    Ok(text
        .strip_prefix("ok\n")
        .expect("quick_check failed")
        .to_owned())
}
