//! Deliver a due occurrence before committing its receipt.
use std::sync::{LazyLock, OnceLock};

use futures_util::future::BoxFuture;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::core::{crypto::Encryption, events::Events};

pub(crate) const TRIGGER_DUE: &str = "calendar.trigger_due";
pub(crate) static TRIGGERS: LazyLock<Events<Trigger>> = LazyLock::new(Events::default);

pub(crate) enum Target {
    Process { definition: i32, by_agent: bool },
    Work { label: String, instructions: String, context: Value },
}

pub(crate) enum Receipt {
    Submitted { work: Option<Uuid>, process: Option<Uuid> },
    Unavailable,
    Failed(&'static str),
}

type Effect = for<'a, 'pool> fn(
    &'a PgPool,
    &'a mut Transaction<'pool, Postgres>,
    &'a Encryption,
    &'a Trigger,
) -> BoxFuture<'a, Receipt>;

pub(crate) struct Trigger {
    pub id: Uuid,
    pub agent: i32,
    pub target: Target,
    pub effect: OnceLock<Effect>,
}

impl Trigger {
    pub(super) async fn emit(
        self,
        pool: &PgPool,
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
    ) -> Result<Receipt, sqlx::Error> {
        TRIGGERS.emit(TRIGGER_DUE, &self);
        let launch = self.effect.get().ok_or_else(|| {
            sqlx::Error::Protocol("Missing Calendar trigger subscriber".into())
        })?;
        Ok(launch(pool, tx, key, &self).await)
    }
}
