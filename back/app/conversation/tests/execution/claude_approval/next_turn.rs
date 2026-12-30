use super::*;

use crate::app::{conversation::deep_text_admission, messenger::native_input::lock_target};

const NEXT: &str = "La réponse précédente suffit-elle pour décider ?";

/// Admit the new canonical input through the Deep text service used by Chat
/// and drive it through the active pinned-CLI queue.
pub(super) async fn qualify(
    pool: &PgPool,
    store: &InferenceStore,
    encryption: &Encryption,
    room: &Room,
    previous: &DeepClaim,
    probe: &ProviderProbe,
    finalized: &Decision,
) {
    let anchor = room.inbound(pool).await;
    let mut db = pool.begin().await.unwrap();
    let target = lock_target(&mut db, room.id, room.requester)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE public.messenger_messages SET text=$2 WHERE id=$1")
        .bind(anchor)
        .bind(NEXT)
        .execute(&mut *db)
        .await
        .unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles (code, label, text_standard_llm_id, created_at, updated_at)
         VALUES ($1,'Fixture',$2,now(),now()) RETURNING id",
    ).bind(format!("deep-next-{}", room.id)).bind(room.model_id).fetch_one(&mut *db).await.unwrap();
    sqlx::query("UPDATE public.agents SET profile_id=$2 WHERE id=$1")
        .bind(room.agent_id)
        .bind(profile)
        .execute(&mut *db)
        .await
        .unwrap();
    // The earlier synthetic fixture bound the same target without the empty
    // revision that normal Chat admission includes.
    sqlx::query("UPDATE public.deep_sessions SET target=$2 WHERE id=$1")
        .bind(previous.session_id)
        .bind(deep_text_admission::native_target(
            room.agent_id,
            previous.driver.code(),
        ))
        .execute(&mut *db)
        .await
        .unwrap();
    let inference = deep_text_admission::admit(
        &mut db,
        store,
        &target,
        crate::app::conversation::text_admission::Turn {
            message_id: anchor,
            text: NEXT,
            reply: None,
            language: "fr",
            image_uri: None,
        },
        Some(encryption),
    )
    .await
    .unwrap();
    let (submission, session): (Uuid, Uuid) =
        sqlx::query_as("SELECT id,session_id FROM public.deep_submissions WHERE message_id=$1")
            .bind(anchor)
            .fetch_one(&mut *db)
            .await
            .unwrap();
    assert_eq!(session, previous.session_id);
    db.commit().await.unwrap();

    let (state, lease) = wait_deep_resolution(pool, submission).await;
    assert_eq!(state, "completed");
    assert_eq!(lease, None);
    let linked: String = sqlx::query_scalar(
        "SELECT m.reply_to FROM public.deep_submissions d
         JOIN public.messenger_messages m ON m.id=d.response_message_id WHERE d.id=$1",
    )
    .bind(submission)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(linked, anchor.to_string());
    {
        let requests = probe.generation.lock().unwrap();
        assert_eq!(requests.len(), 3);
        let next_request = &requests[2];
        let dialogue = next_request["messages"].to_string();
        assert!(dialogue.contains(ANSWER) && dialogue.contains(NEXT));
        assert!(!dialogue.contains(TOOL_USE));
        assert!(!dialogue.contains("tool_result"));
    }
    assert_eq!(&decision(pool, previous).await, finalized);
    assert_eq!(operations(pool, previous).await, (2, 2, 2, 1));
    let mut next = previous.clone();
    next.submission_id = submission;
    next.lease_token = inference;
    assert_eq!(operations(pool, &next).await, (2, 1, 1, 0));
}
