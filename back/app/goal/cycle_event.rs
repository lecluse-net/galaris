//! A due cycle and its launch receipt share the scheduler's transaction.
use std::sync::{LazyLock, OnceLock};

use futures_util::future::BoxFuture;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::core::{crypto::Encryption, events::Events};

pub(crate) const CYCLE_DUE: &str = "goal.cycle_due";
pub(crate) static CYCLES: LazyLock<Events<Cycle>> = LazyLock::new(Events::default);

pub(crate) enum Target {
    Process { definition: i32, requester: Option<i32> },
    Work { requester: i32, label: String, objective: String, original_demand: Option<String> },
}

pub(crate) enum Receipt {
    Process(Uuid, String),
    Work(Uuid),
    Deferred,
    Unavailable,
}

type Effect = for<'a, 'pool> fn(
    &'a PgPool,
    &'a mut Transaction<'pool, Postgres>,
    &'a Encryption,
    &'a Cycle,
) -> BoxFuture<'a, Result<Receipt, sqlx::Error>>;

pub(crate) struct Cycle {
    pub goal: Uuid,
    pub cycle: Uuid,
    pub agent: i32,
    pub target: Target,
    pub effect: OnceLock<Effect>,
}

impl Cycle {
    pub(super) async fn emit(
        self,
        pool: &PgPool,
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
    ) -> Result<Receipt, sqlx::Error> {
        CYCLES.emit(CYCLE_DUE, &self);
        let launch = self.effect.get().ok_or_else(|| {
            sqlx::Error::Protocol("Missing Goal cycle subscriber".into())
        })?;
        launch(pool, tx, key, &self).await
    }
}
