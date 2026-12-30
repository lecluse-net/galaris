//! Update existing managed editors and report safe per-target diagnostics.
use crate::{
    app::console::{ReleaseTarget, release_targets, Progress},
    core::{http::AppState, params::crypto::Encryption, settings::Settings},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{path::Path, process::ExitCode, sync::Arc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::deployment::update_target;

mod diagnostics;

pub(crate) async fn update_editors(pool: &PgPool, settings: &Settings) -> ExitCode {
    let root = Path::new("/data/update-diagnostics");
    let mut progress = Progress::new();
    progress.stage("enumerate active Console connections");
    let targets = match release_targets(pool).await {
        Ok(targets) => targets,
        Err(error) => {
            progress.reason = if error.as_database_error().is_some() {
                "database query rejected"
            } else {
                "database unavailable"
            };
            diagnostics::report(root, None, &progress, None);
            return ExitCode::FAILURE;
        }
    };
    let encryption = settings
        .encryption_master_key
        .as_deref()
        .filter(|s| !s.is_empty())
        .and_then(|key| Encryption::from_master_key(Some(key), settings.is_dev()).ok())
        .map(Arc::new);
    let state = AppState {
        pool: pool.clone(),
        encryption,
        secure_cookies: true,
        shutdown: CancellationToken::new(),
    };
    maintain(&state, targets, root).await
}

pub(crate) async fn maintain(state: &AppState, targets: Vec<ReleaseTarget>, root: &Path) -> ExitCode {
    let mut status = ExitCode::SUCCESS;
    for target in targets {
        let id = target.id;
        let mut progress = Progress::new();
        match update_target(state, &target, &mut progress).await {
            Ok(None) => continue,
            Ok(Some(Value::Null)) => println!(
                "Code editor for Console connection {id}: no managed galaris-exec editor service."
            ),
            Ok(Some(result)) => {
                let version = result["version"].as_str().unwrap_or("unknown");
                println!("Code editor for Console connection {id}: updated ({version}).");
            }
            Err(error) => {
                diagnostics::report(root, Some(id), &progress, Some(error.status().as_u16()));
                status = ExitCode::FAILURE;
            }
        }
    }
    status
}


#[cfg(test)]
#[path = "tests/maintenance/mod.rs"]
mod tests;
