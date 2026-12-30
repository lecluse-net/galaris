//! VS Code payload for the signed Console release.
use crate::app::console::{Attachment, StagedRelease, ssh::ReadError};
use serde_json::json;
use std::{fs::File, path::Path};

pub(crate) fn archive(architecture: &str) -> Result<Attachment, ReadError> {
    let path = Path::new("/opt/galaris-editor-runtime").join(format!("{architecture}.tar.gz"));
    let file = File::open(path).map_err(|_| ReadError::InvalidConfiguration)?;
    Attachment::new(file, *b"GALXVS01")
}

pub(crate) fn prepare(release: StagedRelease<'_>, digest: &[u8; 32]) -> Result<(), ReadError> {
    if release.command(&["editor", "prepare"], digest)? != json!({"editor":"prepared"}) {
        return Err(ReadError::Changed);
    }
    for mode in ["read", "edit"] {
        if release.command(&["editor", "preflight", mode], b"")? != json!({"sandbox":"ready"}) {
            return Err(ReadError::Changed);
        }
    }
    Ok(())
}
