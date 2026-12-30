use super::*;
use super::super::tests::{clear_rules, index_rules, recorded};
use crate::app::file_share::{
    observe_received_resource, observe_received_resources,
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
    let personal: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,user_id,active)
         SELECT service_id,$2,true FROM connections WHERE id=$1 RETURNING id",
    )
    .bind(connection)
    .bind(owner)
    .fetch_one(&mut *tx)
    .await?;
    let batch = [(file, "File.txt", "text/plain"), (Uuid::new_v4(), "Other", "")];
    for id in [personal, connection] {
        observe_received_resources(&mut tx, id, "room/fixture", &batch).await?;
    }
    let pending: Vec<(i32, String, String)> = sqlx::query_as(
        "SELECT connection_id,payload#>>'{result,name}',payload#>>'{result,media_type}'
         FROM file_observation_repairs WHERE connection_id IN ($1,$2) ORDER BY 2",
    )
    .bind(connection)
    .bind(personal)
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(pending, [
        (connection, "File.txt".into(), "text/plain".into()),
        (connection, "Other".into(), "application/octet-stream".into()),
    ]);
    tx.rollback().await?;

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
    let engine = index_rules(&pool, owner, connection).await;
    let run = |id| tick(&state, &engine, Some(id));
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
    assert_eq!(recorded(&pool, connection).await, [events::OBSERVED]);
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
    let facts = apply(
        &mut tx,
        &scope,
        Action::Move(source.clone(), descriptor.clone()),
    )
    .await?;
    let mut batch = events::Batch::new(Some(axum::Extension(engine.clone())));
    facts.record(&mut batch, Uuid::new_v4(), &scope);
    batch.commit_worker(tx).await?;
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
    assert_eq!(recorded(&pool, connection).await,
        [events::DELETED, events::MOVED, events::METADATA_CHANGED, events::OBSERVED]);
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
    run(malformed).await?;
    let before = recorded(&pool, connection).await;
    assert_eq!(before, [events::DELETED, events::MOVED, events::METADATA_CHANGED,
        events::OBSERVATION_FAILED, events::OBSERVED, events::OBSERVED]);
    let other = json!({"uri":format!("{scheme}://other.txt"),"name":"other.txt","size":8});
    let listing = |truncated: bool| json!({"kind":"ResourceListing","recursive":false,
        "result":{"uri":format!("{scheme}://"),"truncated":truncated,"entries":[other,other]}});
    run(enqueue(listing(true)).await?).await?;
    let mut expected = before;
    expected.push(events::OBSERVED.to_owned());
    assert_eq!(recorded(&pool, connection).await, expected);
    assert!(sqlx::query_scalar::<_,bool>("SELECT present FROM file_catalog_entries
        WHERE connection_id=$1 AND uri=$2 AND generation=2")
        .bind(connection).bind(&target).fetch_one(&pool).await?);
    run(enqueue(listing(false)).await?).await?;
    // The duplicate entry and repeated complete listing share exactly
    // one live edge to the correct parent in this catalogue.
    let links: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM file_catalog_entries child
         JOIN memory_urls cu ON cu.id=child.memory_url_id
         JOIN memory_links l ON l.target_item_id=cu.memory_node_id
         JOIN memory_urls pu ON pu.memory_node_id=l.source_item_id
         JOIN file_catalog_entries parent ON parent.memory_url_id=pu.id
         WHERE child.connection_id=$1 AND parent.connection_id=$1 AND child.uri=$2 AND parent.uri=$3
           AND l.relation_type='parent_of' AND l.deleted_at IS NULL",
    )
    .bind(connection)
    .bind(format!("{scheme}://other.txt"))
    .bind(format!("{scheme}://"))
    .fetch_one(&pool)
    .await?;
    assert_eq!(links, 1);
    expected.push(events::FOLDER_LISTED.to_owned());
    expected.sort();
    assert_eq!(recorded(&pool, connection).await, expected);
    sqlx::query("UPDATE file_catalog_entries SET file_sha256=repeat('a',64),
        fingerprint_version=source_version WHERE connection_id=$1 AND uri=$2 AND present")
        .bind(connection).bind(&target).execute(&pool).await?;
    let changed = enqueue(json!({"kind":"ResourceDescriptor","recursive":false,
        "result":{"uri":target,"name":"renamed.txt","size":9,"media_type":"text/plain"}})).await?;
    run(changed).await?;
    expected.extend([events::VERSION_CHANGED.to_owned(), events::INDEX_STALE.to_owned()]);
    for action in [
        Action::Observe(json!({"uri":format!("{scheme}://old/"),"is_collection":true})),
        Action::Move(format!("{scheme}://old/"),json!({"uri":format!("{scheme}://new/"),"is_collection":true})),
        Action::Move(format!("{scheme}://new/"),json!({"uri":format!("{scheme}://sub/new/"),"is_collection":true})),
        Action::Delete(format!("{scheme}://sub/new/")),
    ] {
        let mut tx = pool.begin().await?;
        assert!(scope.lock(&mut tx).await?);
        scope.started_at = sqlx::query_scalar("SELECT clock_timestamp()").fetch_one(&mut *tx).await?;
        let facts = apply(&mut tx, &scope, action).await?;
        let mut batch = events::Batch::new(Some(axum::Extension(engine.clone())));
        facts.record(&mut batch, Uuid::new_v4(), &scope);
        batch.commit_worker(tx).await?;
    }
    expected.extend([events::FOLDER_RENAMED, events::FOLDER_MOVED, events::FOLDER_DELETED]
        .map(str::to_owned));
    expected.sort();
    assert_eq!(recorded(&pool, connection).await, expected);
    assert_eq!(events::deliver_next_refresh(&pool).await?, (1, "success".into()));
    let stale = enqueue(row.payload.clone()).await?;
    sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value)
        VALUES ($1,'services.fileindexing','recursive')").bind(connection).execute(&pool).await?;
    let mut priorities = std::collections::BTreeSet::new();
    for _ in 1..expected.len() {
        let (priority, reason) = events::deliver_next_refresh(&pool).await?;
        assert_eq!(reason, "access_lost");
        priorities.insert(priority);
    }
    assert_eq!(priorities.into_iter().collect::<Vec<_>>(), [1, 2, 3]);
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await?;
    run(stale).await?;
    assert_eq!(status(stale).await?, "excluded");
    assert_eq!(recorded(&pool, connection).await, expected);
    clear_rules(&pool, owner).await;
    Ok(())
}
