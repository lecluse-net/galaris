//! Admission stays in the caller's transaction. Domain owners validate their
//! own evidence and leases before a physical call can start.
use super::{
    contracts::{InferenceError, InferenceRequest},
    store::{Claim, InferenceAuthority},
};
use crate::core::events::{Reply, Request};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImageBinding {
    pub file_id: Uuid,
    pub role_id: i32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConversationImage {
    pub message_id: Uuid,
    pub uri: String,
    pub binding: ImageBinding,
}

pub(crate) static QUESTION: Request<
    for<'a, 't> fn(
        (&'a mut Tx<'t>, i32, i32, Option<i32>, Uuid, Option<Uuid>),
    ) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("inference.authorize_question");
pub(crate) static ACCOUNTING_AGENT: Request<
    for<'a> fn(
        (&'a mut PgConnection, &'a axum::http::HeaderMap),
    ) -> Reply<'a, Result<Option<i32>, sqlx::Error>>,
> = Request::new("inference.accounting_agent");

#[derive(Clone, Copy)]
pub(crate) struct TrackingScope {
    pub work_id: Uuid,
    pub attempt_id: Uuid,
    pub agent_id: i32,
}

type Tx<'a> = Transaction<'a, Postgres>;
type Proof<T> = fn(Uuid, &InferenceRequest, &InferenceAuthority) -> T;

pub(crate) trait WorkControl: Send + Sync {
    fn changed(&mut self) -> Reply<'_, ()>;
}

pub(crate) struct Sources {
    pub work_control: fn(&PgPool, Uuid) -> Box<dyn WorkControl>,
    pub external_driver: &'static str,
    pub tracking_kind: &'static str,
    pub tracking_scope: Proof<Result<TrackingScope, InferenceError>>,
    pub owns_lab: Proof<bool>,
    pub owns_duplicate: Proof<bool>,
    pub duplicate_purpose: &'static str,
    pub capture_kind: &'static str,
    pub preparation_purpose: fn(&str) -> bool,
    pub preparation_operation: fn(Uuid, &serde_json::Value, &InferenceAuthority) -> bool,
    pub valid_call_id: fn(&str) -> bool,
}

pub(crate) static SOURCES: std::sync::OnceLock<Sources> = std::sync::OnceLock::new();

pub(super) fn sources() -> &'static Sources {
    #[cfg(test)]
    crate::bind_domain_adapters();
    SOURCES.get().expect("inference sources bound at startup")
}

pub(crate) static TRACKING: Request<
    for<'a, 't> fn(
        (
            &'a mut Tx<'t>,
            Uuid,
            &'a InferenceRequest,
            &'a InferenceAuthority,
        ),
    ) -> Reply<'a, Result<TrackingScope, InferenceError>>,
> = Request::new("inference.authorize_tracking");
pub(crate) static TRACKING_IN_FLIGHT: Request<
    for<'a> fn(
        (
            &'a PgPool,
            Uuid,
            &'a InferenceRequest,
            &'a InferenceAuthority,
        ),
    ) -> Reply<'a, Result<TrackingScope, InferenceError>>,
> = Request::new("inference.check_tracking");
pub(crate) static LAB: Request<
    for<'a> fn(
        (
            &'a mut PgConnection,
            Uuid,
            &'a InferenceRequest,
            &'a InferenceAuthority,
        ),
    ) -> Reply<'a, Result<bool, sqlx::Error>>,
> = Request::new("inference.authorize_lab");
pub(crate) static DUPLICATE: Request<
    for<'a, 't> fn(
        (
            &'a mut Tx<'t>,
            &'a InferenceRequest,
            &'a InferenceAuthority,
            i32,
            Option<i32>,
        ),
    ) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("inference.authorize_duplicate");
pub(crate) static CAPTURE: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, &'a Claim)) -> Reply<'a, Result<(i32, Uuid), InferenceError>>,
> = Request::new("inference.authorize_capture");

pub(super) async fn authorize_lab(
    db: &mut PgConnection,
    id: Uuid,
    request: &InferenceRequest,
    authority: &InferenceAuthority,
) -> Result<bool, sqlx::Error> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    LAB.emit((db, id, request, authority))
        .await
        .expect("lab responder bound at startup")
}
