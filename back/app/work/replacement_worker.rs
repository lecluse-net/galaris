//! Reconcile explicitly admitted replacements from durable stop evidence.
//! The queue that owns dispatch must still revalidate its own source contract.
//! No lease timeout or cancellation request is proof of a physical stop.
use crate::{
    app::{agent::dialogue::lock_human_dialogue, messenger::native_input},
    core::{authorize, websocket},
};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod proof;
#[cfg(test)]
mod tests;

type Tx<'a> = Transaction<'a, Postgres>;

enum Decision {
    Confirmed,
    Pending,
    Conflict,
}

#[derive(sqlx::FromRow)]
struct Replacement {
    source: Uuid,
    agent: i32,
    manager: i32,
    requester: i32,
    connection: Option<i32>,
    location: Option<String>,
    same_scope: bool,
    data: Value,
    paused: bool,
}

impl Replacement {
    async fn authorized(&self, tx: &mut Tx<'_>, id: Uuid) -> Result<bool, sqlx::Error> {
        let user = self.requester;
        let Some(connection) = self.connection else {
            return Ok(self.location.is_none()
                && authorize::lock_any(tx, user, None, &["WORK_EDIT"]).await?
                && (self.manager == user
                    || authorize::lock_any(tx, user, None, &["AGENT_MANAGE_ALL"]).await?));
        };
        let Some(room) = self
            .location
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(false);
        };
        if !authorize::lock_any(tx, user, None, &["CHAT_SEND"]).await?
            || !lock_human_dialogue(tx, self.agent, user).await?
            || !native_input::channel_enabled(tx).await?
        {
            return Ok(false);
        }
        let Some(target) = native_input::text_target(tx, room, user)
            .await
            .map_err(|_| sqlx::Error::Protocol("Replacement conversation read failed".into()))?
        else {
            return Ok(false);
        };
        if target.connection_id != connection
            || target.agent_id != self.agent
            || !native_input::target_enabled(tx, &target).await?
        {
            return Ok(false);
        }
        Ok(sqlx::query_scalar::<_,bool>(
            "SELECT true FROM public.conversation_work_links l
             JOIN public.conversation_rounds r ON r.id=l.round_id
             JOIN public.messenger_rooms m ON m.id=r.room_id AND m.connection_id=$5 AND m.deleted_at IS NULL
             WHERE l.work_id=$1 AND r.room_id=$2 AND r.requester_user_id=$3 AND l.action_key=$4
             AND r.id=$6 FOR SHARE OF l,r,m"
        ).bind(id).bind(room).bind(user).bind(self.data["_replacement"]["action_key"].as_str())
            .bind(connection).bind(self.data["conversation_round_id"].as_str().and_then(|s|Uuid::parse_str(s).ok()))
            .fetch_optional(&mut **tx).await?.is_some())
    }
}

