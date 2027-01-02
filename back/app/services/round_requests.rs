//! Typed requests to Conversation. Each operation runs on the caller’s transaction.
use crate::core::events::{Request, Reply};
use uuid::Uuid;
use crate::{core::{crypto::Encryption, user::Actor}, app::inference::contracts::InferenceError};
use super::team_directory::{DirectoryRead, PolicyScope, approval::{HumanDecision, ApprovalProof, DirectoryApprovalProposal}};
use serde_json::Value;
type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

pub(crate) static CANCEL_PARKED_FOR: Request<
    for<'a> fn((&'a mut Tx<'_>, &'a Encryption, &'a Actor, i32, Uuid, Uuid, Uuid, PolicyScope, DirectoryRead)) -> Reply<'a, Result<Option<bool>, InferenceError>>,
> = Request::new("services.cancel_parked_for");

pub(crate) async fn cancel_parked_for(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    actor: &Actor,
    agent_id: i32,
    session_id: Uuid,
    submission_id: Uuid,
    request_id: Uuid,
    scope: PolicyScope,
    read: DirectoryRead,
) -> Result<Option<bool>, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    CANCEL_PARKED_FOR.emit((db, encryption, actor, agent_id, session_id, submission_id, request_id, scope, read)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static CANCELLATION_MATCHES_FOR: Request<
    for<'a> fn((&'a mut Tx<'_>, &'a Encryption, i32, Uuid, Uuid, Uuid, PolicyScope, DirectoryRead)) -> Reply<'a, Result<bool, InferenceError>>,
> = Request::new("services.cancellation_matches_for");

pub(crate) async fn cancellation_matches_for(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    agent: i32,
    session: Uuid,
    submission: Uuid,
    request: Uuid,
    scope: PolicyScope,
    read: DirectoryRead,
) -> Result<bool, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    CANCELLATION_MATCHES_FOR.emit((db, encryption, agent, session, submission, request, scope, read)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static HISTORY_MATCHES_FOR: Request<
    for<'a> fn((&'a mut Tx<'_>, &'a Encryption, i32, Uuid, Uuid, Uuid, PolicyScope, HumanDecision, DirectoryRead)) -> Reply<'a, Result<bool, InferenceError>>,
> = Request::new("services.history_matches_for");

pub(crate) async fn history_matches_for(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    agent: i32,
    session: Uuid,
    submission: Uuid,
    request: Uuid,
    scope: PolicyScope,
    decision: HumanDecision,
    read: DirectoryRead,
) -> Result<bool, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    HISTORY_MATCHES_FOR.emit((db, encryption, agent, session, submission, request, scope, decision, read)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static ANSWER_PARKED_FOR: Request<
    for<'a> fn((&'a mut Tx<'_>, &'a Encryption, &'a Actor, i32, Uuid, Uuid, Uuid, PolicyScope, bool, bool, DirectoryRead)) -> Reply<'a, Result<Option<bool>, InferenceError>>,
> = Request::new("services.answer_parked_for");

pub(crate) async fn answer_parked_for(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    actor: &Actor,
    agent_id: i32,
    session_id: Uuid,
    submission_id: Uuid,
    request_id: Uuid,
    scope: PolicyScope,
    approved: bool,
    remember: bool,
    read: DirectoryRead,
) -> Result<Option<bool>, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    ANSWER_PARKED_FOR.emit((db, encryption, actor, agent_id, session_id, submission_id, request_id, scope, approved, remember, read)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static PARKED_PROPOSAL_FOR: Request<
    for<'a> fn((&'a mut Tx<'_>, &'a Encryption, i32, Uuid, Uuid, Uuid, PolicyScope, Option<i32>, DirectoryRead)) -> Reply<'a, Result<Option<(DirectoryApprovalProposal, Option<ApprovalProof>)>, InferenceError>>,
> = Request::new("services.parked_proposal_for");

pub(crate) async fn parked_proposal_for(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    agent_id: i32,
    session_id: Uuid,
    submission_id: Uuid,
    request_id: Uuid,
    scope: PolicyScope,
    expected_requester: Option<i32>,
    read: DirectoryRead,
) -> Result<Option<(DirectoryApprovalProposal, Option<ApprovalProof>)>, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    PARKED_PROPOSAL_FOR.emit((db, encryption, agent_id, session_id, submission_id, request_id, scope, expected_requester, read)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static RELEASE: Request<
    for<'a> fn((&'a mut Tx<'_>, i32, Uuid, &'a str, &'a Encryption)) -> Reply<'a, Result<bool, sqlx::Error>>,
> = Request::new("services.release");

pub(crate) async fn release(
    db: &mut Tx<'_>,
    agent: i32,
    request: Uuid,
    key: &str,
    encryption: &Encryption,
) -> Result<bool, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    RELEASE.emit((db, agent, request, key, encryption)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(crate) static MANAGED_DEEP_SNAPSHOT: Request<
    for<'a> fn((&'a mut Tx<'_>, &'a Encryption, i32, &'a str, Uuid, Uuid, i32)) -> Reply<'a, Result<Option<Value>, sqlx::Error>>,
> = Request::new("services.managed_deep_snapshot");

pub(crate) async fn managed_deep_snapshot(
    tx: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
    context: &str,
    run: Uuid,
    grant: Uuid,
    token: i32,
) -> Result<Option<Value>, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    MANAGED_DEEP_SNAPSHOT.emit((tx, key, agent, context, run, grant, token)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(crate) static SNAPSHOT: Request<
    for<'a> fn((&'a mut Tx<'_>, i32, &'a str, Uuid, &'a str, &'a str)) -> Reply<'a, Result<Option<Value>, sqlx::Error>>,
> = Request::new("services.snapshot");

pub(crate) async fn snapshot(
    db: &mut Tx<'_>,
    agent: i32,
    context: &str,
    run: Uuid,
    target: &str,
    revision: &str,
) -> Result<Option<Value>, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    SNAPSHOT.emit((db, agent, context, run, target, revision)).await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

pub(crate) static RECOVER: Request<
    for<'a> fn((&'a mut Tx<'_>, &'a Encryption, Uuid, Uuid, Uuid)) -> Reply<'a, Result<DirectoryApprovalProposal, InferenceError>>,
> = Request::new("services.recover");

pub(crate) async fn recover(
    tx: &mut Tx<'_>,
    key: &Encryption,
    session: Uuid,
    submission: Uuid,
    request: Uuid,
) -> Result<DirectoryApprovalProposal, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    RECOVER.emit((tx, key, session, submission, request)).await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static AUTHORIZE_INSPECTION: Request<
    for<'a> fn((&'a mut Tx<'_>, Option<i32>, Option<&'a [i32]>, Uuid, bool, &'a Value)) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("services.authorize_inspection");

pub(crate) async fn authorize_inspection(
        tx: &mut Tx<'_>,
        owner: Option<i32>,
        members: Option<&[i32]>,
        round: Uuid,
        voice: bool,
        content: &Value,
    ) -> Result<(), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    AUTHORIZE_INSPECTION.emit((tx, owner, members, round, voice, content)).await
        .map_err(|_| InferenceError::Storage)?
}
