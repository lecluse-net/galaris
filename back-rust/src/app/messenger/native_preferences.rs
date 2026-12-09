//! Local viewer preferences belong to a canonical Messenger membership.

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::native_history::membership_for_update;

pub(crate) enum Change<'a> {
    Mute(bool),
    Archive(bool),
    Presentation {
        label: &'a str,
        show_last_message: bool,
    },
}

pub(crate) async fn update(
    db: &mut Transaction<'_, Postgres>,
    room: Uuid,
    viewer: i32,
    change: Change<'_>,
) -> Result<bool, sqlx::Error> {
    let Some(member) = membership_for_update(db, room, viewer).await? else {
        return Ok(false);
    };
    let updated = match change {
        Change::Mute(muted) => sqlx::query("UPDATE public.messenger_room_users SET muted=$3 WHERE room_id=$1 AND user_id=$2")
            .bind(room).bind(member.identity_id).bind(muted).execute(&mut **db).await?,
        Change::Archive(archived) => sqlx::query("UPDATE public.messenger_room_users SET archived=$3 WHERE room_id=$1 AND user_id=$2")
            .bind(room).bind(member.identity_id).bind(archived).execute(&mut **db).await?,
        Change::Presentation { label, show_last_message } => sqlx::query(
            "UPDATE public.messenger_room_users SET custom_label=$3,show_last_message=$4 WHERE room_id=$1 AND user_id=$2",
        ).bind(room).bind(member.identity_id).bind(label).bind(show_last_message).execute(&mut **db).await?,
    };
    Ok(updated.rows_affected() == 1)
}
