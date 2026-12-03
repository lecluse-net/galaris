//! Qualification driver. The installed launcher does not use this target.

use std::io;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [path] = args.as_slice() else {
        eprintln!("Usage: verify <archive>");
        return ExitCode::from(2);
    };
    let mut stderr = io::stderr().lock();
    if let Err(error) = galaris_backup::verify(Path::new(path), &mut stderr) {
        use io::Write as _;
        let _ = writeln!(stderr, "Backup operation failed: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
