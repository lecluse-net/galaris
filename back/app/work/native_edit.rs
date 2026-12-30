//! Revision-checked edits must not change the contract of an admitted execution.
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{
    native_create,
    native_read::Scope,
    native_text::{self, LaunchError, WORKER},
};

/// A Chat classification leaves the goal, attempts and running revision intact.
/// A replacement with its own Chat input inherits from that input.
pub(crate) async fn apply_live_topic(
    db: &mut sqlx::PgConnection,
    message: Uuid,
    rounds: &[Uuid],
    agent: i32,
    requester: i32,
    topic: Uuid,
) -> Result<(), sqlx::Error> {
    let mut updated = sqlx::query_scalar::<_, Uuid>(
        "WITH roots(id) AS (
             SELECT work_id FROM public.conversation_work_links WHERE round_id=ANY($2)
             UNION ALL
             SELECT w.id FROM public.work w WHERE w.messenger_message_id=$1
               AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id)
         )
         UPDATE public.work w SET topic_id=$5 FROM roots
         WHERE w.id=roots.id AND w.agent_id=$3 AND w.requester_user_id=$4
           AND w.topic_id IS NULL AND w.deleted_at IS NULL RETURNING w.id",
    )
    .bind(message)
    .bind(rounds)
    .bind(agent)
    .bind(requester)
    .bind(topic)
    .fetch_all(&mut *db)
    .await?;
    // Read each generation after updating its parents. This also sees a
    // child committed while we waited for the parent lock. Only newly
    // classified rows advance the traversal, even if both edges match.
    while !updated.is_empty() {
        let next = sqlx::query_scalar::<_, Uuid>(
            "UPDATE public.work w SET topic_id=$2
             WHERE (parent_id=ANY($1) OR source_work_id=ANY($1))
               AND topic_id IS NULL AND deleted_at IS NULL AND messenger_message_id IS NULL
               AND NOT EXISTS (SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id)
             RETURNING id",
        )
        .bind(&updated)
        .bind(topic)
        .fetch_all(&mut *db)
        .await?;
        let notices = updated.into_iter().map(|id| serde_json::json!({"id":id})).collect();
        crate::core::websocket::notify_many(db, "task.update", None, notices).await?;
        updated = next;
    }
    Ok(())
}

/// A selective move edits the visible Work, but never changes the revision
/// held by a running attempt. Topic locks and validates both endpoints.
pub(crate) async fn move_topic_items(
    db: &mut sqlx::PgConnection,
    source: Uuid,
    target: Uuid,
    agent: i32,
    ids: &[Uuid],
) -> Result<u64, sqlx::Error> {
    let updated = sqlx::query(
        "UPDATE public.work
         SET topic_id=$2, revision=revision+CASE WHEN lease_token IS NULL THEN 1 ELSE 0 END
         WHERE topic_id=$1 AND id=ANY($3) AND deleted_at IS NULL AND agent_id=$4",
    )
    .bind(source)
    .bind(target)
    .bind(ids)
    .bind(agent)
    .execute(db)
    .await?;
    Ok(updated.rows_affected())
}

/// Retiring a topic relinks even historical references without editing the
/// Work or changing a revision, including when there is no replacement.
pub(crate) async fn reassign_retired_topic(
    db: &mut sqlx::PgConnection,
    source: Uuid,
    replacement: Option<Uuid>,
) -> Result<u64, sqlx::Error> {
    let updated = sqlx::query("UPDATE public.work SET topic_id=$2 WHERE topic_id=$1")
        .bind(source)
        .bind(replacement)
        .execute(db)
        .await?;
    Ok(updated.rows_affected())
}

/// A merge moves only visible links. Forgetting a contact must also break
/// references on archived Work so restoration cannot reattach the contact.
pub(crate) async fn replace_contact_reference(
    db: &mut sqlx::PgConnection,
    from: Uuid,
    to: Option<Uuid>,
) -> Result<u64, sqlx::Error> {
    let updated = sqlx::query(
        "UPDATE public.work SET contact_memory_item_id=$2
         WHERE contact_memory_item_id=$1 AND ($2::uuid IS NULL OR deleted_at IS NULL)",
    )
    .bind(from)
    .bind(to)
    .execute(db)
    .await?;
    Ok(updated.rows_affected())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Patch {
    pub expected_revision: i32,
    #[serde(default, deserialize_with = "present")]
    label: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    objective: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    agent_id: Option<Option<i32>>,
    #[serde(default, deserialize_with = "present")]
    topic_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "present")]
    forced_route: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    forced_effort: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    reasoning_effort_override: Option<Option<String>>,
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    value: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(value).map(Some)
}

