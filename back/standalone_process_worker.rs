//! Poll the native Process queue and finish each in-progress DB step on shutdown.

use std::{sync::Arc, time::{Duration, Instant}};

use galaris_database::{PgPool, Settings};
use galaris_params::ParameterEncryption;
use galaris_process::remote_python::RemotePythonRunner;
use tokio::sync::oneshot::{Receiver, error::TryRecvError};

const POLL_DELAY: Duration = Duration::from_millis(150);

pub async fn run(
    pool: PgPool, settings: Settings, runner: Option<Arc<RemotePythonRunner>>,
    encryption: Option<Arc<ParameterEncryption>>, mut stop: Receiver<()>,
) {
    let mut next_delivery = Instant::now();
    loop {
        if !matches!(stop.try_recv(), Err(TryRecvError::Empty)) {
            return;
        }
        // Keep private prompts moving even while the execution queue is busy.
        if Instant::now() >= next_delivery {
            let delay = match crate::process_chat_choice_delivery::deliver_one(&pool).await {
                Ok(_) => POLL_DELAY,
                Err(error) => {
                    eprintln!("Standalone Process choice delivery failed: {}", settings.diagnostic(&error));
                    Duration::from_secs(2)
                }
            };
            next_delivery = Instant::now() + delay;
            if !matches!(stop.try_recv(), Err(TryRecvError::Empty)) {
                return;
            }
        }
        let delay = match galaris_process::execution_run::step_with_capabilities(
            &pool, runner.as_deref(), encryption.as_deref(),
        ).await {
            Ok(true) => {
                tokio::task::yield_now().await;
                continue;
            }
            Ok(false) => POLL_DELAY,
            Err(error) => {
                eprintln!("Standalone Process step failed: {}", settings.diagnostic(&error));
                Duration::from_secs(2)
            }
        };
        tokio::select! {
            _ = &mut stop => return,
            _ = tokio::time::sleep(delay) => (),
        }
    }
}
