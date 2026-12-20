//! Commit-gated notifications for private memories, Contacts and Topic projections.

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::core::{
    authorize,
    user::Actor,
    websocket::{self, EventPolicy},
};

use super::privileges::READ;

const ACTION: &str = "invalidate";

pub(crate) const EVENTS: EventPolicy = EventPolicy {
    subject: "memory",
    privileges: READ,
    allow: event,
    explicit_subscription: &[ACTION],
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invalidation {
    agent_id: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectionUpdate {
    id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(untagged)]
enum Deletion {
    ContactMerge { id: Uuid, survivor: Uuid },
    Personal { id: Uuid, personal: bool },
}

pub(super) async fn projection_updated(db: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    websocket::notify(db, "memory.update", None, json!({"id": id})).await
}

pub(super) async fn projections_updated(db: &mut PgConnection, ids: &[Uuid]) -> Result<(), sqlx::Error> {
    let updates = ids.iter().map(|id| json!({"id": id})).collect();
    websocket::notify_many(db, "memory.update", None, updates).await
}

pub(super) async fn contact_merged(
    db: &mut PgConnection,
    id: Uuid,
    survivor: Uuid,
) -> Result<(), sqlx::Error> {
    websocket::notify(db, "memory.delete", None, json!({"id": id, "survivor": survivor})).await
}

pub(super) async fn personal_deleted(db: &mut PgConnection, id: Uuid) -> Result<(), sqlx::Error> {
    websocket::notify(db, "memory.delete", None, json!({"id": id, "personal": true})).await
}

/// Revoked readers must discard stale views too. No member identifier is broadcast.
pub(crate) async fn invalidate_team_access(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    websocket::notify(db, "memory.invalidate", None, json!({"scope":"teams"})).await
}

pub(crate) async fn invalidate_agent(db: &mut PgConnection, agent_id: i32) -> Result<(), sqlx::Error> {
    websocket::notify(db, "memory.invalidate", None, json!({"agent_id": agent_id})).await
}

pub(super) async fn invalidate_agents(
    db: &mut PgConnection,
    agents: impl IntoIterator<Item = i32>,
) -> Result<(), sqlx::Error> {
    let updates = agents.into_iter().map(|id| json!({"agent_id": id})).collect();
    websocket::notify_many(db, "memory.invalidate", None, updates).await
}

fn event<'a>(
    pool: &'a PgPool,
    actor: &'a Actor,
    action: &'a str,
    room: Option<&'a str>,
    data: &'a Value,
) -> BoxFuture<'a, Result<Option<Value>, sqlx::Error>> {
    Box::pin(async move {
        if room.is_some() || !matches!(action, ACTION | "update" | "delete") {
            return Ok(None);
        }
        let mut tx = pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .await?;
        let mut codes = READ.to_vec();
        codes.push("AGENT_MANAGE_ALL");
        let grants = authorize::granted_codes_in(&mut *tx, actor, &codes).await?;
        if !READ.iter().any(|code| grants.contains(*code)) {
            return Ok(None);
        }
        if action == ACTION && data == &json!({"scope":"teams"}) {
            tx.commit().await?;
            return Ok(Some(json!({})));
        }
        let global = grants.contains("AGENT_MANAGE_ALL");
        if action != ACTION {
            let (id, survivor, personal) = match action {
                "update" => match ProjectionUpdate::deserialize(data) {
                    Ok(update) => (update.id, None, false),
                    Err(_) => return Ok(None),
                },
                "delete" => match Deletion::deserialize(data) {
                    Ok(Deletion::ContactMerge { id, survivor }) => (id, Some(survivor), false),
                    Ok(Deletion::Personal { id, personal: true }) => (id, None, true),
                    _ => return Ok(None),
                },
                _ => return Ok(None),
            };
            // Never project client data or a stale audience from a notification.
            // A tombstone alone cannot prove a Contact merge. The live survivor
            // must still belong to the same agent and reference the retired ID.
            let current = sqlx::query_scalar(
                "SELECT jsonb_build_object(
                    'id', m.id, 'owner_agent_id', m.owner_agent_id, 'owner_user_id', m.owner_user_id,
                    'node_kind', m.node_kind, 'revision', m.revision, 'lock_version', m.lock_version,
                    'media_type', m.media_type, 'content_profile', 'rich-text',
                    'content_profile_version', m.content_profile_version)
                 FROM public.memory_items m
                 WHERE m.id=$1 AND m.node_kind='memory' AND m.provider_code='native'
                   AND (
                     (NOT $5 AND $4::uuid IS NULL AND m.deleted_at IS NULL AND m.read_only AND m.source_managed
                      AND m.managed_source_kind='topic' AND m.managed_source_ref='topic:'||m.topic_id::text
                      AND m.owner_user_id IS NULL AND m.owner_agent_id IS NULL
                      AND m.metadata->>'evidence_validator' IS NULL
                      AND EXISTS (SELECT FROM public.topics t
                          WHERE t.id=m.topic_id AND t.memory_item_id=m.id AND t.deleted_at IS NULL))
                     OR (EXISTS (SELECT FROM public.agents a WHERE a.id=m.owner_agent_id
                                 AND a.deleted_at IS NULL AND (a.user_id=$2 OR $3))
                      AND ((NOT $5 AND $4::uuid IS NULL AND m.deleted_at IS NULL AND m.source_managed
                            AND m.managed_source_kind='messenger_contact')
                     OR ($5 AND m.deleted_at IS NOT NULL AND m.deleted_by IS NOT NULL
                         AND m.resource_id='forgotten' AND NOT m.source_managed
                         AND NOT m.deletion_protected AND m.owner_user_id IS NULL
                         AND m.content='' AND m.metadata='{}'::jsonb)
                     OR (m.deleted_at IS NOT NULL AND m.resource_id='forgotten' AND NOT m.source_managed
                         AND EXISTS (SELECT FROM public.memory_items kept
                           WHERE kept.id=$4 AND kept.owner_agent_id=m.owner_agent_id
                             AND kept.deleted_at IS NULL AND kept.source_managed
                             AND kept.managed_source_kind='messenger_contact'
                             AND kept.metadata->'merged_contact_item_ids' ? m.id::text)))))"
            ).bind(id).bind(actor.user.id).bind(global).bind(survivor).bind(personal)
                .fetch_optional(&mut *tx).await?;
            tx.commit().await?;
            return Ok(current);
        }
        let Ok(Invalidation { agent_id }) = Invalidation::deserialize(data) else {
            return Ok(None);
        };
        // The Contact may already be gone. Resolve the same live agent scope
        // as a Memory read, without exposing the internal agent reference.
        let visible = crate::app::agent::managed(&mut *tx, agent_id, actor.user.id, global).await?;
        tx.commit().await?;
        Ok(visible.then(|| json!({})))
    })
}

