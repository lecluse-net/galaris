//! The journal retains the binding. Only the granting service can revalidate it.
use crate::core::{
    crypto::Encryption,
    events::{Reply, Request},
};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// A billable gateway request requires a live native Work attempt or Deep submission.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct RuntimeGateway {
    pub grant: Uuid,
    pub token: i32,
    pub agent: i32,
    pub requester: i32,
    pub run: Uuid,
    #[serde(flatten)]
    pub source: GatewaySource,
    pub model: String,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum GatewaySource {
    Work { work: Uuid, attempt: Uuid },
    Deep { session: Uuid },
}

type Tx<'a> = Transaction<'a, Postgres>;
pub(crate) static RESOLVE: Request<
    for<'a, 't> fn(
        (&'a mut Tx<'t>, &'a str, &'a Encryption, &'a str, bool),
    ) -> Reply<'a, Result<Option<RuntimeGateway>, sqlx::Error>>,
> = Request::new("inference.resolve_gateway");
pub(crate) static VALIDATE: Request<
    for<'a, 't> fn(
        (&'a RuntimeGateway, &'a mut Tx<'t>, &'a Encryption),
    ) -> Reply<'a, Result<bool, sqlx::Error>>,
> = Request::new("inference.validate_gateway");

impl RuntimeGateway {
    pub(crate) async fn valid(
        &self,
        tx: &mut Tx<'_>,
        key: &Encryption,
    ) -> Result<bool, sqlx::Error> {
        #[cfg(test)]
        crate::bind_domain_adapters();
        VALIDATE
            .emit((self, tx, key))
            .await
            .expect("gateway validator bound at startup")
    }
}
