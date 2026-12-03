//! Durable, redacted failure evidence shared by the standalone DbAdmin entry points.

use std::cmp::Reverse;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::panic::Location;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use galaris_database::Settings;
use serde::Serialize;

const ROOT: &str = "/data/update-diagnostics";
const RETAINED_PER_COMMAND: usize = 100;

#[derive(Clone, Copy)]
pub(crate) enum Command {
    PreparedExpansion,
    NativeResume,
    NativeSynchronize,
    CompiledBootstrap,
}

impl Command {
    fn identity(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::PreparedExpansion => ("dbadmin-expand-prepared-upgrade", "prepared expansion", "dbadmin-expansion-"),
            Self::NativeResume => ("dbadmin-resume-native-upgrade", "native upgrade recovery", "dbadmin-recovery-"),
            Self::NativeSynchronize => ("dbadmin-synchronize-native", "native synchronization", "dbadmin-sync-"),
            Self::CompiledBootstrap => ("serve-native-http --bootstrap-compiled", "compiled bootstrap", "dbadmin-bootstrap-"),
        }
    }
}

#[derive(Serialize)]
struct Evidence<'a> {
    command: &'static str,
    stage: &'a str,
    exit_status: u8,
    location: &'a str,
    cause: &'a str,
}

#[track_caller]
pub(crate) fn record(database: &Settings, command: Command, stage: &str, primary: &str) -> String {
    let cause = scrub(database, primary);
    let caller = Location::caller();
    let location = format!("{}:{}", caller.file(), caller.line());
    report(Path::new(ROOT), command, stage, &location, &cause)
}

pub(crate) fn scrub(database: &Settings, message: &str) -> String {
    let variables = std::env::vars_os().filter_map(|(name, value)| {
        Some((name.into_string().ok()?, value.into_string().ok()?))
    });
    let values = secret_values(variables);
    redact(database, message, &values)
}

fn secret_values(variables: impl IntoIterator<Item = (String, String)>) -> Vec<String> {
    variables.into_iter().filter_map(|(name, value)| {
        let name = name.to_ascii_lowercase();
        (!value.is_empty() && ["password", "key", "secret", "token", "credential"]
            .iter().any(|needle| name.contains(needle))).then_some(value)
    }).collect()
}

fn redact(database: &Settings, primary: &str, values: &[String]) -> String {
    // Redact the untruncated message, including any secondary diagnostics.
    database.scrub_secrets_and(primary, values).chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .take(4_000).collect()
}

fn report(directory: &Path, command: Command, stage: &str, location: &str, cause: &str) -> String {
    let (identity, label, prefix) = command.identity();
    let evidence = Evidence { command: identity, stage, exit_status: 1, location, cause };
    let mut error = format!("DbAdmin {label} {stage} at {location}: {cause}");
    if let Err(storage) = save(directory, prefix, &evidence) {
        error.push_str(&format!("\nDbAdmin diagnostic storage failed ({:?})", storage.kind()));
    }
    error
}

fn save(directory: &Path, prefix: &str, evidence: &Evidence<'_>) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(directory) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    let metadata = directory.symlink_metadata()?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o777 != 0o700 {
        return Err(io::Error::other("invalid DbAdmin diagnostic directory"));
    }
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?.as_nanos();
    let stem = format!("{prefix}{stamp:020}-{}", std::process::id());
    let staging = directory.join(format!(".{stem}.part"));
    let destination = directory.join(format!("{stem}.json"));
    let mut output = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&staging)?;
    let written = (|| {
        serde_json::to_writer(&mut output, evidence)?;
        output.write_all(b"\n")?;
        output.sync_all()?;
        fs::rename(&staging, destination)?;
        File::open(directory)?.sync_all()?;
        let mut history: Vec<_> = fs::read_dir(directory)?.collect::<Result<_, _>>()?;
        history.retain(|entry| entry.file_name().to_str().is_some_and(|name| {
            name.starts_with(prefix) && name.ends_with(".json")
        }));
        history.sort_unstable_by_key(|entry| Reverse(entry.file_name()));
        for stale in history.into_iter().skip(RETAINED_PER_COMMAND) {
            if let Err(error) = fs::remove_file(stale.path())
                && error.kind() != io::ErrorKind::NotFound
            {
                return Err(error);
            }
        }
        Ok(())
    })();
    if written.is_err() {
        let _ = fs::remove_file(staging);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_evidence_redacts_values_before_filtering_and_truncating() {
        let database = Settings::new("synthetic-db".into(), 5432, "db".into(), "test".into(), "space db!".into(), 1, 1);
        let values = secret_values([
            ("API_TOKEN".into(), "longer".into()),
            ("PRIVATE_KEY".into(), "longer-key".into()),
            ("OTHER_CREDENTIAL".into(), "db!".into()),
            ("APP_ENV".into(), "dev".into()),
            ("EMPTY_PASSWORD".into(), String::new()),
        ]);
        let cause = redact(&database, "dev\r longer-key longer space db! space%20db%21\nrecovered", &values);
        assert_eq!(cause, "dev *** *** *** ***\nrecovered");
        let long = redact(&database, &format!("{}longer-key", "ü".repeat(3_999)), &values);
        assert_eq!(long.chars().count(), 4_000);
        assert!(long.ends_with('*'));
    }

    #[test]
    fn evidence_storage_failure_keeps_the_primary_and_the_cleanup_cause() {
        let error = report(Path::new("/dev/null"), Command::CompiledBootstrap, "atlas_apply", "synthetic.rs:42",
            "primary synthetic failure\nsecondary synthetic rollback failure");
        assert!(error.starts_with("DbAdmin compiled bootstrap atlas_apply at synthetic.rs:42: primary synthetic failure"));
        assert!(error.contains("secondary synthetic rollback failure"));
        assert!(error.contains("DbAdmin diagnostic storage failed"));
    }
}
