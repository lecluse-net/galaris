use super::*;

async fn due(pool: &PgPool, id: Uuid) {
    sqlx::query(
        "UPDATE public.messenger_interactions SET metadata=metadata||jsonb_build_object(
        '_reminder_due',clock_timestamp()-interval '1 minute') WHERE id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
}

async fn scheduled(pool: &PgPool, id: Uuid, hours: i64, delays: Value) {
    let (due, remaining): (DateTime<Utc>, Value) = sqlx::query_as(
        "SELECT (metadata->>'_reminder_due')::timestamptz,metadata->'_reminder_delays'
         FROM public.messenger_interactions WHERE id=$1 AND status='PENDING'",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        (due - Utc::now() - TimeDelta::hours(hours))
            .num_seconds()
            .abs()
            < 90
    );
    assert_eq!(remaining, delays);
}

async fn exercise(pool: &PgPool, id: Uuid, first: i64, second: i64) -> Uuid {
    scheduled(pool, id, first, json!([second * 3600])).await;
    assert_eq!(batch(pool, Some(id)).await.unwrap(), IDLE);
    sqlx::query(
        "UPDATE public.messenger_interactions SET metadata=metadata||jsonb_build_object(
            '_reminder_due',clock_timestamp()+interval '2 minutes') WHERE id=$1",
    ).bind(id).execute(pool).await.unwrap();
    let next = batch(pool, Some(id)).await.unwrap();
    assert!(next > Duration::ZERO && next <= Duration::from_secs(120));
    due(pool, id).await;
    let (a, b) = tokio::join!(batch(pool, Some(id)), batch(pool, Some(id)));
    a.unwrap();
    b.unwrap();
    scheduled(pool, id, second, json!([])).await;
    let receipts: Vec<(Uuid,String,String,String)>=sqlx::query_as(
        "SELECT reminder.id,reminder.text,i.body,i.reference
         FROM public.messenger_interactions i JOIN public.messenger_messages m ON m.id::text=i.prompt_message_id
         JOIN public.messenger_messages reminder ON reminder.metadata->'interaction_reminder_prompt'=to_jsonb(m.id)
         AND reminder.reply_to=m.remote_message_id AND reminder.messenger_room_id=m.messenger_room_id
         AND reminder.sender_messenger_user_id=m.sender_messenger_user_id
         AND reminder.messenger_user_id=m.messenger_user_id AND reminder.status='accepted'
         WHERE i.id=$1")
        .bind(id).fetch_all(pool).await.unwrap();
    assert_eq!(receipts.len(), 1);
    let (reminder, text, body, reference) = &receipts[0];
    assert!(text.contains(body.trim()) && text.contains(&format!("#{reference}")));
    *reminder
}

pub(crate) async fn planner(pool: &PgPool, prompt: Uuid) -> Uuid {
    crate::subscribe_response_events();
    let id:Uuid=sqlx::query_scalar("SELECT id FROM public.messenger_interactions WHERE prompt_message_id=$1 AND kind='planner_clarification'")
        .bind(prompt.to_string()).fetch_one(pool).await.unwrap();
    exercise(pool, id, 4, 20).await
}

pub(crate) async fn process(pool: &PgPool, room: Uuid, role: i32) {
    let id:Uuid=sqlx::query_scalar("SELECT id FROM public.messenger_interactions WHERE room_id=$1 AND kind='process_human_activity'")
        .bind(room.to_string()).fetch_one(pool).await.unwrap();
    exercise(pool, id, 24, 48).await;
    let privilege: i32 = sqlx::query_scalar(
        "DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id=(
        SELECT id FROM public.privileges WHERE code='CHAT_SEND') RETURNING privilege_id",
    )
    .bind(role)
    .fetch_one(pool)
    .await
    .unwrap();
    due(pool, id).await;
    batch(pool, Some(id)).await.unwrap();
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) VALUES($1,$2)")
        .bind(role)
        .bind(privilege)
        .execute(pool)
        .await
        .unwrap();
    batch(pool, Some(id)).await.unwrap();
    let consumed:bool=sqlx::query_scalar("SELECT NOT (metadata ?| ARRAY['_reminder_due','_reminder_delays'])
      AND (SELECT count(*) FROM public.messenger_messages m WHERE m.metadata->>'interaction_reminder_prompt'=i.prompt_message_id)=1
      FROM public.messenger_interactions i WHERE id=$1 AND status='PENDING'").bind(id).fetch_one(pool).await.unwrap();
    assert!(consumed);
}
