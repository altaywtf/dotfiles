use std::process::ExitCode;

fn main() -> ExitCode {
    match dotfiles::run() {
        Ok(name) => {
            println!("{name}");
            ExitCode::SUCCESS
        }
        Err((code, error)) => {
            eprintln!("{error}");
            ExitCode::from(code)
        }
    }
}