#[cfg(test)]
pub(super) async fn check_deletion(
    pool: &PgPool,
    item: Uuid,
    owner: i32,
    role: i32,
    peer: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let notice = json!({"id":item,"personal":true});
    for id in [owner, peer] {
        let actor = Actor {
            user: crate::core::user::profile(pool, id).await.unwrap(),
            role_id: Some(role),
            web_session: true,
            session_family: None,
            auth_version: 0,
            api_token_label: None,
            api_token_hash: None,
        };
        let delivery = event(pool, &actor, "delete", None, &notice).await?;
        if id == peer {
            assert!(delivery.is_none());
            continue;
        }
        let payload = delivery.expect("a private tombstone refreshes its current manager");
        assert_eq!(payload["id"], json!(item));
        assert_eq!(payload["node_kind"], "memory");
        assert_eq!(payload.as_object().unwrap().len(), 9);
        for key in ["content", "title", "metadata", "deleted_by", "personal"] {
            assert!(payload.get(key).is_none());
        }
        for forged in [
            json!({"id":item}),
            json!({"id":item,"personal":false}),
            json!({"id":item,"personal":true,"survivor":Uuid::new_v4()}),
            json!({"id":item,"survivor":Uuid::new_v4()}),
        ] {
            assert!(event(pool, &actor, "delete", None, &forged).await?.is_none());
        }
    }
    Ok(())
}
