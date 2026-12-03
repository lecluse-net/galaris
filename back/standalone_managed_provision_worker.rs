//! Drive only the native cold-Codex directory journal in standalone HTTP.

use std::{sync::Arc, time::Duration};

use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{PgPool, Settings};
use galaris_harnesses::{
    managed_provision::{self, Gates, QUEUE_PAGE_SIZE},
    status::{ManagerClient, manager_client},
};
use galaris_params::ParameterEncryption;
use tokio::{sync::oneshot, task::JoinHandle};

const BETWEEN_PAGES: Duration = Duration::from_millis(150);
const BETWEEN_SWEEPS: Duration = Duration::from_secs(2);
const SCAN_LIMIT: Duration = Duration::from_secs(2);
const WORK_LIMIT: Duration = Duration::from_secs(5);

const GATES: Gates = Gates {
    lock_role: |tx, user, role| {
        Box::pin(async move {
            if !lock_effective_privilege(tx, user, role, "AGENT_EDIT").await? {
                return Ok(None);
            }
            let global = lock_effective_privilege(tx, user, role, "AGENT_MANAGE_ALL").await?;
            Ok(Some(global))
        })
    },
    has_task_blocker: |db, agent| {
        Box::pin(galaris_task::harness_selection_guard::has_blocker(
            db, agent,
        ))
    },
};

pub(super) struct Worker {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl Worker {
    pub(super) fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }

    pub(super) async fn wait(&mut self) -> Result<(), String> {
        (&mut self.task).await.map_err(|error| error.to_string())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn start(pool: PgPool, settings: Settings) -> Option<Worker> {
    let encryption = galaris_http::deployment_encryption()?;
    let client = manager_client()?;
    let (stop, halted) = oneshot::channel();
    let task = tokio::spawn(run(pool, settings, encryption, client, halted));
    Some(Worker {
        stop: Some(stop),
        task,
    })
}

async fn run(
    pool: PgPool,
    settings: Settings,
    encryption: Arc<ParameterEncryption>,
    client: ManagerClient,
    mut stop: oneshot::Receiver<()>,
) {
    let mut after = 0;
    let mut delay = BETWEEN_PAGES;
    loop {
        tokio::select! {
            biased;
            _ = &mut stop => return,
            _ = tokio::time::sleep(delay) => {},
        }
        let rows = tokio::select! {
            biased;
            _ = &mut stop => return,
            rows = tokio::time::timeout(SCAN_LIMIT, managed_provision::candidates(&pool, after)) => rows,
        };
        let ids = match rows {
            Ok(Ok(ids)) => ids,
            Ok(Err(error)) => {
                eprintln!(
                    "Standalone Harness directory scan failed: {}",
                    settings.diagnostic(&error)
                );
                delay = BETWEEN_SWEEPS;
                continue;
            }
            Err(_) => {
                delay = BETWEEN_SWEEPS;
                continue;
            }
        };
        for &agent in &ids {
            // A cancelled or timed-out submission can already have an effect.
            // The journal consumes POST entitlement before any network call,
            // so the next sweep may only read its exact receipt.
            let result = tokio::select! {
                biased;
                _ = &mut stop => return,
                result = tokio::time::timeout(
                    WORK_LIMIT,
                    managed_provision::advance(&pool, &client, &encryption, GATES, agent),
                ) => result,
            };
            if let Ok(Err(error)) = result
                && error
                    .as_database_error()
                    .and_then(|error| error.code())
                    .as_deref()
                    != Some("55P03")
            {
                eprintln!(
                    "Standalone Harness directory step failed: {}",
                    settings.diagnostic(&error)
                );
            }
        }
        if ids.len() == QUEUE_PAGE_SIZE {
            after = *ids.last().expect("full page");
            delay = BETWEEN_PAGES;
        } else {
            after = 0;
            delay = BETWEEN_SWEEPS;
        }
    }
}
