//! Chat proves the human owner's canonical browser-call scope. Signalling and
//! peer ownership are still separate; this port does not mount a route.

use galaris_database::{Error, PgConnection, Postgres, Transaction, query_scalar};
use galaris_messenger::standalone_room_read as journal;
use galaris_voice::browser_supervisor::Binding;

use crate::standalone_room_read::Caller;

pub const PRIVILEGES: &[&str] = &["CHAT_CALL"];

#[derive(Debug, PartialEq, Eq)]
pub enum Rejection {
    Denied,
    RoomNotFound,
    ChatDisabled,
    AgentUnavailable,
}

type Decision<T> = Result<Result<T, Rejection>, Error>;

pub struct RoomAdmission {
    pub binding: Binding,
    pub enabled: bool,
    pub agent_available: bool,
}

/// A Chat call has no agent impersonation and no dependency on CHAT_ACCESS or
/// CHAT_SEND. The caller supplies the currently authenticated effective codes.
/// Membership and the channel flags must be read in one caller-owned snapshot.
pub async fn room(
    db: &mut PgConnection,
    caller: Caller<'_>,
    canonical_room: &str,
) -> Decision<RoomAdmission> {
    if !caller.codes.iter().any(|code| code == PRIVILEGES[0]) {
        return Ok(Err(Rejection::Denied));
    }
    if !canonical_room_id(canonical_room) {
        return Ok(Err(Rejection::RoomNotFound));
    }
    let Some(owner) = journal::native_owner(db, caller.user, canonical_room).await? else {
        return Ok(Err(Rejection::RoomNotFound));
    };
    let Some(binding) = Binding::new(
        caller.user,
        owner.agent_id,
        owner.connection_id,
        canonical_room,
        &owner.external_id,
    ) else {
        return Ok(Err(Rejection::RoomNotFound));
    };
    Ok(Ok(RoomAdmission {
        binding,
        enabled: journal::native_chat_globally_enabled(db).await?,
        agent_available: owner.available,
    }))
}

/// Canonical room reads remain authorized when the channel is switched off,
/// but the existing start-call route reports the channel disabled first.
pub async fn for_start(
    db: &mut PgConnection,
    caller: Caller<'_>,
    canonical_room: &str,
) -> Decision<Binding> {
    if !caller.codes.iter().any(|code| code == PRIVILEGES[0]) {
        return Ok(Err(Rejection::Denied));
    }
    if !journal::native_chat_globally_enabled(db).await? {
        return Ok(Err(Rejection::ChatDisabled));
    }
    Ok(room(db, caller, canonical_room).await?.and_then(|room| {
        if !room.enabled {
            return Err(Rejection::ChatDisabled);
        }
        if !room.agent_available {
            return Err(Rejection::AgentUnavailable);
        }
        Ok(room.binding)
    }))
}

/// Reject a repointed room or a different authenticated owner after the
/// negotiation I/O. A later RTC adapter still owns media/profile readiness.
pub async fn still_admitted(
    db: &mut PgConnection,
    caller: Caller<'_>,
    expected: &Binding,
) -> Result<bool, Error> {
    Ok(for_start(db, caller, expected.canonical_room())
        .await?
        .is_ok_and(|current| &current == expected))
}

/// Hold the existing direct-room and human membership grant through the
/// caller's short write transaction. This is not a guard across SDP, ICE,
/// or provider I/O.
pub async fn lock_admitted(
    db: &mut Transaction<'_, Postgres>,
    caller: Caller<'_>,
    expected: &Binding,
) -> Result<bool, Error> {
    if caller.user != expected.owner() || !caller.codes.iter().any(|code| code == PRIVILEGES[0]) {
        return Ok(false);
    }
    let locked: Option<bool> = query_scalar(
        "SELECT true FROM public.messenger_rooms r
            JOIN public.connections c ON c.id=r.connection_id
            JOIN public.services s ON s.id=c.service_id
            JOIN public.messenger_room_users m ON m.room_id=r.id AND m.role='owner'
            JOIN public.messenger_users u ON u.id=m.user_id AND u.service_id=s.id
           WHERE r.id=$1::text::uuid AND r.external_id=$2 AND r.kind='direct'
             AND r.deleted_at IS NULL AND c.id=$3 AND c.agent_id=$4 AND c.active AND s.code='chat'
             AND u.galaris_user_id=$5 AND u.external_id='user:' || $5::int::text
             AND u.deleted_at IS NULL AND NOT u.is_ai
           FOR SHARE OF r,c,m,u",
    )
    .bind(expected.canonical_room())
    .bind(expected.external_room())
    .bind(expected.connection())
    .bind(expected.agent())
    .bind(expected.owner())
    .fetch_optional(&mut **db)
    .await?;
    Ok(locked == Some(true) && still_admitted(db, caller, expected).await?)
}

fn canonical_room_id(room: &str) -> bool {
    room.len() == 36
        && room.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')
            }
        })
}

#[cfg(test)]
#[path = "browser_call_admission_tests.rs"]
mod tests;
