//! Durable link from the native Deep claim to one Code workspace and role.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    app::{
        code::checkout::{self, CheckoutError, CheckoutFence, CheckoutScope},
        harness::contracts::InferenceError,
    },
    core::params::crypto::Encryption,
};

use super::deep_text_admission::{canonical_history, native_target};

pub(super) const FIELD: &str = "rust_checkout";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckoutBinding {
    pub(super) workspace: Uuid,
    pub(super) role: Option<i32>,
    pub(super) fence: CheckoutFence,
}

impl CheckoutBinding {
    pub(super) async fn admit(
        tx: &mut Transaction<'_, Postgres>,
        scope: CheckoutScope,
        encryption: &Encryption,
    ) -> Result<Self, InferenceError> {
        let fence = checkout::admit(tx, scope, encryption)
            .await
            .map_err(rejection)?;
        Ok(Self {
            workspace: scope.workspace,
            role: scope.role,
            fence,
        })
    }

    pub(super) fn target(&self, agent: i32) -> Value {
        let mut target = native_target(agent, "claude_embedded");
        target["metadata"][FIELD] = json!(self);
        target
    }

    pub(super) fn read(
        target: &Value,
        agent: i32,
        bound: bool,
        workspace: Option<Uuid>,
    ) -> Result<Option<Self>, InferenceError> {
        let marker = target["metadata"].get(FIELD);
        match (bound, workspace, marker) {
            (false, None, None) => Ok(None),
            (true, Some(workspace), Some(value)) => {
                let binding: Self =
                    serde_json::from_value(value.clone()).map_err(|_| InferenceError::Forbidden)?;
                let expected = match canonical_history::source(target, agent)? {
                    Some(source) => canonical_history::with_source(binding.target(agent), source),
                    None => binding.target(agent),
                };
                if binding.workspace != workspace || expected != *target {
                    return Err(InferenceError::Forbidden);
                }
                Ok(Some(binding))
            }
            _ => Err(InferenceError::Forbidden),
        }
    }

    pub(super) fn scope(&self, room: Uuid, agent: i32, requester: i32) -> CheckoutScope {
        CheckoutScope {
            workspace: self.workspace,
            room,
            agent,
            requester,
            role: self.role,
        }
    }
}

pub(super) fn rejection(error: CheckoutError) -> InferenceError {
    match error {
        CheckoutError::Forbidden | CheckoutError::Changed => InferenceError::Forbidden,
        CheckoutError::Unavailable => {
            InferenceError::Unavailable("The authorized checkout is unavailable.")
        }
        CheckoutError::Storage => InferenceError::Storage,
    }
}
