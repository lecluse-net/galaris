use super::*;
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::PathBuf,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
};

fn save(root: &Path, payload: &Value) -> io::Result<PathBuf> {
    match fs::DirBuilder::new().mode(0o700).create(root) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(root)?;
    dir.set_permissions(fs::Permissions::from_mode(0o700))?;
    let time = chrono::Utc::now().format("%Y%m%dT%H%M%S-%6f").to_string();
    let path = root.join(format!("update-{time}-{}.json", Uuid::new_v4().simple()));
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    serde_json::to_writer(&mut out, payload)?;
    out.flush()?;
    out.sync_all()?;
    let mut previous = Vec::new();
    for entry in fs::read_dir(root)? {
        let item = entry?;
        let name = item.file_name();
        if item.path() != path
            && item.file_type()?.is_file()
            && name
                .to_str()
                .is_some_and(|s| s.starts_with("update-") && s.ends_with(".json"))
        {
            previous.push(item.path());
        }
    }
    previous.sort_unstable_by(|a, b| b.cmp(a));
    for stale in previous.into_iter().skip(99) {
        if let Err(e) = fs::remove_file(stale)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e);
        }
    }
    dir.sync_all()?;
    Ok(path)
}

pub(super) fn report(root: &Path, id: Option<i32>, progress: &Progress, status: Option<u16>) {
    let location = progress.location;
    let payload = json!({
        "command":"galaris-backend code-editor update", "exit_code":1,
        "version":env!("CARGO_PKG_VERSION"),"connection_id":id,
        "stage":progress.stage,"status":status,
        "details":progress.command.map(|(command,exit)|json!({"command":command,"exit_code":exit})),
        "causes":[{"message":progress.reason,"locations":[{"file":location.file(),"line":location.line()}]}]
    });
    let storage = match save(root, &payload) {
        Ok(path) => path.display().to_string(),
        Err(error) => {
            eprintln!(
                "Update diagnostic storage failed ({:?}); diagnostic follows:\n{payload}",
                error.kind()
            );
            "storage unavailable".into()
        }
    };
    if let Some(id) = id {
        let recovery = match progress.reason {
            "credential_missing" => "Restore the existing managed editor credential from backup.",
            "native_busy" => "Let active Console operations finish before activating the release.",
            "native_namespaces" => {
                "Check that the SSH account supports editor namespace isolation."
            }
            "legacy_python_missing" => {
                "Restore the legacy uninstaller to finish removing the previous deployment."
            }
            "editor_shutdown" => "Check which managed editor did not stop.",
            _ => "Check the Console configuration and the diagnostic.",
        };
        eprintln!(
            "Code editor for Console connection {id}: update failed during {} ({}). Diagnostic: {storage}. {recovery} Then rerun make update.",
            progress.stage, progress.reason
        );
    } else {
        eprintln!(
            "Unable to enumerate configured code editors. Diagnostic: {storage}. Then rerun make update."
        );
    }
}

#[cfg(test)]
#[path = "../tests/maintenance/diagnostics/mod.rs"]
mod tests;