async fn reconcile(pool: &PgPool, id: Uuid) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout='1s'")
        .execute(&mut *tx)
        .await?;
    // Use the predecessor first, as in admission. If another worker already
    // owns either row, leave it to finish or roll back before the next scan.
    let Some(source) = sqlx::query_scalar::<_, Uuid>(
        "SELECT p.id FROM public.work w JOIN public.work p ON p.id=w.source_work_id
         WHERE w.id=$1 AND w.status='CREATE' AND w.deleted_at IS NULL
           AND w.data#>>'{_replacement,state}'='pending'
         FOR UPDATE OF p SKIP LOCKED",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(());
    };
    let Some(row)=sqlx::query_as::<_,Replacement>(
        "SELECT p.id AS source,w.agent_id AS agent,a.user_id AS manager,w.requester_user_id AS requester,
            w.messenger_connection_id AS connection,w.message_group_id AS location,w.data,w.paused,
            coalesce(p.agent_id=w.agent_id AND p.parent_id IS NULL AND p.deleted_at IS NULL
             AND p.requester_user_id IS NOT DISTINCT FROM w.requester_user_id
             AND p.messenger_connection_id IS NOT DISTINCT FROM w.messenger_connection_id
             AND p.message_group_id IS NOT DISTINCT FROM w.message_group_id
             AND p.message_platform IS NOT DISTINCT FROM w.message_platform
             AND p.project_task_id IS NOT DISTINCT FROM w.project_task_id
             AND p.data->'_replacement_successor'=to_jsonb(w.id),false) AS same_scope
         FROM public.work w JOIN public.work p ON p.id=w.source_work_id
         JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
         JOIN public.users manager ON manager.id=a.user_id AND manager.is_active
         WHERE w.id=$1 AND w.source_work_id=$2 AND w.status='CREATE' AND w.deleted_at IS NULL
           AND w.requester_user_id IS NOT NULL AND w.requester_agent_id IS NULL
           AND w.goal_id IS NULL AND w.parent_id IS NULL AND NOT w.cancel_requested
           AND w.lease_token IS NULL AND w.attempt_count=0 AND w.data#>>'{_replacement,state}'='pending'
         FOR UPDATE OF w SKIP LOCKED FOR SHARE OF a,manager"
    ).bind(id).bind(source).fetch_optional(&mut *tx).await? else {return Ok(())};
    let state = &row.data["_replacement"];
    if !row.authorized(&mut tx, id).await? {
        return Ok(());
    }
    let decision = if !row.same_scope
        || !state["action_key"].as_str().is_some_and(|s| !s.is_empty())
        || row
            .data
            .get("conversation_action_key")
            .is_some_and(|key| key != &state["action_key"])
    {
        Decision::Conflict
    } else {
        proof::evaluate(&mut tx, row.source, state).await?
    };
    let mut data = row.data;
    let mut paused = row.paused;
    match decision {
        Decision::Pending => return Ok(()),
        Decision::Conflict => data["_replacement"]["state"] = json!("conflict"),
        Decision::Confirmed => {
            data["_replacement"]["state"] = json!("confirmed");
            if let Some(reasons) = data["pause_reasons"].as_array_mut()
                && reasons.iter().any(|reason| reason == "replacement")
            {
                reasons.retain(|reason| reason != "replacement");
                paused = !reasons.is_empty();
                if !paused {
                    data.as_object_mut().unwrap().remove("pause_reasons");
                }
            }
        }
    }
    sqlx::query(
        "UPDATE public.work SET data=$2,paused=$3,revision=revision+1,updated_at=clock_timestamp()
        WHERE id=$1 AND data#>>'{_replacement,state}'='pending'",
    )
    .bind(id)
    .bind(data)
    .bind(paused)
    .execute(&mut *tx)
    .await?;
    websocket::notify(&mut tx, "task.update", None, json!({"id":id})).await?;
    tx.commit().await
}

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut interval = crate::app::signals::WORK.clock(Duration::from_secs(3));
    let mut cursor = None;
    loop {
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            _=interval.tick()=>{}
        }
        let Ok(ids) = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM public.work WHERE status='CREATE' AND deleted_at IS NULL
             AND source_work_id IS NOT NULL AND data#>>'{_replacement,state}'='pending'
             AND ($1::uuid IS NULL OR id>$1) ORDER BY id LIMIT 20",
        )
        .bind(cursor)
        .fetch_all(&pool)
        .await
        else {
            interval.retry();
            tracing::warn!("Replacement scan awaits retry");
            continue;
        };
        if !ids.is_empty() { interval.after(Duration::from_secs(15)); }
        cursor = if ids.len() == 20 {
            interval.retry();
            ids.last().copied()
        } else {
            None
        };
        for id in ids {
            tokio::select! {
                biased;
                _=shutdown.cancelled()=>return,
                result=reconcile(&pool,id)=>if result.is_err(){
                    tracing::warn!(%id,"Replacement reconciliation awaits retry");
                }
            }
        }
    }
}