#[derive(sqlx::FromRow)]
struct Current {
    revision: i32,
    label: String,
    objective: Option<String>,
    objective_media_type: String,
    status: String,
    agent_id: i32,
    topic_id: Option<Uuid>,
    forced_route: Option<String>,
    forced_effort: Option<String>,
    reasoning_effort_override: Option<String>,
    data: Option<Value>,
    leased: bool,
    editable_draft: bool,
    python: bool,
    parent_id: Option<Uuid>,
    message_group_id: Option<String>,
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    id: Uuid,
    patch: Patch,
) -> Result<(), LaunchError> {
    // A Topic merge keeps its source and target locked while it updates Work.
    // Take the target first too; a failed check must not bypass Work visibility
    // or change which error a stale Work revision receives.
    let topic_exists = match patch.topic_id.flatten() {
        Some(topic) => crate::app::topic::lock_existing(tx, topic).await?,
        None => true,
    };
    let row = sqlx::query_as::<_, Current>(
        "SELECT w.revision,w.label,w.objective,w.objective_media_type,w.status::text,w.agent_id,w.topic_id,
            w.forced_route,w.forced_effort,w.reasoning_effort_override,w.data,w.lease_token IS NOT NULL AS leased,
            w.lease_owner IS DISTINCT FROM $4 AS python,w.parent_id,w.message_group_id,
            COALESCE(w.status='CREATE' AND w.attempt_count=0 AND w.lease_owner=$4
                 AND w.parent_id IS NULL AND w.source_work_id IS NULL AND w.goal_id IS NULL
                 AND w.messenger_connection_id IS NULL AND NOT w.cancel_requested,false) AS editable_draft
          FROM public.work w JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
          WHERE w.id=$1 AND w.deleted_at IS NULL AND ($2 OR a.user_id=$3)
          FOR NO KEY UPDATE OF w FOR SHARE OF a")
        .bind(id).bind(scope.global).bind(scope.user).bind(WORKER)
        .fetch_optional(&mut **tx).await?.ok_or(LaunchError::NotFound)?;
    if row.revision != patch.expected_revision
        || row.leased
            && (patch.label.is_some()
                || patch.agent_id.is_some()
                || patch.forced_route.is_some()
                || patch.forced_effort.is_some()
                || patch.reasoning_effort_override.is_some()
                || patch.objective.is_some())
    {
        return Err(LaunchError::Conflict);
    }
    let label = match patch.label.as_ref() {
        None => row.label.as_str(),
        Some(Some(label))
            if !label.trim().is_empty()
                && label.trim().chars().count() <= 400
                && !label.contains('\0') =>
        {
            label.trim()
        }
        _ => return Err(LaunchError::InvalidInput),
    };
    let agent = match patch.agent_id {
        Some(agent) => agent.ok_or(LaunchError::NotFound)?,
        None => row.agent_id,
    };
    let topic = patch.topic_id.unwrap_or(row.topic_id);
    let route = patch
        .forced_route
        .unwrap_or_else(|| row.forced_route.clone())
        .map(|v| v.trim().to_ascii_uppercase())
        .filter(|v| !v.is_empty());
    let effort = patch
        .forced_effort
        .unwrap_or_else(|| row.forced_effort.clone())
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty());
    let override_effort = patch
        .reasoning_effort_override
        .unwrap_or_else(|| row.reasoning_effort_override.clone());
    let objective = match patch.objective {
        Some(Some(value)) if value.trim().is_empty() => None,
        Some(Some(value)) if row.python => Some(native_create::normalize_objective(&value)?),
        Some(Some(value)) if Some(value.as_str()) != row.objective.as_deref() => Some(
            native_create::editorial_html(&value)
                .filter(|html| native_text::plain_objective(html, "text/html").is_some())
                .ok_or(LaunchError::Unsupported)?,
        ),
        Some(value) => value,
        None => row.objective.clone(),
    };
    let execution_changed = agent != row.agent_id
        || objective != row.objective
        || route != row.forced_route
        || effort != row.forced_effort
        || override_effort != row.reasoning_effort_override;
    let label_changed = label != row.label;
    let execution_changed = execution_changed
        || (label_changed && objective.is_none() && row.editable_draft && !row.python);
    if execution_changed
        && (!row.editable_draft && !row.python || row.status != "CREATE" || row.leased)
        || label_changed && row.leased
    {
        return Err(LaunchError::Conflict);
    }
    if !execution_changed && !label_changed && topic == row.topic_id {
        return Ok(());
    }
    if topic.is_some() && topic != row.topic_id && !topic_exists {
        return Err(LaunchError::NotFound);
    }
    if row.leased {
        // Classification is execution-orthogonal, and does not invalidate the worker's revision.
        sqlx::query("UPDATE public.work SET topic_id=$2 WHERE id=$1")
            .bind(id)
            .bind(topic)
            .execute(&mut **tx)
            .await?;
        crate::core::websocket::notify(tx, "task.update", None, serde_json::json!({"id":id}))
            .await?;
        return Ok(());
    }
    let mut data = row.data;
    if execution_changed {
        if !row.python
            && (!row.editable_draft || !data.as_ref().is_some_and(native_text::text_metadata))
        {
            return Err(LaunchError::Unsupported);
        }
        if row.python
            && (!matches!(route.as_deref(), None | Some("PLAN" | "EXEC"))
                || !matches!(effort.as_deref(), None | Some("standard" | "high")))
        {
            return Err(LaunchError::InvalidInput);
        }
        if !row.python
            && !native_text::needs_dispatch(route.as_deref(), effort.as_deref())
            && !native_text::is_explicit_plan(route.as_deref(), effort.as_deref())
            && native_text::explicit_exec_effort(route.as_deref(), effort.as_deref()).is_none()
        {
            return Err(LaunchError::InvalidInput);
        }
        if override_effort
            .as_deref()
            .is_some_and(|value| native_text::catalog::normalized_effort(value) != Some(value))
        {
            return Err(LaunchError::InvalidInput);
        }
        if agent != row.agent_id
            && !crate::app::agent::lock_managed(tx, agent, scope.user, scope.global).await?
        {
            return Err(LaunchError::NotFound);
        }
        if row.python && objective != row.objective {
            let demand = objective.as_deref().unwrap_or_default();
            let metadata = data.get_or_insert_with(|| serde_json::json!({}));
            let revision = metadata["execution_scope"]["revision"]
                .as_i64()
                .unwrap_or(0)
                .saturating_add(1);
            let fields = metadata.as_object_mut().ok_or(LaunchError::InvalidInput)?;
            fields.remove("scope_preflights");
            fields.remove("execution_scope");
            fields.insert("_original_demand".into(), demand.into());
            if let Some(parent) = row.parent_id {
                let inherited=sqlx::query_scalar::<_,Option<Value>>(
                    "SELECT data->'execution_scope' FROM public.work WHERE id=$1 AND deleted_at IS NULL")
                    .bind(parent).fetch_optional(&mut **tx).await?.flatten();
                if let Some(scope) = inherited.filter(|v| !v.is_null()) {
                    fields.insert("execution_scope".into(), native_create::inherited(&scope)?);
                }
            } else {
                let scope = native_create::root_scope(
                    id,
                    demand,
                    revision,
                    row.message_group_id.as_deref(),
                )?;
                fields.insert("execution_scope".into(), scope);
            }
        } else if objective != row.objective || (label_changed && objective.is_none()) {
            let fallback = native_create::label_demand(label);
            let edited = objective.as_deref().unwrap_or(&fallback);
            let data = data.as_mut().expect("validated standalone native metadata");
            let revision = data["execution_scope"]["revision"]
                .as_i64()
                .unwrap_or(0)
                .saturating_add(1);
            data["_original_demand"] = edited.into();
            data["execution_scope"] = native_create::admitted_scope(id, edited, revision)?;
        }
    }
    let media = if objective == row.objective {
        &row.objective_media_type
    } else {
        "text/html"
    };
    sqlx::query("UPDATE public.work SET label=$2,objective=$3,objective_media_type=$4,agent_id=$5,topic_id=$6,
        forced_route=$7,forced_effort=$8,reasoning_effort_override=$9,data=$10,
        revision=revision+1,updated_by=$11,updated_at=clock_timestamp() WHERE id=$1")
        .bind(id).bind(label).bind(objective).bind(media).bind(agent).bind(topic).bind(route).bind(effort)
        .bind(override_effort).bind(data).bind(scope.user).execute(&mut **tx).await?;
    crate::core::websocket::notify(tx, "task.update", None, serde_json::json!({"id":id})).await?;
    Ok(())
}

#[cfg(test)]
#[path = "tests/native_edit/mod.rs"]
mod tests;
