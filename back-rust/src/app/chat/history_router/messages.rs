use super::*;
use crate::core::user::LocalizedAccount;
use axum::extract::RawQuery;
use std::sync::Arc;

enum Read {
    Import(i32),
    Complete(MessagePage),
}

pub(super) async fn read<const COEXIST: bool>(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path(room): Path<String>,
    RawQuery(query): RawQuery,
) -> Result<Json<MessagePage>, ApiError> {
    let invalid = || invalid_filters(&headers);
    let room = room.parse::<Uuid>().map_err(|_| invalid())?;
    // Starlette selects the last value of a repeated scalar query parameter.
    let params: std::collections::HashMap<_, _> =
        url::form_urlencoded::parse(query.as_deref().unwrap_or_default().as_bytes()).collect();
    let number = |name: &str| {
        params
            .get(name)
            .map(|raw| raw.trim().parse::<i64>().map_err(|_| invalid()))
            .transpose()
    };
    let page = number("page")?.unwrap_or(1);
    let size = number("page_size")?.unwrap_or(50);
    let agent = number("agent_id")?
        .map(i32::try_from)
        .transpose()
        .map_err(|_| invalid())?;
    let cursor: Option<&str> = params.get("history_cursor").map(|value| value.as_ref());
    if page < 1 || !(1..=500).contains(&size) || cursor.is_some_and(|s| s.chars().count() > 512) {
        return Err(invalid());
    }

    // Do not hold member or authorization locks across a provider request.
    // Recheck the room and role before returning even an already imported page.
    let mut attempted = None;
    let mut imported = None;
    loop {
        let result = read_room_snapshot(
            &state,
            &actor,
            &headers,
            room,
            agent,
            |db, membership, actor, headers| {
                let imported: Option<Arc<native_history::talk::Page>> = imported.clone();
                let has_cursor = cursor.is_some();
                Box::pin(async move {
                    if page == 1 || has_cursor {
                        let target = membership.history_connection();
                        match (attempted, target) {
                            (None, Some(connection)) => return Ok(Read::Import(connection)),
                            (Some(_), _) if target != attempted => {
                                return Err(RoomReadError::Api(forbidden(headers)));
                            }
                            _ => {}
                        }
                    }
                    let mut result = native_history::list(
                        db,
                        &membership,
                        actor,
                        page,
                        size,
                        imported.as_deref(),
                        has_cursor,
                    )
                    .await?;
                    if agent.is_none() {
                        let candidates = result.deep_submission_ids();
                        if !candidates.is_empty() && COEXIST {
                            let forkable =
                                crate::app::conversation::deep_control::coexist_forkable_replies(
                                    db,
                                    room,
                                    actor.user.id,
                                    &candidates,
                                )
                                .await?;
                            result.mark_forkable(&forkable);
                        } else if !candidates.is_empty()
                            && lock_human_dialogue_for_role(
                                db,
                                membership.agent_id,
                                actor.user.id,
                                actor.role_id,
                            )
                            .await?
                        {
                            let forkable =
                                forkable_replies(db, room, actor.user.id, &candidates).await?;
                            result.mark_forkable(&forkable);
                        }
                    }
                    Ok(Read::Complete(result))
                })
            },
        )
        .await?;
        match result {
            Read::Complete(page) => return Ok(Json(page)),
            Read::Import(connection) => {
                attempted = Some(connection);
                imported =
                    native_history::talk::synchronize(&state, room, connection, size, cursor)
                        .await
                        .map(Arc::new);
            }
        }
    }
}
