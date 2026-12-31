//! A single delegated decision binds its actor, account, target and arguments.
//! Work and bearer-token callers must both prove their authority on replay.
use super::team_directory::{PolicyScope, approval::Action};
use crate::app::{agent::directory::management::Permit, inference::contracts::InferenceError};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid Agent administration arguments.");

#[derive(Clone)]
pub(crate) struct AgentAdminRequest {
    pub(super) action: Action,
    pub(super) arguments: Value,
    authority: [u8; 32],
    pub(super) target: Option<i32>,
    endpoint: Option<Uuid>,
}
impl AgentAdminRequest {
    pub(crate) fn new(
        action: Action,
        arguments: Value,
        authority: [u8; 32],
    ) -> Result<Self, InferenceError> {
        if let Action::Change(op) = action {
            let target =
                crate::app::agent::directory::management::reference_target(op, &arguments)?;
            return Ok(Self {
                action,
                arguments,
                authority,
                target,
                endpoint: None,
            });
        }
        let fields = arguments.as_object().ok_or(INVALID)?;
        let target = arguments["agent_id"]
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or(INVALID)?;
        let endpoint = match action {
            Action::SetHarness if fields.len() == 2 => Some(
                arguments["harness_id"]
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .ok_or(INVALID)?,
            ),
            Action::ResetHarness
                if fields.len() == 1
                    || (fields.len() == 2
                        && matches!(
                            arguments["driver_code"].as_str(),
                            Some("internal" | "claude_embedded")
                        )) =>
            {
                None
            }
            _ => return Err(INVALID),
        };
        Ok(Self {
            action,
            arguments,
            authority,
            target: Some(target),
            endpoint,
        })
    }
    pub(super) fn preview(&self) -> String {
        if let Action::Change(op) = self.action {
            if op == crate::app::services::native_capabilities::Reference::AccountParams {
                // Values may be credentials. An approval may disclose the
                // selector and the affected parameter names, never the bytes.
                let mut public = self.arguments.clone();
                if let Some(params) = public["params"].as_object_mut() {
                    for value in params.values_mut() {
                        if !value.is_null() {
                            *value = json!("•••")
                        }
                    }
                }
                return format!("{} · {}", op.tool().name, public);
            }
            return format!("{} · {}", op.tool().name, self.arguments);
        }
        let choice = self.endpoint.map(|id| id.to_string()).unwrap_or_else(|| {
            self.arguments["driver_code"]
                .as_str()
                .unwrap_or("internal")
                .to_owned()
        });
        format!("Agent #{} → {choice}", self.target.unwrap_or_default())
    }
    pub(super) async fn validate(
        &self,
        db: &mut Tx<'_>,
        agent: i32,
        scope: PolicyScope,
    ) -> Result<(Permit, Value), InferenceError> {
        let query = self
            .action
            .administration()
            .ok_or(InferenceError::Forbidden)?;
        let (service, connection, permit) =
            Permit::authorize_with_mode(db, agent, query, true).await?;
        if (service, connection) != (scope.service_id, scope.connection_id)
            || permit.scope_hash()? != self.authority
        {
            return Err(InferenceError::Forbidden);
        }
        if matches!(self.action, Action::Change(_)) {
            let row = permit
                .reference_state(db, self.target, &self.arguments)
                .await?;
            return Ok((
                permit,
                json!({"authority":self.authority,"reference_before":row}),
            ));
        }
        let revision = if let Some(id) = self.endpoint {
            Some(sqlx::query_scalar::<_,i32>("SELECT revision FROM public.harnesses WHERE id=$1 AND enabled AND deleted_at IS NULL AND driver_code='openai_messages' AND provider_code=driver_code FOR SHARE")
                .bind(id).fetch_optional(&mut **db).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?)
        } else {
            None
        };
        permit.target(db, self.target.ok_or(INVALID)?).await?;
        Ok((
            permit,
            json!({"authority": self.authority,"revision":revision}),
        ))
    }
}
