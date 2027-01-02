use super::*;
use serde_json::Value;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_mail_approval_notifications_retry_once_and_repair_without_smtp()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let id = Uuid::new_v4();
    let (agent, user, role): (i32, i32, i32) = sqlx::query_as(
        "WITH reviewer AS (
           INSERT INTO users(email,hashed_password,is_active,language)
           VALUES($1||'@example.invalid','fixture',true,'fr') RETURNING id
         ), r AS (INSERT INTO roles(code) VALUES($1) RETURNING id),
         membership AS (INSERT INTO assignments(user_id,role_id,is_default)
             SELECT reviewer.id,r.id,true FROM reviewer,r),
         grant_edit AS (INSERT INTO role_privileges(role_id,privilege_id)
             SELECT r.id,p.id FROM r,privileges p WHERE p.code='MAIL_EDIT'),
         t AS (INSERT INTO titles(label,gender) VALUES($1,'N') RETURNING id),
         a AS (INSERT INTO agents(user_id,title_id,code,first_name,last_name)
             SELECT reviewer.id,t.id,$1,'Approval','Fixture' FROM reviewer,t RETURNING id),
         chat AS (INSERT INTO connections(service_id,agent_id,active)
             SELECT s.id,a.id,true FROM services s,a WHERE s.code='chat')
         SELECT a.id,reviewer.id,r.id FROM a,reviewer,r",
    )
    .bind(format!("review-{}", id.simple()))
    .fetch_one(&pool)
    .await?;
    let seed = async |delivery: Uuid| {
        sqlx::query("INSERT INTO mail_outbound_deliveries(id,agent_id,approver_user_id,
            sender_address,to_addresses,subject,body,html_body,attachment_metadata,
            idempotency_key,payload_fingerprint,rfc_message_id,ai_disclosure_version,
            status,approval_required,raw_message,accepted_recipients,rejected_recipients)
            VALUES($1,$2,$3,'alice@example.invalid','[\"bob@example.invalid\"]','Synthetic approval',
              repeat('é',6000)||'beyond-preview','<p>````</p>',
              '[{\"filename\":\"sample.csv\",\"size\":32,\"uri\":\"private-attachment\"}]',
              $4,'fixture','synthetic@example.invalid','1','pending_approval',true,
              convert_to('private-MIME','UTF8'),0,0)")
         .bind(delivery).bind(agent).bind(user).bind(delivery.to_string()).execute(&pool).await
    };
    seed(id).await?;
    assert!(due(&pool).await?.pending.contains(&id));
    let count = async || {
        sqlx::query_scalar::<_,i64>(
        "SELECT count(*) FROM messenger_interactions WHERE agent_id=$1 AND kind='mail_approval'"
    ).bind(agent).fetch_one(&pool).await
    };
    attempt(&pool, id).await?;
    assert_eq!(count().await?, 0);
    assert!(!due(&pool).await?.pending.contains(&id));
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='PERMISSION_DECIDE'",
    )
    .bind(role)
    .execute(&pool)
    .await?;
    // The failed attempt's retry deadline survives a restart.
    attempt(&pool, id).await?;
    assert_eq!(count().await?, 0);
    let retry = async || {
        sqlx::query(
            "UPDATE mail_outbound_deliveries SET approval_notification_after=now(),
        approval_notified_at=NULL WHERE id=$1",
        )
        .bind(id)
        .execute(&pool)
        .await
    };
    retry().await?;
    let (a, b) = tokio::join!(Box::pin(attempt(&pool, id)), Box::pin(attempt(&pool, id)));
    a?;
    b?;
    assert_eq!(count().await?, 1);
    let (choice,room,options,text,message):(Uuid,String,Value,String,Uuid)=sqlx::query_as(
        "SELECT i.id,i.room_id,i.options,m.text,m.id FROM messenger_interactions i
         JOIN messenger_messages m ON m.id::text=i.prompt_message_id AND m.messenger_room_id::text=i.room_id
         JOIN mail_outbound_deliveries d ON d.id::text=i.metadata->>'delivery_id'
         WHERE d.id=$1 AND d.approval_notified_at IS NOT NULL AND d.status='pending_approval'
           AND convert_from(d.raw_message,'UTF8')='private-MIME' AND i.kind='mail_approval'
           AND i.user_id='user:'||d.approver_user_id::text AND i.status='PENDING'
           AND i.expires_at IS NULL
           AND m.platform='internal' AND m.direction='outbound'"
    ).bind(id).fetch_one(&pool).await?;
    assert_eq!(options[0]["id"], "approve");
    assert_eq!(options[1]["label"], "Refuser");
    for expected in [
        "alice@example.invalid",
        "sample.csv",
        "Destinataires",
        "```````json",
        &"é".repeat(6000),
    ] {
        assert!(text.contains(expected));
    }
    for private in ["private-MIME", "private-attachment", "beyond-preview"] {
        assert!(!text.contains(private));
    }
    retry().await?;
    attempt(&pool, id).await?;
    assert_eq!(count().await?, 1);
    let prompt: Uuid = sqlx::query_scalar(
        "SELECT prompt_message_id::uuid FROM messenger_interactions WHERE id=$1",
    )
    .bind(choice)
    .fetch_one(&pool)
    .await?;
    assert_eq!(prompt, message, "A retry must reuse the original prompt");
    // Python persisted the choice before sending its prompt. Restore the
    // missing prompt on that exact choice and preserve the original body.
    let other = Uuid::new_v4();
    let interrupted = Uuid::new_v4();
    seed(other).await?;
    sqlx::query(
        "INSERT INTO messenger_interactions(id,reference,kind,agent_id,connection_id,service_id,
          room_id,user_id,title,body,options,metadata,expires_at)
        SELECT $2,$3,kind,agent_id,connection_id,service_id,room_id,user_id,title,
           'Saved review',options,$4,expires_at FROM messenger_interactions WHERE id=$1",
    )
    .bind(choice)
    .bind(interrupted)
    .bind(&other.simple().to_string()[..12])
    .bind(
        serde_json::json!({"delivery_id":other,"idempotency_key":format!("mail-approval:{other}")}),
    )
    .execute(&pool)
    .await?;
    let active = due(&pool).await?;
    assert!(active.pending.contains(&other));
    attempt(&pool, other).await?;
    assert_eq!(count().await?, 2);
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM messenger_interactions i JOIN messenger_messages m
         ON m.id::text=i.prompt_message_id WHERE i.id=$1 AND i.room_id=$2 AND m.text LIKE '%Saved review%')"
    ).bind(interrupted).bind(room).fetch_one(&pool).await?);
    sqlx::query("UPDATE mail_outbound_deliveries SET status='rejected' WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    assert!(active.withdrawals(&pool).await?.contains(&id));
    assert!(due(&pool).await?.withdrawals(&pool).await?.contains(&id));
    withdraw(&pool, id).await?;
    assert!(!due(&pool).await?.withdrawals(&pool).await?.contains(&id));
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT i.expires_at<=clock_timestamp() AND d.approval_notification_after IS NULL
          AND d.status='rejected' FROM messenger_interactions i CROSS JOIN mail_outbound_deliveries d
          WHERE i.id=$1 AND d.id=$2"
    ).bind(choice).bind(id).fetch_one(&pool).await?);
    Ok(())
}
