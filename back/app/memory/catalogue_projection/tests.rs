use super::*;
use sqlx::PgPool;

async fn entry(db: &mut PgConnection, connection: i32, uri: &str, directory: bool) -> Uuid {
    let descriptor = if directory {
        json!({"is_collection":true})
    } else {
        json!({"size":5,"media_type":"text/plain"})
    };
    sqlx::query_scalar(
        "INSERT INTO file_catalog_entries(id,agent_id,connection_id,binding_stamp,runtime,uri,
            uri_key,generation,descriptor,notes,enrichment_text,present,operation_started_at,last_seen_at)
         SELECT gen_random_uuid(),agent_id,id,repeat('a',64),'internal',$2,$3,1,$4,'','',true,now(),now()
         FROM connections WHERE id=$1 RETURNING id",
    ).bind(connection).bind(uri).bind(digest(uri)).bind(descriptor).fetch_one(db).await.unwrap()
}

async fn node(db: &mut PgConnection, id: Uuid) -> Uuid {
    sqlx::query_scalar(
        "SELECT u.memory_node_id FROM file_catalog_entries e JOIN memory_urls u ON u.id=e.memory_url_id
         JOIN memory_items i ON i.id=u.memory_node_id AND i.owner_agent_id=e.agent_id
         WHERE e.id=$1 AND e.uri=u.url AND i.primary_url=u.url AND i.deleted_at IS NULL
           AND i.source_managed AND i.managed_source_kind='file_catalogue'",
    ).bind(id).fetch_one(db).await.unwrap()
}

