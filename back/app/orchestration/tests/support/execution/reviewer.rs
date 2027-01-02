use crate::app::inference::store::{InferenceStore, approvals};
use serde_json::Value;
use uuid::Uuid;
type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;
use crate::{
    app::{
        inference::contracts::InferenceError,
        messenger::choices,
        services::{authorization_read, team_directory::approval::lock_human_privilege},
    },
    core::{crypto::Encryption, user::Actor},
};
/// Revalidate the live reviewer before reading a receipt as well as before
/// recording a new decision. Services verifies the exact proposal separately.
#[cfg(test)]
pub(crate) async fn authorize_respond(tx: &mut Tx<'_>, actor: &Actor) -> Result<(), &'static str> {
    let role = actor
        .role_id
        .filter(|role| *role > 0 && actor.web_session)
        .ok_or("forbidden")?;
    if lock_human_privilege(tx, actor, role, "PERMISSION_DECIDE")
        .await
        .map_err(|error| error.code())?
    {
        Ok(())
    } else {
        Err("forbidden")
    }
}

#[cfg(test)]
pub(crate) async fn respond(
    tx: &mut Tx<'_>,
    _store: &InferenceStore,
    key: Option<&Encryption>,
    actor: &Actor,
    inference: Uuid,
    wait: Uuid,
    answer: &Value,
) -> Result<(), &'static str> {
    if answer["kind"] == "clarification" {
        // Chat creates clarification interactions only after the Work
        // inference terminates. Its answer opens a new domain attempt.
        return Err("wait_closed");
    }
    if answer["kind"] != "approval" {
        return Err("invalid_request");
    }
    let approved = match answer["decision"].as_str() {
        Some("approve") => true,
        Some("deny") => false,
        _ => return Err("invalid_request"),
    };
    let remember = answer["remember"].as_bool().unwrap_or(false);
    approvals::check_reviewer(tx, inference, wait, actor.user.id, remember).await?;
    let scope = authorization_read::Scope {
        viewer: actor.user.id,
        manage_all: false,
    };
    match Box::pin(authorization_read::answer(
        tx, key, scope, actor, wait, approved, remember,
    ))
    .await
    {
        Ok(Some(true)) => {
            choices::sync_authorizations(tx, Some(wait))
                .await
                .map_err(|_| "storage")?;
            Ok(())
        }
        Ok(Some(false)) => Err("wait_closed"),
        Ok(None) | Err(InferenceError::Forbidden) => Err("forbidden"),
        Err(_) => Err("storage"),
    }
}
