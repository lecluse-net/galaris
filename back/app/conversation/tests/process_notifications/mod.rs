use super::*;
use crate::app::messenger::{
    native_events,
    native_input::{self, TextInput},
};
use serde_json::json;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_conversation_process_notifications_publish_once_to_the_original_chat()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let mut tx = pool.begin().await?;
    let target = native_input::tests::fixture(&mut tx).await?;
    let (agent, user, room) = (target.agent_id, target.requester, target.room_id);
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("notification-{room}"))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    let message = native_input::insert(
        &mut tx,
        &target,
        &TextInput {
            client_id: Uuid::new_v4(),
            text: "Produce the synthetic report.",
            format: None,
            expected_deep: None,
            reply: None,
            language: "fr",
            resource_uris: &[],
            displayed_repository: None,
            project_task_id: None,
            context_hash: None,
            context_service: None,
        },
        None,
    )
    .await?
    .unwrap();
    let round = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.conversation_rounds(id,room_id,requester_user_id,language,status)
        VALUES($1,$2,$3,'fr','COMPLETED')",
    )
    .bind(round)
    .bind(room)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence)
        VALUES($1,$2,'input',1)",
    )
    .bind(round)
    .bind(message)
    .execute(&mut *tx)
    .await?;
    let definition:i32=sqlx::query_scalar("WITH share AS (
        INSERT INTO public.share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id)
        INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
        SELECT $1,id,$2,'Synthetic result',(SELECT id FROM share),'process' FROM public.services WHERE code='chat' RETURNING id")
        .bind(agent).bind(room.to_string()).fetch_one(&mut *tx).await?;
    let doc = Uuid::new_v4();
    let uri = format!("document://{doc}");
    sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'document')")
        .bind(doc)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,resource_id,content,content_hash,size_bytes,created_by)
        VALUES($1,$1,'document','Synthetic report',$2,'native',$3,'<p>Report</p>',encode(sha256(convert_to('<p>Report</p>','UTF8')),'hex'),13,$2)")
        .bind(doc).bind(user).bind(doc.to_string()).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.share_grants(id,share_id,agent_id,can_write) VALUES(gen_random_uuid(),$1,$2,false)")
        .bind(doc).bind(agent).execute(&mut *tx).await?;
    let success = Uuid::new_v4();
    let failed = Uuid::new_v4();
    let uncertain = Uuid::new_v4();
    let snapshot = json!({"process_label":"Synthetic result","definition":{"graph":{"schema_version":"galaris.bpmn/v2"}}});
    let output = json!({"amount":{"type":"int","value":0},"valid":{"type":"bool","value":false},
        "documents":{"type":"array","value":[{"type":"Document","value":uri},{"type":"Document","value":uri},
              {"type":"Document","value":format!("document://{}",Uuid::new_v4())}]}});
    for (id, status) in [
        (success, "running"),
        (failed, "error"),
        (uncertain, "cancelled"),
    ] {
        sqlx::query("WITH run AS (INSERT INTO public.process_runs(id,process_id,launcher_agent_id,requester_user_id,engine_code,
            correlation_id,callback_token,launch_snapshot,engine_metadata,status,output,error_message)
            VALUES(gen_random_uuid(),$1,$2,$3,'galaris',$4,'private-sentinel',$5,$6,$7,$8,'Synthetic issue') RETURNING id)
            INSERT INTO public.conversation_process_links(id,round_id,process_run_id,action_key)
            SELECT $9,$10,id,$4 FROM run")
            .bind(definition).bind(agent).bind(user).bind(id.to_string()).bind(&snapshot)
            .bind(json!({"native":{"summary":"Report ready."}})).bind(status).bind(&output)
            .bind(id).bind(round).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE public.conversation_process_links SET notification_state='SENDING',
        notification_lease_token=gen_random_uuid(),notification_lease_expires_at=now()-interval '1 minute',notification_attempt_count=1 WHERE id=$1")
        .bind(uncertain).execute(&mut *tx).await?;
    tx.commit().await?;

    scan(&pool, None, Some(success)).await?;
    sqlx::query(
        "UPDATE public.process_runs p SET status='success',finished_at=clock_timestamp()
        FROM public.conversation_process_links l WHERE l.id=$1 AND p.id=l.process_run_id",
    )
    .bind(success)
    .execute(&pool)
    .await?;
    assert!(matches!(
        publish(&pool, success).await,
        Err(InferenceError::Forbidden)
    ));
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code IN ('CHAT_SEND','DOCUMENT_ACCESS')")
        .bind(role).execute(&pool).await?;
    // The observer runs after the journal insert. Its failure must undo both
    // delivery and acknowledgment, so a new worker may safely retry.
    let blocked = native_events::with_test_observer(
        |_, _| Box::pin(async { Err(sqlx::Error::Protocol("synthetic interruption".into())) }),
        publish(&pool, success),
    )
    .await;
    assert!(matches!(blocked, Err(InferenceError::Storage)));
    let clean:bool=sqlx::query_scalar("SELECT notification_state='PENDING' AND notification_attempt_count=0
        AND NOT EXISTS(SELECT FROM public.messenger_messages WHERE messenger_room_id=$2 AND direction='outbound')
        FROM public.conversation_process_links WHERE id=$1").bind(success).bind(room).fetch_one(&pool).await?;
    assert!(clean);
    let mut busy = pool.begin().await?;
    sqlx::query("SELECT id FROM public.messenger_rooms WHERE id=$1 FOR UPDATE")
        .bind(room).execute(&mut *busy).await?;
    let (_, deferred) = tokio::time::timeout(
        Duration::from_secs(2), scan(&pool, None, Some(success)),
    ).await??;
    assert!(deferred);
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT notification_state FROM public.conversation_process_links WHERE id=$1",
        ).bind(success).fetch_one(&pool).await?,
        "PENDING"
    );
    busy.rollback().await?;
    let (one, two) = tokio::join!(
        scan(&pool, None, Some(success)),
        scan(&pool, None, Some(success))
    );
    one?;
    two?;
    for id in [success, failed, uncertain, uncertain] {
        scan(&pool, None, Some(id)).await?;
    }
    let messages:Vec<(Uuid,String,Value)>=sqlx::query_as("SELECT l.id,m.text,m.metadata FROM public.conversation_process_links l
        JOIN public.messenger_messages m ON m.id=l.notification_message_id AND m.messenger_room_id=$1
        WHERE l.round_id=$2 AND l.notification_state='DELIVERED' AND l.notification_attempt_count=1
          AND l.notification_lease_token IS NULL AND m.status='accepted' AND m.direction='outbound'
          AND m.metadata->'process_run_id'=to_jsonb(l.process_run_id) AND m.metadata->'conversation_process_link_id'=to_jsonb(l.id)")
          .bind(room).bind(round).fetch_all(&pool).await?;
    assert_eq!(messages.len(), 2);
    for (id, text, metadata) in messages {
        if id == success {
            assert!(text.starts_with("Synthetic result — terminé.\n\nReport ready."));
            assert!(text.contains("amount : 0") && text.contains("valid : false"));
            assert!(
                text.contains("documents[2] : Synthetic report")
                    && text.contains("documents[3] : Pièce jointe indisponible")
            );
            assert_eq!(metadata["resource_uris"], json!([uri]));
        } else {
            assert_eq!(
                text,
                "Synthetic result — arrêté avec l’état error.\n\nSynthetic issue"
            );
            assert!(metadata.get("resource_uris").is_none());
        }
    }
    let unknown:bool=sqlx::query_scalar("SELECT notification_state='UNKNOWN' AND notification_attempt_count=1
        AND notification_lease_token IS NULL AND notification_message_id IS NULL
        AND (SELECT count(*) FROM public.messenger_messages WHERE messenger_room_id=$2 AND direction='outbound')=2
        FROM public.conversation_process_links WHERE id=$1").bind(uncertain).bind(room).fetch_one(&pool).await?;
    assert!(unknown);
    Ok(())
}