async fn parents(db: &mut PgConnection, child: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT source_item_id FROM memory_links WHERE target_item_id=$1
           AND relation_type='parent_of' AND projection_key='file_catalogue' AND deleted_at IS NULL",
    ).bind(child).fetch_all(db).await.unwrap()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_memory_catalogue_preserves_editorial_changes_and_parent_links() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let mut db = pool.begin().await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *db)
            .await
            .unwrap(),
        "rust_test"
    );
    let code = format!("catalog-{}", Uuid::new_v4().simple());
    let connection:i32=sqlx::query_scalar(
        "WITH owner AS (
            INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id
         ), title AS (
            INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id
         ), agent AS (
            INSERT INTO agents(code,user_id,title_id,first_name,last_name)
            SELECT $2,owner.id,title.id,'Synthetic','Catalogue' FROM owner CROSS JOIN title RETURNING id
         ), service AS (
            INSERT INTO services(code,label,description,connection_schema)
            VALUES($2,'Synthetic catalogue','','{}') RETURNING id
         ) INSERT INTO connections(agent_id,service_id,active)
           SELECT agent.id,service.id,true FROM agent CROSS JOIN service RETURNING id",
    ).bind(format!("{code}@example.invalid")).bind(&code).fetch_one(&mut *db).await.unwrap();
    let old = format!("{code}://garden/seed.txt");
    let new = format!("{code}://archive/plan.txt");
    let directory = entry(&mut db, connection, &format!("{code}://garden/"), true).await;
    let archive = entry(&mut db, connection, &format!("{code}://archive/"), true).await;
    let file = entry(&mut db, connection, &old, false).await;
    project(&mut db, directory, "Garden").await.unwrap();
    project(&mut db, archive, "Archive").await.unwrap();
    project(&mut db, file, "seed.txt").await.unwrap();
    let original = node(&mut db, file).await;
    sqlx::query("UPDATE file_catalog_entries SET notes='Seeds & flowers',enrichment_text='Spring' WHERE id=$1")
        .bind(file).execute(&mut *db).await.unwrap();
    let stamp = "a".repeat(64);
    let garden = digest(&format!("{code}://garden/"));
    let seed = digest(&old);
    link_paths(
        &mut db,
        connection,
        &"b".repeat(64),
        "internal",
        std::slice::from_ref(&garden),
        std::slice::from_ref(&seed),
    )
    .await
    .unwrap();
    assert!(parents(&mut db, original).await.is_empty());
    let mut stamp_after_edit = None;
    for _ in 0..2 {
        project(&mut db, file, "seed.txt").await.unwrap();
        link_paths(
            &mut db,
            connection,
            &stamp,
            "internal",
            &[garden.clone(), garden.clone()],
            &[seed.clone(), seed.clone()],
        )
        .await
        .unwrap();
        let version = sqlx::query_as::<_, (i32, i32)>(
            "SELECT revision,lock_version FROM memory_items WHERE id=$1",
        )
        .bind(original)
        .fetch_one(&mut *db)
        .await
        .unwrap();
        if let Some(first) = stamp_after_edit.replace(version) {
            assert_eq!(version, first, "A replay must preserve the editor revision");
        }
    }
    assert_eq!(
        parents(&mut db, original).await,
        vec![node(&mut db, directory).await]
    );
    assert_eq!(node(&mut db, file).await, original);
    move_entry(&mut db, file, &new).await.unwrap();
    sqlx::query("UPDATE file_catalog_entries SET uri=$2,uri_key=$3 WHERE id=$1")
        .bind(file)
        .bind(&new)
        .bind(digest(&new))
        .execute(&mut *db)
        .await
        .unwrap();
    project(&mut db, file, "plan.txt").await.unwrap();
    assert!(parents(&mut db, original).await.is_empty());
    link_paths(
        &mut db,
        connection,
        &stamp,
        "internal",
        &[digest(&format!("{code}://archive/"))],
        &[digest(&new)],
    )
    .await
    .unwrap();
    assert_eq!(
        parents(&mut db, original).await,
        vec![node(&mut db, archive).await]
    );
    assert_eq!(node(&mut db, file).await, original);
    let history = sqlx::query_as::<_, (String, String)>(
        "SELECT title,content FROM memory_revisions WHERE item_id=$1 ORDER BY revision",
    )
    .bind(original)
    .fetch_all(&mut *db)
    .await
    .unwrap();
    let note = "<p>Seeds &amp; flowers\n\nSpring</p>";
    assert_eq!(
        history,
        vec![
            ("seed.txt".to_owned(), String::new()),
            ("seed.txt".to_owned(), note.to_owned()),
            ("plan.txt".to_owned(), note.to_owned()),
        ]
    );
    let search: String = sqlx::query_scalar("SELECT search_text FROM memory_items WHERE id=$1")
        .bind(original)
        .fetch_one(&mut *db)
        .await
        .unwrap();
    assert!(search.contains(&new) && !search.contains(&old) && search.contains("Spring"));

    // An editorial save protects both fields from subsequent provider refreshes.
    sqlx::query(
        r#"UPDATE memory_items SET metadata=metadata||
            '{"catalogue_manual_title":true,"catalogue_manual_content":true}'::jsonb,
            title='Notebook',content='<p>Keep this</p>',content_hash=$2,revision=revision+1
         WHERE id=$1"#,
    )
    .bind(original)
    .bind(digest("<p>Keep this</p>"))
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query("UPDATE file_catalog_entries SET notes='Replacement' WHERE id=$1")
        .bind(file)
        .execute(&mut *db)
        .await
        .unwrap();
    project(&mut db, file, "remote title").await.unwrap();
    let edited = sqlx::query_as::<_, (String, String, i32)>(
        "SELECT title,content,revision FROM memory_items WHERE id=$1",
    )
    .bind(original)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    assert_eq!(
        edited,
        ("Notebook".to_owned(), "<p>Keep this</p>".to_owned(), 4)
    );
    detach(&mut db, file).await.unwrap();
    detach(&mut db, file).await.unwrap();
    assert!(parents(&mut db, original).await.is_empty());
    let gone: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM memory_urls WHERE memory_node_id=$1)
           AND NOT EXISTS(SELECT FROM memory_items WHERE id=$1 AND deleted_at IS NULL)
           AND EXISTS(SELECT FROM file_catalog_entries WHERE id=$2 AND memory_url_id IS NULL)",
    )
    .bind(original)
    .bind(file)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    assert!(gone);
    node(&mut db, archive).await;
    db.rollback().await.unwrap();
}
