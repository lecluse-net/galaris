//! The explicit, versioned Respond action for the native response-only worker.

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde::Serialize;

use crate::standalone_round::admit_response_only;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Serialize)]
pub struct ResultState {
    round_id: String,
    status: String,
    control_action: Option<String>,
}

pub enum Control {
    Accepted(ResultState),
    Missing,
    Conflict(&'static str),
    Unsupported,
}

/// Caller holds the exact authorized room lock. Do not change the driver,
/// checkpoint or attempt identity, even when the response is requested again.
pub async fn respond(
    db: &mut Tx<'_>, room: &str, round: &str, requester: i32, role_id: Option<i32>, expected: i32,
) -> Result<Control, Error> {
    let row = query(
        "SELECT status,control_action,attempt_count,response_only,
                contact_authorization_pending,delivery_state,lease_token IS NOT NULL AS leased,lease_owner
           FROM public.conversation_rounds
          WHERE id=$1::text::uuid AND room_id=$2::text::uuid AND requester_user_id=$3
            AND voice_session_id IS NULL
          FOR NO KEY UPDATE",
    ).bind(round).bind(room).bind(requester).fetch_optional(&mut **db).await?;
    let Some(row) = row else { return Ok(Control::Missing) };
    if row.try_get::<i32, _>("attempt_count")? != expected {
        return Ok(Control::Conflict("conversation.control.attempt_changed"));
    }
    let status: String = row.try_get("status")?;
    let action: Option<String> = row.try_get("control_action")?;
    if row.try_get::<bool, _>("response_only")?
        && matches!(status.as_str(), "FROZEN" | "CLAIMED" | "RUNNING")
    {
        let native = if status == "FROZEN" {
            admit_response_only(db, round, role_id, false).await?
        } else {
            row.try_get::<bool, _>("leased")?
                && row.try_get::<Option<&str>, _>("lease_owner")? == Some(crate::standalone_round::OWNER)
        };
        if !native {
            return Ok(Control::Unsupported);
        }
        return Ok(Control::Accepted(ResultState { round_id: round.into(), status, control_action: action }));
    }
    if !matches!(status.as_str(), "FROZEN" | "PAUSED")
        || row.try_get::<bool, _>("leased")?
        || row.try_get::<bool, _>("contact_authorization_pending")?
        || row.try_get::<&str, _>("delivery_state")? != "PENDING"
        || action.is_some()
    {
        return Ok(Control::Conflict("conversation.control.unavailable"));
    }
    let newer: bool = query_scalar(
        "SELECT EXISTS(SELECT FROM public.conversation_rounds
          WHERE room_id=$1::text::uuid AND id<>$2::text::uuid
            AND status IN ('FROZEN','CLAIMED','RUNNING','WAITING_APPROVAL'))",
    ).bind(room).bind(round).fetch_one(&mut **db).await?;
    if newer {
        return Ok(Control::Conflict("conversation.control.newer_input"));
    }
    if !admit_response_only(db, round, role_id, true).await? {
        return Ok(Control::Unsupported);
    }
    query(
        "UPDATE public.conversation_rounds SET status='FROZEN', response_only=true,control_action=NULL
         WHERE id=$1::text::uuid",
    ).bind(round).execute(&mut **db).await?;
    Ok(Control::Accepted(ResultState { round_id: round.into(), status: "FROZEN".into(), control_action: None }))
}
