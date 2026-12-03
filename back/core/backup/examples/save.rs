//! Qualification driver. The installed launcher does not use this target.

use std::{io, path::Path, process::ExitCode};

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [archive, data, configuration] = args.as_slice() else {
        eprintln!("Usage: save <archive> <data> <configuration>");
        return ExitCode::from(2);
    };
    if let Err(error) = galaris_backup::save(
        Path::new(archive), Path::new(data), Path::new(configuration), &mut io::stderr().lock(),
    ) {
        eprintln!("Backup operation failed: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
