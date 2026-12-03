//! Compose Process's final delivery fence with the native private Chat owner.

use galaris_chat::standalone_choices::{ProcessPrompt, stage_process_prompt};
use galaris_database::{Error, PgPool};
use galaris_messenger::standalone_choices as messenger;
use galaris_process::execution_human as process;

pub async fn deliver_one(pool: &PgPool) -> Result<bool, Error> {
    for candidate in process::pending_binary_choices(pool).await? {
        let mut tx = pool.begin().await?;
        let room = messenger::eligible_binary_room(
            &mut tx,
            candidate.agent_id,
            candidate.assigned_user_id,
        )
        .await?;
        let target = match room {
            Some(room) => {
                messenger::lock_delivery_target(
                    &mut tx,
                    candidate.agent_id,
                    candidate.assigned_user_id,
                    &room,
                )
                .await?
            }
            None => None,
        };
        let Some(current) =
            process::lock_binary_delivery(&mut tx, &candidate.run_id, &candidate.attempt_id)
                .await?
        else {
            tx.rollback().await?;
            continue;
        };
        let Some(target) = target.filter(|value| {
            value.requester == current.assigned_user_id && value.agent == current.agent_id
        }) else {
            process::defer_binary_delivery(&mut tx, &current).await?;
            tx.commit().await?;
            continue;
        };
        stage_process_prompt(
            &mut tx,
            &target,
            ProcessPrompt {
                run: &current.run_id,
                attempt: &current.attempt_id,
                title: &current.title,
                prompt: &current.prompt,
                input: &current.inputs,
            },
        )
        .await?;
        if !process::acknowledge_binary_delivery(&mut tx, &current, &target.room).await? {
            return Err(Error::Protocol(
                "Private Chat prompt lost its Process delivery fence".into(),
            ));
        }
        tx.commit().await?;
        return Ok(true);
    }
    Ok(false)
}
