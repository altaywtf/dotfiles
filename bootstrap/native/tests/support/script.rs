use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

pub fn executable(path: &Path, script: &str) -> io::Result<()> {
    // A concurrent fork can inherit a writable descriptor until exec. Only
    // the isolated install process may open the final executable for writing.
    let mut source = tempfile::NamedTempFile::new()?;
    source.write_all(script.as_bytes())?;
    let status = Command::new("/usr/bin/install")
        .env_clear()
        .args(["-m", "755"])
        .arg(source.path())
        .arg(path)
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "install {}: {status}",
            path.display()
        )));
    }
    Ok(())
}
