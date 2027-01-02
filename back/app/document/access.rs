//! Live permissions supplied by server composition on the caller's transaction.
use crate::{app::inference::contracts::InferenceError, core::events::Reply};
use sqlx::{Postgres, Transaction};
use std::sync::OnceLock;
use crate::app::tools::{ConversationApproval, Resolution, Tool};

type Tx<'a> = Transaction<'a, Postgres>;
type Grant<'a, T> = Reply<'a, Result<T, InferenceError>>;

pub(crate) struct Access {
    pub offer: for<'a> fn(&'a mut Tx<'_>, i32, &'static Tool, &'a mut ConversationApproval)
        -> Grant<'a, (i32, i32, String, i32)>,
    pub policies: for<'a> fn(&'a mut Tx<'_>, i32, i32, &'a [&'static Tool])
        -> Grant<'a, Vec<Resolution<'static>>>,
    pub scope: for<'a> fn(&'a mut Tx<'_>, i32)
        -> Reply<'a, Result<Option<String>, sqlx::Error>>,
    pub source: for<'a> fn(&'a mut Tx<'_>, i32) -> Grant<'a, ()>,
}

pub(crate) static ACCESS: OnceLock<Access> = OnceLock::new();

pub(super) fn access() -> &'static Access {
    #[cfg(test)]
    crate::modules::bind_tool_access();
    ACCESS.get().expect("document access bound at startup")
}
