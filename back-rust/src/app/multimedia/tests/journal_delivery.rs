use super::*;

/// Keep the channel setting, operator checks and their side effects inside the
/// same rollback-only transaction. The caller reuses the unresolved receipt.
pub(super) async fn exercise(
    pool: &PgPool,
    run: Uuid,
    receipt: Uuid,
    agent: i32,
    file: Uuid,
    size: usize,
) {
    let mut tx = pool.begin().await.unwrap();
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let user: i32 = sqlx::query_scalar(
        "SELECT a.user_id FROM agents a JOIN multimedia_generations g ON g.agent_id=a.id
         WHERE a.id=$1 AND g.id=$2 FOR SHARE OF a",
    )
    .bind(agent)
    .bind(run)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(
        crate::core::authorize::lock_any(&mut tx, user, None, &["SERVICE_EDIT"])
            .await
            .unwrap()
    );
    let code = format!("archive-{}", Uuid::new_v4().simple());
    let connection: i32 = sqlx::query_scalar(
        "WITH service AS (
            INSERT INTO public.services(code,label,description,connection_schema,messenger_config)
            VALUES($1,'Synthetic archive','','{}',$2) RETURNING id
         )
         INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$3,true FROM service RETURNING id",
    )
    .bind(&code)
    .bind(
        json!({"service":"matrix","settings":{"homeserver":"https://matrix.example.test"},
        "param_map":{"user_id":"login"}}),
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
         VALUES($1,'login','@archive:example.test')",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "WITH room AS (
           INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,conversation_type)
           VALUES(gen_random_uuid(),$1,'!recording:example.test','Synthetic archive','text')
           RETURNING id, external_id
         ), message AS (
           INSERT INTO public.messenger_messages(id,connection_id,service_id,platform,remote_message_id,
             direction,messenger_room_id,room_id,text,metadata)
           SELECT gen_random_uuid(),$1,c.service_id,'matrix','synthetic-recording','inbound',
                  room.id,room.external_id,'','{}' FROM room JOIN public.connections c ON c.id=$1
           RETURNING id
         ), file AS (
           INSERT INTO public.messenger_files(id,connection_id,name,kind,size_bytes)
           VALUES($2,$1,'Synthetic recording.mp3','audio',$3) RETURNING id
         )
         INSERT INTO public.messenger_message_files(message_id,position,file_id)
         SELECT message.id,0,file.id FROM message CROSS JOIN file",
    ).bind(connection).bind(file).bind(size as i64).execute(&mut *tx).await.unwrap();
    let reference = format!("{code}://!recording:example.test/{file}");
    let other_room = format!("{code}://!other:example.test/{file}");
    let repair = async |db: &mut Transaction<'_, Postgres>, uri: &str| {
        store::resolve_delivery(
            db,
            run,
            receipt,
            user,
            1,
            "Reviewed the recording in the target room.",
            store::Repair::Attach(uri),
            &state,
        )
        .await
    };
    let checkpoint: serde_json::Value =
        sqlx::query_scalar("SELECT checkpoint FROM multimedia_generations WHERE id=$1")
            .bind(run)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    for bad in [
        json!({"multimedia_version":2}),
        json!({"output_manifest":[{"external_id":"partial"}]}),
    ] {
        sqlx::query("UPDATE multimedia_generations SET checkpoint=$2 WHERE id=$1")
            .bind(run)
            .bind(bad)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert!(matches!(
            repair(&mut tx, &reference).await,
            Err(store::RepairError::Rejected(
                "Invalid multimedia checkpoint"
            ))
        ));
    }
    sqlx::query("UPDATE multimedia_generations SET checkpoint=$2 WHERE id=$1")
        .bind(run)
        .bind(checkpoint)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE public.params SET value='[]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        repair(&mut tx, &reference).await,
        Err(store::RepairError::Conflict)
    ));
    sqlx::query(
        r#"UPDATE public.params SET value='["matrix"]' WHERE name='MESSENGER_ENABLED_CHANNELS'"#,
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(matches!(
        repair(&mut tx, &other_room).await,
        Err(store::RepairError::Conflict)
    ));
    let before = store::list_receipts(&mut *tx, run).await.unwrap();
    assert!(before[0].uri.is_none());
    repair(&mut tx, &reference).await.unwrap();
    let after = store::list_receipts(&mut *tx, run).await.unwrap();
    assert_eq!(after[0].uri.as_deref(), Some(reference.as_str()));
    tx.rollback().await.unwrap();
}
