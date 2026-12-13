//! Resolve billing from the persisted source rather than an agent's own
//! technical account. A missing source never authorizes a model request.

use sqlx::PgConnection;
use uuid::Uuid;
use super::{Failure,Job};

pub(crate) async fn requester(
    db: &mut PgConnection,
    kind: &str,
    reference: &str,
    agent: i32,
) -> Result<Option<i32>, Failure> {
    let source = reference.split(':').next().and_then(|id| Uuid::parse_str(id).ok())
        .ok_or(Failure::Invalid)?;
    let query = match kind {
        "work" => include_str!("work_requester.sql"),
        "conversation_round" =>
            "SELECT r.requester_user_id FROM public.conversation_rounds r
             JOIN public.messenger_rooms room ON room.id=r.room_id AND room.deleted_at IS NULL
             JOIN public.connections c ON c.id=room.connection_id
             WHERE r.id=$1 AND c.agent_id=$2 AND NOT r.contact_authorization_pending",
        _ => return Err(Failure::Invalid),
    };
    sqlx::query_scalar(query).bind(source).bind(agent).fetch_optional(db).await?
        .ok_or(Failure::Invalid)
}

impl Job {
    pub(crate) async fn requester(&self, db: &mut PgConnection) -> Result<Option<i32>, Failure> {
        requester(db,&self.source_kind,&self.source_ref,self.agent_id).await
    }
}

use serde_json::Value;
use super::super::{comparison, directory};

/// A delayed provider call must still belong to the same live lease and the
/// same directory. Check every proposed snapshot before disclosing it.
pub(crate) async fn authorize(
    db: &mut PgConnection,
    id: Uuid,
    token: Uuid,
    agent: i32,
    requester_id: i32,
    prompt: &Value,
    decision: bool,
) -> Result<(), Failure> {
    let job = sqlx::query_as::<_,Job>(
        "SELECT id,agent_id,source_kind,source_ref,coordinate,context,prepared,lease_token AS token
         FROM public.contact_discovery_jobs WHERE id=$1 AND lease_token=$2 AND agent_id=$3
           AND status='running' AND deleted_at IS NULL AND lease_expires_at>clock_timestamp() FOR SHARE"
    ).bind(id).bind(token).bind(agent).fetch_optional(&mut *db).await?.ok_or(Failure::LostLease)?;
    if !super::queue::enabled(db).await? || job.requester(db).await? != Some(requester_id) {
        return Err(Failure::LostLease);
    }
    if !decision {
        return if job.prepared.is_none() && *prompt == job.prompt() {
            Ok(())
        } else {
            Err(Failure::LostLease)
        };
    }
    let prepared = job.prepared.as_ref().ok_or(Failure::Invalid)?;
    if prepared["stage"] != "owner" || prompt["proposed_owner"] != prepared["owner"]
        || prompt["observation"] != job.prompt() {
        return Err(Failure::LostLease);
    }
    let snapshots = prompt["contacts"].as_array().filter(|v| v.len() <= 40).ok_or(Failure::Invalid)?;
    let ids = snapshots.iter().map(|s| serde_json::from_value::<Uuid>(s["id"].clone()))
        .collect::<Result<Vec<_>,_>>()?;
    let contacts = directory::selected(db, agent, &ids).await?;
    if contacts.len() != snapshots.len() || contacts.iter().any(|c| !snapshots.contains(&comparison::snapshot(c))) {
        return Err(Failure::LostLease);
    }
    Ok(())
}
