use super::*;

pub(super) async fn attach(pool: &PgPool, pending: &Value) -> Uuid {
    let request = Uuid::parse_str(pending["request_id"].as_str().unwrap()).unwrap();
    let id = Uuid::new_v4();
    sqlx::query("WITH prompt AS (
        INSERT INTO messenger_interactions(id,reference,kind,agent_id,user_id,title,metadata,options)
        SELECT $2,$3,'tool_action_authorization',agent_id,'user:'||approver_user_id::text,'Synthetic approval',
          jsonb_build_object('authorization_request_id',id,'idempotency_key','authorization:'||id::text,'_body_html','fixture'),
          '[{\"id\":\"allow_always\",\"label\":\"Always allow\"}]'::jsonb
        FROM service_action_authorizations WHERE id=$1 AND status='pending' RETURNING id
    ) UPDATE service_action_authorizations SET interaction_id=prompt.id FROM prompt WHERE service_action_authorizations.id=$1")
        .bind(request).bind(id).bind(&id.simple().to_string()[..12]).execute(pool).await.unwrap();
    id
}

pub(super) async fn expire(
    pool: &PgPool,
    client: &Client,
    base: &str,
    token: &str,
    pending: &Value,
) {
    let id = attach(pool, pending).await;
    sqlx::query("UPDATE service_action_authorizations SET expires_at=now()-interval '1 second' WHERE interaction_id=$1")
        .bind(id).execute(pool).await.unwrap();
    let url = format!("{base}/{}/answer", pending["request_id"].as_str().unwrap());
    assert_eq!(
        post(client, &url, token, json!({"approved":true}))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let expired:bool=sqlx::query_scalar("SELECT a.status='expired' AND a.wake_due_at IS NOT NULL AND a.encrypted_arguments IS NULL
        AND i.status='PENDING' AND i.expires_at<=now() AND i.resolution IS NULL FROM service_action_authorizations a
        JOIN messenger_interactions i ON i.id=a.interaction_id WHERE i.id=$1")
        .bind(id).fetch_one(pool).await.unwrap();
    assert!(expired);
}

pub(super) async fn settled(pool: &PgPool, id: Uuid) {
    let resolution:Value=sqlx::query_scalar("SELECT resolution FROM messenger_interactions WHERE id=$1 AND status='RESOLVED' AND resolved_at IS NOT NULL")
        .bind(id).fetch_one(pool).await.unwrap();
    assert_eq!(resolution["option_id"], "allow_always");
    assert_eq!(resolution["text"], "Always allow");
    assert!(resolution["metadata"].get("_body_html").is_none());
}
