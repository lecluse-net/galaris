//! Chat's per-recipient authorization for committed native text events.

use galaris_agent::{authorization::managed_for_read, dialogue::human_scope_for_read};
use galaris_conversation::standalone_events;
use galaris_database::{Error, PgConnection};
use galaris_messenger::{
    standalone_event_scope::direct_text_membership,
    standalone_room_read::{native_owner, visible_room_message_ids},
};

/// `Some(true)` is personal scope, `Some(false)` is read-only delegation.
/// A former personal member whose dialogue is revoked does not fall back
/// to the delegation branch.
pub async fn room_scope(
    db: &mut PgConnection,
    user: i32,
    codes: &[String],
    room: &str,
) -> Result<Option<bool>, Error> {
    if !codes.iter().any(|code| code == "CHAT_ACCESS") {
        return Ok(None);
    }
    let Some(member) = direct_text_membership(db, user, room).await? else {
        return Ok(None);
    };
    if member.personal {
        let allowed = human_scope_for_read(db, user, codes)
            .await?
            .binary_search(&member.agent)
            .is_ok();
        return Ok(allowed.then_some(true));
    }
    if member.represented_agent
        && codes.iter().any(|code| code == "CHAT_IMPERSONATE")
        && managed_for_read(db, member.agent, user, codes).await?
    {
        return Ok(Some(false));
    }
    Ok(None)
}

/// A call wakeup follows legacy Chat visibility. The subject always requires
/// CHAT_ACCESS. A CHAT_CALL owner has the internal room path even if text
/// dialogue is off; other viewers keep only their existing text scope.
pub async fn call_room_scope(
    db: &mut PgConnection,
    user: i32,
    codes: &[String],
    room: &str,
) -> Result<bool, Error> {
    if !codes.iter().any(|code| code == "CHAT_ACCESS") {
        return Ok(false);
    }
    if codes.iter().any(|code| code == "CHAT_CALL") && native_owner(db, user, room).await?.is_some()
    {
        return Ok(true);
    }
    Ok(room_scope(db, user, codes, room).await?.is_some())
}

pub async fn round_message(
    db: &mut PgConnection,
    room: &str,
    round: &str,
    message: &str,
    published: bool,
) -> Result<bool, Error> {
    if !standalone_events::linked_message(db, room, round, message, published).await? {
        return Ok(false);
    }
    Ok(visible_room_message_ids(db, room, &[message.to_owned()])
        .await?
        .contains(message))
}
