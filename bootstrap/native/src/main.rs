use std::process::ExitCode;

fn main() -> ExitCode {
    match dotfiles::run() {
        Ok(name) => {
            println!("{name}");
            ExitCode::SUCCESS
        }
        Err((code, error)) => {
            if !error.is_empty() {
                eprintln!("{error}");
            }
            ExitCode::from(code)
        }
    }
}
