//! Lock both item revisions before resolving the pending row. Publication and
//! external cleanup belong to the owner of the enclosing transaction.
use axum::http::StatusCode;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{Finding, merge};
use crate::{
    app::memory::{forgetting::PersonalForget, realtime},
    core::http::ApiError,
};

pub(super) fn conflict(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, message)
}

fn resolved() -> ApiError {
    conflict("This finding is no longer pending.")
}

pub(super) fn absent() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Memory finding not found.")
}

pub(in crate::app::memory) struct Target {
    id: Uuid,
    pub(in crate::app::memory) agent: i32,
    primary: Uuid,
    related: Option<Uuid>,
}

impl Target {
    pub(in crate::app::memory) async fn load(
        db: &mut PgConnection,
        id: Uuid,
    ) -> Result<Self, ApiError> {
        let (agent, primary, related) = sqlx::query_as::<_, (i32, Uuid, Option<Uuid>)>(
            "SELECT m.owner_agent_id, f.primary_item_id, f.related_item_id
             FROM public.memory_findings f
             JOIN public.memory_items m ON m.id=f.primary_item_id
             WHERE f.id=$1 AND m.owner_agent_id IS NOT NULL
               AND (m.deleted_at IS NULL OR f.status='applied')",
        )
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(absent)?;
        Ok(Self {
            id,
            agent,
            primary,
            related,
        })
    }

    pub(in crate::app::memory) async fn dismiss(
        self,
        db: &mut PgConnection,
        user: i32,
    ) -> Result<Finding, ApiError> {
        let Self {
            id,
            agent,
            primary,
            related,
        } = self;
        // Match the list reconciliation lock order. Recheck both owners before
        // returning a finding that can include details about a second memory.
        let items = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM public.memory_items WHERE id IN ($1,$2)
               AND owner_agent_id=$3 AND (id<>$1 OR deleted_at IS NULL)
             ORDER BY id FOR SHARE",
        )
        .bind(primary)
        .bind(related)
        .bind(agent)
        .fetch_all(&mut *db)
        .await?;
        if !items.contains(&primary) || related.is_some_and(|item| !items.contains(&item)) {
            return Err(absent());
        }

        // Concurrent resolutions serialize on the pending row. A retry cannot
        // replace the first resolver or timestamp, even after an apply.
        let finding = sqlx::query_as::<_, Finding>(
            "UPDATE public.memory_findings
             SET status='dismissed', resolved_at=clock_timestamp(), resolved_by=$2
             WHERE id=$1 AND status='pending' AND primary_item_id=$3
               AND related_item_id IS NOT DISTINCT FROM $4
             RETURNING *",
        )
        .bind(id)
        .bind(user)
        .bind(primary)
        .bind(related)
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(resolved)?;
        Ok(finding)
    }

    pub(in crate::app::memory) async fn apply(
        self,
        db: &mut Transaction<'_, Postgres>,
        user: i32,
        selected: Option<Uuid>,
        cleanup: bool,
    ) -> Result<(Finding, Option<PersonalForget>), ApiError> {
        let Self {
            id,
            agent,
            primary,
            related,
        } = self;
        // Use the Contact and erasure lock before private seals. Document writers
        // lock the canonical row before its companion. The list and dismiss paths
        // lock items in UUID order before the finding.
        sqlx::query("SELECT pg_advisory_xact_lock(38172,$1)")
            .bind(agent)
            .execute(&mut **db)
            .await?;
        let documents: Vec<Uuid> = sqlx::query_scalar(
            "SELECT d.id FROM public.documents d JOIN public.memory_items m ON m.id=d.id
                WHERE d.id IN ($1,$2) AND m.node_kind='document' AND m.owner_agent_id=$3
                AND d.owner_agent_id=$3 AND d.deleted_at IS NULL
                ORDER BY d.id FOR UPDATE OF d",
        )
        .bind(primary)
        .bind(related)
        .bind(agent)
        .fetch_all(&mut **db)
        .await?;
        let items = sqlx::query_as::<_, (Uuid, i32, bool)>(
            "SELECT m.id, coalesce(d.revision,m.revision), m.deleted_at IS NULL
             FROM public.memory_items m LEFT JOIN public.documents d ON d.id=m.id AND d.id=ANY($4)
             WHERE m.id IN ($1,$2) AND m.owner_agent_id=$3
               AND (m.node_kind<>'document' OR d.id IS NOT NULL)
             ORDER BY m.id FOR UPDATE OF m",
        )
        .bind(primary)
        .bind(related)
        .bind(agent)
        .bind(documents)
        .fetch_all(&mut **db)
        .await?;
        let item = |id| items.iter().find(|row| row.0 == id).ok_or_else(absent);
        let (_, revision, live) = *item(primary)?;
        let other = related.map(item).transpose()?;
        let mut finding = sqlx::query_as::<_, Finding>(
            "SELECT * FROM public.memory_findings WHERE id=$1 AND primary_item_id=$2
             AND related_item_id IS NOT DISTINCT FROM $3 FOR UPDATE",
        )
        .bind(id)
        .bind(primary)
        .bind(related)
        .fetch_optional(&mut **db)
        .await?
        .ok_or_else(absent)?;
        if finding.status != "pending" {
            return Err(resolved());
        }
        if !live {
            return Err(absent());
        }
        let stale = revision != finding.primary_revision
            || other.is_some_and(|row| !row.2 || Some(row.1) != finding.related_revision);
        let jobs: Option<PersonalForget> = if stale {
            None
        } else if let Some(related) = related {
            let request = merge::Request {
                agent,
                user,
                primary,
                related,
                selected,
                cleanup,
            };
            Box::pin(merge::pair(db, &mut finding, request)).await?
        } else {
            sqlx::query(
                "UPDATE public.memory_items SET old_at=clock_timestamp(),old_reason=$2,
                updated_by=$3,updated_at=clock_timestamp(),lock_version=lock_version+1 WHERE id=$1",
            )
            .bind(primary)
            .bind(format!("age:{}d", finding.threshold as i32))
            .bind(user)
            .execute(&mut **db)
            .await?;
            None
        };
        let result = sqlx::query_as::<_, Finding>(
            "UPDATE public.memory_findings SET status=$2, resolved_by=$3,
                resolved_at=clock_timestamp(), details=$4
             WHERE id=$1 AND status='pending' RETURNING *",
        )
        .bind(id)
        .bind(if stale { "obsolete" } else { "applied" })
        .bind((!stale).then_some(user))
        .bind(finding.details)
        .fetch_optional(&mut **db)
        .await?
        .ok_or_else(resolved)?;
        if !stale {
            realtime::invalidate_agent(db, agent).await?;
        }
        Ok((result, jobs))
    }
}
