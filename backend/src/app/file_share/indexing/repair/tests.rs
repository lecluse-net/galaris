use super::*;
use crate::app::file_share::{
    observe_received_resource,
    test_support::{agent, user},
};
use sqlx::PgPool;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_file_index_repair_preserves_identity_and_fences_old_observations()
-> Result<(), sqlx::Error> {
    let pool =
        PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap()).await?;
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
    let scheme = format!("source-{}", Uuid::new_v4().simple());
    let connection:i32=sqlx::query_scalar(
        "WITH service AS (INSERT INTO services(code,label,description,connection_schema)
          VALUES($1,'Synthetic source','','{}') RETURNING id)
         INSERT INTO connections(service_id,agent_id,active) SELECT id,$2,true FROM service RETURNING id"
    ).bind(&scheme).bind(agent).fetch_one(&pool).await?;
    let file = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    observe_received_resource(
        &mut tx,
        connection,
        "room/fixture",
        file,
        "File.txt",
        "text/plain",
    )
    .await?;
    let row: Repair = sqlx::query_as(
        "SELECT id,connection_id,agent_id,binding_stamp AS stamp,
       runtime,started_at,payload FROM file_observation_repairs WHERE connection_id=$1",
    )
    .bind(connection)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    let run = |id| tick(&state, Some(id));
    let (first, second) = tokio::join!(run(row.id), run(row.id));
    first?;
    second?;
    let source = format!("{scheme}://room%2Ffixture/{file}");
    let status = async |id: Uuid| -> Result<String, sqlx::Error> {
        sqlx::query_scalar("SELECT status FROM file_observation_repairs WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
    };
    assert_eq!(status(row.id).await?, "success");
    let (entry,node):(Uuid,Uuid)=sqlx::query_as(
        "SELECT e.id,u.memory_node_id FROM file_catalog_entries e JOIN memory_urls u ON u.id=e.memory_url_id
         WHERE e.connection_id=$1 AND e.uri=$2 AND u.url=e.uri AND e.present")
        .bind(connection).bind(&source).fetch_one(&pool).await?;
    let enqueue = async |payload: Value| -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar("INSERT INTO file_observation_repairs(id,connection_id,agent_id,binding_stamp,runtime,
           started_at,payload,status,attempts,next_attempt_at)
           VALUES(gen_random_uuid(),$1,$2,$3,'internal',clock_timestamp(),$4,'pending',0,now()) RETURNING id")
           .bind(connection).bind(agent).bind(&row.stamp).bind(payload).fetch_one(&pool).await
    };
    let late = enqueue(row.payload.clone()).await?;
    let target = format!("{scheme}://renamed.txt");
    let descriptor = json!({"name":"renamed.txt","uri":target,"size":2,"media_type":"text/plain",
        "metadata":{"private":"must not enter catalogue"},"capabilities":["read"]});
    let mut scope = row.scope(&state).await?.unwrap();
    let mut tx = pool.begin().await?;
    scope.started_at = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    assert!(scope.lock(&mut tx).await?);
    sqlx::query("UPDATE file_catalog_entries SET notes='Synthetic notes' WHERE id=$1")
        .bind(entry)
        .execute(&mut *tx)
        .await?;
    apply(
        &mut tx,
        &scope,
        Action::Move(source.clone(), descriptor.clone()),
    )
    .await?;
    tx.commit().await?;
    run(late).await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT e.present AND u.memory_node_id=$2 AND u.url=$3 AND e.uri=$3
            AND e.notes='Synthetic notes' AND NOT (e.descriptor ?| ARRAY['metadata','capabilities'])
            AND e.source_version='34fe4c78358bec10793d35d8864190719d6e5b0d25e872c4d142a1016c481e47'
            FROM file_catalog_entries e JOIN memory_urls u ON u.id=e.memory_url_id WHERE e.id=$1"
        )
        .bind(entry)
        .bind(node)
        .bind(&target)
        .fetch_one(&pool)
        .await?
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM file_catalog_entries WHERE connection_id=$1 AND present"
        )
        .bind(connection)
        .fetch_one(&pool)
        .await?,
        1
    );

    let observed = json!({"kind":"ResourceDescriptor","recursive":false,"result":descriptor});
    let delayed = enqueue(observed.clone()).await?;
    let deleted = enqueue(json!({"kind":"ResourceMutation","recursive":false,
       "result":{"operation":"delete","state":"deleted","uri":target}}))
    .await?;
    run(deleted).await?;
    run(delayed).await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT present AND memory_url_id IS NULL FROM file_catalog_entries WHERE id=$1"
        )
        .bind(entry)
        .fetch_one(&pool)
        .await?
    );
    let next = enqueue(observed).await?;
    run(next).await?;
    assert!(sqlx::query_scalar::<_,bool>("SELECT e.id<>$2 AND generation=2 AND e.notes='' AND u.memory_node_id<>$3
          FROM file_catalog_entries e JOIN memory_urls u ON u.id=e.memory_url_id WHERE e.connection_id=$1 AND present")
        .bind(connection).bind(entry).bind(node).fetch_one(&pool).await?);

    // An invalid listing rolls back all entries and reaches bounded failure.
    let malformed = enqueue(json!({"kind":"ResourceListing","recursive":false,
       "result":{"uri":format!("{scheme}://"),"entries":[{"uri":target,"size":-1}]}}))
    .await?;
    run(malformed).await?;
    assert!(sqlx::query_scalar::<_,bool>("SELECT attempts=1 AND status='pending' AND next_attempt_at>now() AND
        NOT EXISTS(SELECT FROM file_catalog_entries WHERE connection_id=$2 AND descriptor->>'is_collection'='true')
        FROM file_observation_repairs WHERE id=$1")
        .bind(malformed).bind(connection).fetch_one(&pool).await?);
    sqlx::query("UPDATE file_observation_repairs SET attempts=4,next_attempt_at=now() WHERE id=$1")
        .bind(malformed)
        .execute(&pool)
        .await?;
    run(malformed).await?;
    assert_eq!(status(malformed).await?, "error");
    let stale = enqueue(row.payload.clone()).await?;
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await?;
    run(stale).await?;
    assert_eq!(status(stale).await?, "excluded");
    Ok(())
}
