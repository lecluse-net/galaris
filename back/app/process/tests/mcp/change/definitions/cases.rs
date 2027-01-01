#[cfg(test)]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_process_definition_accepts_shared_edits_and_rechecks_call_targets()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_process_events();
    use crate::app::process::run_router::tests::operation_fixture;
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (manager, _, caller, _) = operation_fixture(&pool).await;
    let (person, _, owner, _) = operation_fixture(&pool).await;
    let mut tx = pool.begin().await?;
    let service = sqlx::query_scalar::<_, i32>("SELECT id FROM services WHERE code='galaris'")
        .fetch_one(&mut *tx)
        .await?;
    let code = format!("review_{}", Uuid::new_v4().simple());
    let child = format!("child_{}", Uuid::new_v4().simple());
    let simple = json!({"graph":{"schema_version":"galaris.bpmn/v2","variables":[],
        "nodes":[{"id":"s","kind":"start"},{"id":"e","kind":"end"}],
        "flows":[{"id":"link","source":"s","target":"e"}]}});
    let target = authoring::prepare(&child, &simple).unwrap();
    let bundle = json!({"location":"source/main.bpmn","imports":{"child.bpmn":target}});
    let current = authoring::prepare(&code, &simple).unwrap();
    let mut ids = Vec::new();
    for (name, xml, sources) in [(&code, &current, Some(&bundle)), (&child, &target, None)] {
        let id = New {
            agent: Some(owner),
            owner: None,
            service,
            code: name,
            title: "Synthetic workflow",
            description: None,
            xml,
            sources,
        }
        .insert(&mut tx, person)
        .await?
        .unwrap();
        sqlx::query(
            "INSERT INTO share_grants(id,share_id,agent_id,can_write)
            SELECT gen_random_uuid(),share_id,$2,false FROM process_definitions WHERE id=$1",
        )
        .bind(id)
        .bind(caller)
        .execute(&mut *tx)
        .await?;
        ids.push(id);
    }
    let args = json!({"process_code":code,"expected_revision":1,"graph":{
        "schema_version":"galaris.bpmn/v2","variables":[],
        "nodes":[{"id":"s","kind":"start"},{"id":"call","kind":"call",
            "config":{"process_code":child,"direct_call":true}},{"id":"e","kind":"end"}],
        "flows":[{"id":"a","source":"s","target":"call"},{"id":"b","source":"call","target":"e"}]
    }});
    assert!(matches!(
        snapshot(&mut tx, caller, "usage", Change::Save, &args).await,
        Err(CapabilityError::Forbidden)
    ));
    sqlx::query(
        "UPDATE share_grants g SET can_write=true FROM process_definitions d
        WHERE g.share_id=d.share_id AND d.id=$1 AND g.agent_id=$2",
    )
    .bind(ids[0])
    .bind(caller)
    .execute(&mut *tx)
    .await?;
    let before = snapshot(&mut tx, caller, "usage", Change::Save, &args).await?;
    let result = apply(&mut tx, manager, Change::Save, &args, &before).await?;
    assert_eq!(result["revision"], 2);
    assert_eq!(result["owner"]["id"], owner);
    assert_eq!(result["can_manage"], false);
    sqlx::query(
        "DELETE FROM share_grants g USING process_definitions d WHERE g.share_id=d.share_id
        AND d.id=$1 AND g.agent_id=$2",
    )
    .bind(ids[1])
    .bind(caller)
    .execute(&mut *tx)
    .await?;
    assert!(
        snapshot(&mut tx, caller, "usage", Change::Save, &args)
            .await
            .is_err()
    );
    let archive = json!({"process_code":code});
    assert_eq!(
        snapshot(&mut tx, caller, "usage", Change::Archive, &archive).await?["eligible"],
        true
    );
    let restore = json!({"process_code":code,"expected_revision":2,"revision":1});
    let before = snapshot(&mut tx, caller, "usage", Change::Restore, &restore).await?;
    let result = apply(&mut tx, manager, Change::Restore, &restore, &before).await?;
    assert_eq!(result["revision"], 3);
    let saved: (String, Value, i32) = sqlx::query_as(
        "SELECT bpmn_xml,bpmn_sources,author_agent_id
        FROM process_definition_revisions WHERE process_id=$1 AND revision=3",
    )
    .bind(ids[0])
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(saved, (current, bundle, caller));
    tx.rollback().await?;
    Ok(())
}
