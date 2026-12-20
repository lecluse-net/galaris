//! Public delivery projections share a single allowlist. Resource keys,
//! recipients, hashes and lease tokens must stay in the durable queue.
use super::{ACTIVE, ELIGIBLE};
use crate::core::events::Level;
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgConnection;
use std::sync::LazyLock;
use uuid::Uuid;

const DELIVERY: &str = "d.id,d.occurrence_id,e.event_type,e.source,e.ruleset_id,e.dream_receipt_id,
    d.rule_key,d.action,CASE d.priority WHEN 1 THEN 'high' WHEN 2 THEN 'normal' ELSE 'low' END AS level,
    d.status,d.attempts,d.lease_expirations,d.created_at,d.updated_at,d.available_at,d.reason";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Trace {
    pub page: Option<i64>,
    pub page_size: Option<i64>,
    pub receipt_id: Option<Uuid>,
    pub occurrence_id: Option<Uuid>,
    pub rule_key: Option<String>,
    pub event_type: Option<String>,
    pub source: Option<String>,
    pub action: Option<String>,
    pub level: Option<Level>,
    #[serde(default)]
    pub errors_only: bool,
}

pub(crate) struct Window {
    pub size: i64,
    pub offset: i64,
    pub number: i64,
}

pub(crate) enum View<'a> {
    History,
    Diagnostics,
    Trace(&'a Trace),
}

impl View<'_> {
    pub(crate) async fn read(
        self,
        db: &mut PgConnection,
        page: Window,
    ) -> Result<Value, sqlx::Error> {
        static HISTORY: LazyLock<String> = LazyLock::new(|| {
            format!(
                include_str!("../history.sql"),
                active = ACTIVE,
                eligible = ELIGIBLE,
                fields = DELIVERY,
            )
        });
        static DIAGNOSTICS: LazyLock<String> = LazyLock::new(|| {
            format!(
                include_str!("../diagnostics.sql"),
                active = ACTIVE,
                eligible = ELIGIBLE,
            )
        });
        static TRACE: LazyLock<String> = LazyLock::new(|| {
            format!(
                include_str!("../trace.sql"),
                active = ACTIVE,
                eligible = ELIGIBLE,
                fields = DELIVERY,
            )
        });
        let statement: &str = match self {
            Self::History => &HISTORY,
            Self::Diagnostics => &DIAGNOSTICS,
            Self::Trace(_) => &TRACE,
        };
        if !matches!(self, Self::History) {
            sqlx::query("SET LOCAL statement_timeout = '10s'")
                .execute(&mut *db)
                .await?;
        }
        let mut query = sqlx::query_scalar(statement)
            .bind(page.size)
            .bind(page.offset)
            .bind(page.number);
        if let Self::Trace(scope) = self {
            query = query
                .bind(scope.receipt_id)
                .bind(scope.occurrence_id)
                .bind(scope.rule_key.as_deref())
                .bind(scope.event_type.as_deref())
                .bind(scope.source.as_deref())
                .bind(scope.action.as_deref())
                .bind(scope.level.and_then(Level::priority))
                .bind(scope.errors_only);
        }
        query.fetch_one(db).await
    }
}
