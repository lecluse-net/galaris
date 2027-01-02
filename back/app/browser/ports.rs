//! Browser operations supplied by the server, borrowing the caller's transaction.
use super::{ApiError, BrowserError};
use crate::core::events::{Reply, Request};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use std::collections::BTreeMap;
use std::sync::OnceLock;
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub struct Capture<'a> {
    pub id: Uuid,
    pub agent_id: i32,
    pub name: &'a str,
    pub media_type: &'a str,
    pub content: Vec<u8>,
}

type StoreCapture = for<'a> fn((&'a mut Tx<'_>, Capture<'a>)) -> Reply<'a, Result<String, BrowserError>>;
pub static STORE_CAPTURE: Request<StoreCapture> = Request::new("browser.store_capture");

pub struct Permission<'a> {
    pub agent: i32,
    pub manager: i32,
    pub key: &'a str,
    pub language: &'a str,
    pub question: &'a str,
    pub always: Option<(&'a str, &'a str)>,
}

type Decisions = for<'a> fn((&'a mut Tx<'_>, i32, i32, &'a [String]))
    -> Reply<'a, Result<BTreeMap<String, bool>, sqlx::Error>>;
type Ask = for<'a> fn((&'a mut Tx<'_>, Permission<'a>)) -> Reply<'a, Result<Option<bool>, ApiError>>;
pub static DECISIONS: Request<Decisions> = Request::new("browser.permission_decisions");
pub static ASK: Request<Ask> = Request::new("browser.request_permission");

/// Work, logical run, connection, agent. Different runs or accounts never share ownership.
pub type Owner = (Uuid, Uuid, i32, i32);

pub trait Control: Send {
    fn changed(&mut self) -> Reply<'_, ()>;
}

pub type Subscribe = fn(&PgPool, Uuid) -> Box<dyn Control>;
pub static SUBSCRIBE: OnceLock<Subscribe> = OnceLock::new();

type Active = for<'a> fn((&'a PgPool, &'a [Owner])) -> Reply<'a, Result<Vec<Owner>, sqlx::Error>>;
pub static ACTIVE: Request<Active> = Request::new("browser.active_owners");

type Language = for<'a> fn((&'a mut PgConnection, Uuid)) -> Reply<'a, Result<String, sqlx::Error>>;
pub static LANGUAGE: Request<Language> = Request::new("browser.work_language");

pub(super) async fn active_owners(pool: &PgPool, owners: &[Owner]) -> Result<Vec<Owner>, sqlx::Error> {
    ACTIVE
        .emit((pool, owners))
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?
}
