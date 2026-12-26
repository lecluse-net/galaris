//! Agent-facing Skill packages. Reuse the browser's canonical descriptors
//! and the Skill domain's pinned storage under a live catalogue lease.
use super::{
    console_browser::native::{self, extra},
    documentation_navigation as nav, documentation_read,
};
use crate::{
    app::{
        harness::contracts::InferenceError, services::native_capabilities as caps, skill::files,
    },
    core::http::ApiError,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};

use extra::{package_descriptor, skill_file};
pub(crate) mod search;
#[cfg(test)]
mod tests;

const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Skill resource arguments.");
const BINARY_LIMIT: u64 = 512 * 1024;

pub(super) fn collection() -> Value {
    native::folder("skill")
}

fn route(uri: &str) -> Result<Vec<String>, InferenceError> {
    let ("skill", parts) = extra::parse_path(uri).map_err(|_| INVALID)? else {
        return Err(INVALID);
    };
    let code = match parts.first().map(String::as_str) {
        Some("personnal") => {
            if let Some(owner) = parts.get(1) {
                extra::positive(owner).map_err(|_| INVALID)?;
            }
            parts.get(2)
        }
        Some(group) if group.starts_with('_') => {
            if parts.len() != 1 {
                return Err(INVALID);
            }
            if group != "_uncategorized" {
                extra::positive(group.strip_prefix("_category-").ok_or(INVALID)?)
                    .map_err(|_| INVALID)?;
            }
            None
        }
        _ => parts.first(),
    };
    if code.is_some_and(|s| !files::valid_code(s)) {
        return Err(INVALID);
    }
    Ok(parts)
}

fn failure(error: ApiError) -> InferenceError {
    match error.status().as_u16() {
        409 => InferenceError::Unavailable("Skill catalogue is changing."),
        422 => INVALID,
        500.. => InferenceError::Storage,
        _ => InferenceError::Forbidden,
    }
}

async fn catalogue_for(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    parts: &[String],
) -> Result<files::Catalogue, InferenceError> {
    // File Sharing authorizes the operation. Usage of assigned packages
    // remains possible without a Skills management connection.
    caps::skill_access(tx, agent).await?;
    let owners = caps::resource_owners(tx, agent, "skills").await?;
    let (direct_owner, package) = extra::skill_selection(parts).map_err(failure)?;
    let mut library = files::catalogue(tx, agent, direct_owner, package)
        .await
        .map_err(failure)?;
    if let Some(scope) = owners {
        library
            .packages
            .retain(|p| p.owner.is_none_or(|id| scope.binary_search(&id).is_ok()));
    }
    Ok(library)
}

pub(super) async fn authorize_observation(
    tx: &mut Transaction<'_, Postgres>, agent: i32, root: &str, uris: &[&str],
) -> Result<(), InferenceError> {
    let library = catalogue_for(tx, agent, &route(root)?).await?;
    for uri in std::iter::once(root).chain(uris.iter().copied()) {
        let parts = route(uri)?;
        let (owner, code) = extra::skill_selection(&parts).map_err(failure)?;
        if owner.is_none() && code.is_none() { continue; }
        if !library.packages.iter().any(|p| p.owner == owner && code.is_none_or(|s| s == p.code))
            && !(code.is_none() && library.personal_owner.as_ref().is_some_and(|(id, _)| Some(*id) == owner))
        {
            return Err(InferenceError::Forbidden);
        }
    }
    Ok(())
}

fn content(
    uri: &str,
    parts: &[String],
    library: &files::Catalogue,
    offset: usize,
    limit: usize,
) -> Result<Value, InferenceError> {
    let (owner, package) = if parts.first().is_some_and(|part| part == "personnal") {
        let owner = extra::positive(parts.get(1).ok_or(INVALID)?).map_err(|_| INVALID)?;
        (Some(owner), &parts[2..])
    } else {
        (None, parts)
    };
    let [code, tail @ ..] = package else {
        return Err(INVALID);
    };
    if tail.is_empty() {
        return Err(INVALID);
    }
    let selected = library
        .packages
        .iter()
        .find(|p| p.owner == owner && &p.code == code)
        .ok_or(InferenceError::Forbidden)?;
    let path = tail.join("/");
    let (_, size, text) = selected
        .files_with_types()
        .map_err(failure)?
        .into_iter()
        .find(|(file, _, _)| file == &path)
        .ok_or(InferenceError::Forbidden)?;
    let maximum = if text {
        files::MAX_FILE_SIZE
    } else {
        BINARY_LIMIT
    };
    if size > maximum {
        return Err(InferenceError::InvalidRequest(
            "Skill file exceeds the inline read limit.",
        ));
    }
    let bytes = selected.read_limit(&path, maximum).map_err(failure)?;
    let media = mime_guess::from_path(&path)
        .first_raw()
        .unwrap_or("application/octet-stream");
    if !text {
        return Ok(
            json!({"uri":uri,"encoding":"base64","content":STANDARD.encode(&bytes),
            "start":0,"end":bytes.len(),"total":bytes.len(),"revision":selected.revision,
            "media_type":media,"indexing_status":"excluded"}),
        );
    }
    let source = std::str::from_utf8(&bytes)
        .map_err(|_| InferenceError::InvalidRequest("Invalid UTF-8 Skill file."))?;
    let mut page = nav::json_page(uri, media, source, offset, limit);
    page["revision"] = json!(selected.revision);
    Ok(page)
}

pub(crate) async fn read(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    name: &str,
    args: Map<String, Value>,
) -> Result<Value, InferenceError> {
    let (uri, range, window) = match name {
        "file_read" => {
            let (uri, offset, limit) =
                documentation_read::parse_arguments(args).map_err(|_| INVALID)?;
            (uri, Some((offset, limit)), None)
        }
        "file_info" | "file_list" => {
            let tool = if name == "file_list" {
                nav::Tool::List
            } else {
                nav::Tool::Info
            };
            let (uri, operation) = nav::parse_arguments(tool, args).map_err(|_| INVALID)?;
            let window = match operation {
                nav::Operation::Info => None,
                nav::Operation::List { limit, cursor } => {
                    Some((nav::root_offset(&cursor).map_err(|_| INVALID)?, limit))
                }
            };
            (uri, None, window)
        }
        _ => return Err(INVALID),
    };
    let parts = route(&uri)?;
    let library = catalogue_for(tx, agent, &parts).await?;
    tokio::task::spawn_blocking(move || {
        if let Some((offset, limit)) = range {
            return content(&uri, &parts, &library, offset, limit);
        }
        let (item, mut rows, ancestors) =
            extra::skill_entries(library, parts, window).map_err(failure)?;
        let Some((offset, limit)) = window else {
            return Ok(item);
        };
        let more = rows.len() > limit;
        rows.truncate(limit);
        let mut page = nav::listing(
            &uri,
            rows,
            more,
            more.then(|| offset.saturating_add(limit).to_string()),
        );
        page["ancestors"] = Value::Array(ancestors);
        Ok(page)
    })
    .await
    .map_err(|_| InferenceError::Storage)?
}
