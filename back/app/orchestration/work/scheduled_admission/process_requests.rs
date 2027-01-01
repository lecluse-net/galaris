use super::*;
use crate::app::process::capabilities::work as events;

impl From<LaunchError> for events::LaunchError {
    fn from(error: LaunchError) -> Self {
        match error {
            LaunchError::Storage(error) => Self::Storage(error),
            LaunchError::Conflict => Self::Conflict,
            other => Self::Rejected(format!("{other:?}")),
        }
    }
}

pub(crate) fn subscribe() {
    use crate::app::orchestration::work;
    events::WAIT.subscribe(|(tx, parent, agent, run, label, timeout)| Box::pin(async move {
        work::dispatch_process_wait(tx, parent, agent, run, label, timeout).await
            .map_err(|error| match error {
                LaunchError::NotFound => events::LaunchError::NotFound,
                other => other.into(),
            })
    })).expect("unique work wait responder");
    events::RESOLVE.subscribe(|(tx, result)| {
        let events::ProcessResult { run, child, label, status, output, error } = result;
        Box::pin(work::resolve_process_await(tx, work::ProcessResult {
            run, child, label, status, output, error,
        }))
    }).expect("unique work resolution responder");
    events::ORIGIN.subscribe(|(tx, user, role, work, agent, replay)| {
        Box::pin(crate::app::work::lock_process_origin(tx, user, role, work, agent, replay))
    }).expect("unique work origin responder");
    events::INSPECT.subscribe(|(db, ids)| Box::pin(work::inspect_workflow_work_items(db, ids)))
        .expect("unique work detail responder");
    events::QUESTION.subscribe(|(tx, work, agent, id)| Box::pin(request_input(tx, work, agent, id)))
        .expect("unique work question responder");
    events::ANSWER.subscribe(|(tx, work, agent, id, question, response)| {
        Box::pin(answer_input(tx, work, agent, id, question, response))
    }).expect("unique work answer responder");
    events::STATUS.subscribe(|(tx, run, node, work, agent, requester)| {
        Box::pin(crate::app::work::scheduled_status::lock_process_activity(
            tx, run, node, work, agent, requester,
        ))
    }).expect("unique work status responder");
    events::STAGE.subscribe(|(tx, draft)| Box::pin(async move {
        stage_process(tx, draft).await.map_err(Into::into)
    })).expect("unique work reservation responder");
    events::START.subscribe(|(tx, pool, key, draft, work)| Box::pin(async move {
        start_process(pool, tx, key, draft, work).await.map_err(Into::into)
    })).expect("unique work start responder");
    events::RESUME.subscribe(|(tx, pool, key, work, agent, user, question)| Box::pin(async move {
        crate::app::orchestration::work::native_text::input::resume(
            pool, tx, key, work, agent, user, question,
        ).await.map_err(Into::into)
    })).expect("unique work resume responder");
    events::STOP.subscribe(|(tx, work, run, node)| Box::pin(async move {
        stop_process(tx, work, run, node).await.map_err(Into::into)
    })).expect("unique work stop responder");
}
