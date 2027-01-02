//! Live permissions supplied by server composition on the caller's transaction.
use crate::{app::inference::contracts::InferenceError, core::events::Reply};
use sqlx::{Postgres, Transaction};
use std::sync::OnceLock;
use super::tools::LabRead;
use crate::{app::tools::Tool, core::{crypto::Encryption, http::{ApiError, AppState}}};
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
type Grant<'a, T> = Reply<'a, Result<T, InferenceError>>;

pub(crate) struct Access {
    pub read: for<'a> fn(&'a mut Tx<'_>, i32, &'static Tool) -> Grant<'a, (i32, i32)>,
    pub sources: for<'a> fn(&'a mut Tx<'_>, i32, bool) -> Grant<'a, ()>,
    pub execute: for<'a> fn(&'a mut Tx<'_>) -> Grant<'a, ()>,
    pub cancel: for<'a> fn(&'a mut Tx<'_>, i32) -> Grant<'a, Cancellation>,
    pub catalogue: for<'a> fn(&'a mut Tx<'_>, &'a AppState, i32, &'a str)
        -> Reply<'a, Result<(Vec<Value>, BTreeSet<&'static str>), ApiError>>,
    pub approval: for<'a> fn(&'a mut Tx<'_>, Uuid, i32, i32, &'a str)
        -> Reply<'a, Result<Option<(i32, i32, bool, String)>, sqlx::Error>>,
    pub context_key: for<'a> fn(&'a mut Tx<'_>, Uuid, i32, &'a str)
        -> Reply<'a, Result<Option<String>, sqlx::Error>>,
    pub verify: for<'a> fn(&'a mut Tx<'_>, &'a Encryption, Permit<'a>, Step<'a>)
        -> Reply<'a, Result<bool, sqlx::Error>>,
}

pub(crate) static ACCESS: OnceLock<Access> = OnceLock::new();

pub(super) fn access() -> &'static Access {
    #[cfg(test)]
    crate::modules::bind_tool_access();
    ACCESS.get().expect("lab access bound at startup")
}

pub(crate) struct Cancellation {
    pub manager: i32,
    pub hash: [u8; 32],
}

/// The journal must distinguish a new effect from settlement of an existing one.
pub(crate) enum Step<'a> {
    Dispatch,
    Continue,
    Finish { receipt: &'a Value, success: bool },
}

pub(crate) struct Permit<'a> {
    pub id: Uuid,
    pub agent: i32,
    pub name: &'a str,
    pub context_key: &'a str,
    pub runtime: &'a str,
    pub configuration: &'a Value,
    pub input: &'a Value,
}

impl LabRead {
    pub(crate) async fn account(
        self,
        db: &mut Tx<'_>,
        agent: i32,
    ) -> Result<(i32, i32), InferenceError> {
        let account = (access().read)(db, agent, self.tool()).await?;
        if self.requires_sources() {
            Self::inspect(db, agent).await?
        }
        Ok(account)
    }

    pub(crate) async fn inspect(db: &mut Tx<'_>, agent: i32) -> Result<(), InferenceError> {
        (access().sources)(db, agent, false).await
    }
    pub(crate) async fn sources(db: &mut Tx<'_>, agent: i32) -> Result<bool, InferenceError> {
        match (access().sources)(db, agent, true).await {
            Ok(()) => Ok(true),
            Err(InferenceError::Forbidden) => Ok(false),
            Err(e) => Err(e),
        }
    }
}
