use crate::app::process::capabilities::external as events;
use super::{client::Error, configuration};
use std::sync::Arc;

impl From<Error> for events::Failure {
    fn from(error: Error) -> Self {
        Self {
            code: error.code,
            retryable: error.retryable,
            webhook_attempted: error.webhook_attempted,
        }
    }
}

pub fn subscribe() {
    events::register(super::SERVICE_CODE);
    events::HEALTH.subscribe(|(state, headers)| Box::pin(super::health::check(state, headers)))
        .expect("unique external health responder");
    events::SETTINGS.subscribe(|()| Box::pin(async {
        events::Keys { callback_header: "PROCESS_N8N_CALLBACK_AUTH_HEADER", api: configuration::API_SETTINGS, launch: configuration::LAUNCH_SETTINGS }
    })).expect("unique external settings responder");
    events::START.subscribe(|request| Box::pin(start(request)))
        .expect("unique external launch responder");
    events::OPEN.subscribe(|(key, settings)| Box::pin(async move {
        let engine = Arc::new(configuration::prepare_discovery(key, settings)?);
        let session = events::Engine::new(engine.timeout());
        let discover = engine.clone();
        session.discover.subscribe(Box::new(move |()| {
            let engine = discover.clone();
            Box::pin(async move { engine.sync_definitions().await.map_err(Into::into) })
        })).ok()?;
        let status = engine.clone();
        session.status.subscribe(Box::new(move |(workflow, id)| {
            let engine = status.clone();
            Box::pin(async move { engine.correlated_status(workflow, id).await.map_err(Into::into) })
        })).ok()?;
        let read = engine.clone();
        session.read.subscribe(Box::new(move |run| {
            let engine = read.clone();
            Box::pin(async move { engine.get_run(run).await.map_err(Into::into) })
        })).ok()?;
        session.cancel.subscribe(Box::new(move |run| {
            let engine = engine.clone();
            Box::pin(async move { engine.cancel_run(run).await.map_err(Into::into) })
        })).ok()?;
        Some(session)
    })).expect("unique external session responder");
}

async fn start(request: events::Launch<'_>) -> Result<events::Deliver, events::Failure> {
    let engine = configuration::prepare_launch(request.encryption, request.settings, request.host)?;
    let prepared = engine.prepare_start(request.workflow, &request.run).await?;
    Ok(Box::new(move |input, files| Box::pin(async move {
        engine.deliver_start(prepared, input, files).await.map_err(Into::into)
    })))
}
