//! Offline backup command. The maintenance launcher owns writer quiescence.

use std::{
    ffi::OsString,
    io::{self, Write},
    path::PathBuf,
};

pub(crate) const COMMAND: &str = "backup";

pub(crate) fn run(args: Vec<OsString>) -> i32 {
    let usage = || {
        eprintln!(
            "Usage: galaris-runtime backup capabilities | backup verify ARCHIVE | backup {{save|restore}} ARCHIVE [--data PATH] [--configuration PATH]"
        );
        2
    };
    let mut args = args.into_iter();
    let Some(operation) = args.next() else {
        return usage();
    };
    if operation == "capabilities" {
        if args.next().is_some() {
            return usage();
        }
        return match writeln!(io::stdout().lock(), "galaris-backup-v1 verify save restore") {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("Could not report backup capabilities: {error}");
                1
            }
        };
    }
    let Some(archive) = args.next() else {
        return usage();
    };
    let archive = PathBuf::from(archive);
    let mut diagnostics = io::stderr().lock();
    let result = if operation == "verify" && args.next().is_none() {
        galaris_backup::verify(&archive, &mut diagnostics)
    } else if operation == "save" || operation == "restore" {
        let mut data = None;
        let mut configuration = None;
        while let Some(flag) = args.next() {
            let Some(path) = args.next().map(PathBuf::from) else {
                return usage();
            };
            match flag.to_str() {
                Some("--data") if data.is_none() => data = Some(path),
                Some("--configuration") if configuration.is_none() => configuration = Some(path),
                _ => return usage(),
            }
        }
        let data = data.unwrap_or_else(|| PathBuf::from("/data"));
        let configuration = configuration.unwrap_or_else(|| PathBuf::from("/installation.env"));
        if operation == "restore" {
            galaris_backup::restore(&archive, &data, &configuration, &mut diagnostics).map(|_| ())
        } else {
            galaris_backup::save(&archive, &data, &configuration, &mut diagnostics)
        }
    } else {
        return usage();
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            drop(diagnostics);
            eprintln!("Backup operation failed: {error}");
            1
        }
    }
}
