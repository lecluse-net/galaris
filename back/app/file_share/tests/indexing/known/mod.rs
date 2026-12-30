use super::*;
use super::super::tests::{clear_rules, index_rules, recorded};
use crate::app::file_share::test_support::{agent, user};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_file_index_known_refresh_preserves_chat_identity_and_rejects_stale_rebinding()
-> Result<(), sqlx::Error> {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (owner, _) = user(&pool, &[]).await;
    let agent = agent(&pool, owner).await;
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    let mut tx = pool.begin().await?;
    let (connection, service): (i32, i32) = sqlx::query_as(
        "INSERT INTO public.connections(agent_id,service_id,active)
         SELECT $1,id,true FROM public.services WHERE code='chat' RETURNING id,service_id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES($1,'services.fileindexing','known_uris')",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    let room = Uuid::new_v4();
    let file = Uuid::new_v4();
    let uri = format!("chat://{room}/{file}");
    sqlx::query("INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
        VALUES($1,$2,$1::uuid::text,'Fixture','direct','text')")
        .bind(room).bind(connection).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO files(id,name,media_type,size_bytes,sha256,backend,storage_key)
        VALUES($1,'Latest.txt','text/plain',6,repeat('a',64),'disk',$1::uuid::text)",
    )
    .bind(file)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO messenger_files(id,connection_id,name,mime_type,size_bytes)
        VALUES($1,$2,'Earlier.txt','text/plain',6)",
    )
    .bind(file)
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    sqlx::query("WITH message AS (INSERT INTO messenger_messages(id,connection_id,service_id,
          platform,remote_message_id,direction,messenger_room_id,room_id,metadata)
          VALUES(gen_random_uuid(),$1,$2,'internal',$3::uuid::text,'outbound',$4,$4::uuid::text,'{}') RETURNING id)
        INSERT INTO messenger_message_files(message_id,position,file_id) SELECT id,0,$3 FROM message")
        .bind(connection).bind(service).bind(file).bind(room).execute(&mut *tx).await?;
    let scope:Scope=sqlx::query_as(concat!(include_str!("../../../live_bindings.sql"),
        "SELECT connection_id,agent_id,binding_stamp AS stamp,'internal'::text AS runtime,
         statement_timestamp() AS started_at,service_code AS scheme FROM live_bindings WHERE connection_id=$2"))
        .bind(agent).bind(connection).fetch_one(&mut *tx).await?;
    scope
        .observe(
            &mut tx,
            &json!({"uri":uri,"name":"Earlier.txt","media_type":"text/plain","size":6}),
            &mut Facts::default(),
        )
        .await?;
    let (id, location): (Uuid, Uuid) = sqlx::query_as(
        "UPDATE file_catalog_entries SET notes='Retain',binding_stamp=repeat('a',64)
        WHERE connection_id=$1 AND uri=$2 RETURNING id,memory_url_id",
    )
    .bind(connection)
    .bind(&uri)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    let engine = index_rules(&pool, owner, connection).await;
    let refresh = || refresh(&state, &engine, Some(id));
    let (a, b) = tokio::join!(refresh(), refresh());
    a?;
    b?;
    let observed:bool=sqlx::query_scalar("SELECT present AND notes='Retain' AND memory_url_id=$2
        AND descriptor->>'name'='Latest.txt' AND binding_stamp=$3 AND checked_at>now()-interval '1 minute'
        FROM file_catalog_entries WHERE id=$1")
        .bind(id).bind(location).bind(&scope.stamp).fetch_one(&pool).await?;
    assert!(observed);
    assert_eq!(recorded(&pool, connection).await, [events::METADATA_CHANGED]);
    // A later probe already completed. Even an exact miss from the old
    // reservation must not retire the file or publish a deletion.
    let mut expired = scope.clone();
    expired.started_at = sqlx::query_scalar("SELECT clock_timestamp()").fetch_one(&pool).await?;
    finish(&state, &engine, Candidate {
        id, uri: uri.clone(), original: scope.stamp.clone(), native_chat: true, scope: expired,
    }, ResultKind::Missing).await?;
    assert!(sqlx::query_scalar::<_, bool>("SELECT present FROM file_catalog_entries WHERE id=$1")
        .bind(id).fetch_one(&pool).await?);
    sqlx::query("UPDATE messenger_messages SET metadata='{\"conversation_output_pending\":true}' WHERE messenger_room_id=$1")
        .bind(room).execute(&pool).await?;
    assert!(metadata(&state, &scope, &uri).await?.is_none());
    sqlx::query("UPDATE file_catalog_entries SET checked_at=NULL WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    refresh().await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT present AND memory_url_id=$2 AND checked_at IS NOT NULL
       FROM file_catalog_entries WHERE id=$1"
        )
        .bind(id)
        .bind(location)
        .fetch_one(&pool)
        .await?
    );

    sqlx::query("UPDATE messenger_messages SET metadata='{}' WHERE messenger_room_id=$1")
        .bind(room)
        .execute(&pool)
        .await?;
    sqlx::query(
        "UPDATE file_catalog_entries SET checked_at=NULL,binding_stamp=repeat('b',64) WHERE id=$1",
    )
    .bind(id)
    .execute(&pool)
    .await?;
    sqlx::query("INSERT INTO file_catalog_entries(id,agent_id,connection_id,binding_stamp,runtime,uri,uri_key,generation,
        descriptor,notes,enrichment_text,present,operation_started_at,last_seen_at)
        SELECT gen_random_uuid(),agent_id,connection_id,$2,runtime,uri,uri_key,1,'{}','','',false,now(),now()
        FROM file_catalog_entries WHERE id=$1").bind(id).bind(&scope.stamp).execute(&pool).await?;
    refresh().await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT count(*)=2 AND bool_and(present=(id=$1)) AND
          bool_and((binding_stamp=$2)=(NOT present))
        FROM file_catalog_entries WHERE connection_id=$3 AND uri=$4"
        )
        .bind(id)
        .bind(&scope.stamp)
        .bind(connection)
        .bind(&uri)
        .fetch_one(&pool)
        .await?
    );
    assert_eq!(recorded(&pool, connection).await, [events::METADATA_CHANGED]);
    clear_rules(&pool, owner).await;
    Ok(())
}
