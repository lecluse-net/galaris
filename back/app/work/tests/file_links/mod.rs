use super::*;

pub(crate) mod fixture {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn create_receipt(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                work: uuid::Uuid,
                operation: uuid::Uuid,
                args: serde_json::Value,
            ) -> serde_json::Value;
        }
    }
}
use crate::core::{database, settings::Settings};

#[test]
fn active_references_keep_newer_evidence_and_retired_files_stay_retired() {
    let work = Uuid::new_v4();
    let uri = format!("data://{}", Uuid::new_v4());
    let mut ledger = json!({"version":3,"resources":[{
        "role":"table","reference":uri,"resource_type":"artifact","revision":4,
        "label":"Current","metadata":{"origin":"example"}
    }]});
    assert_eq!(
        attach(&mut ledger, work, &uri, "Earlier", "internal"),
        Some(true)
    );
    let entry = &ledger["resources"][0];
    assert_eq!(entry["label"], "Current");
    assert_eq!(entry["revision"], 4);
    assert_eq!(entry["metadata"]["origin"], "example");
    assert_eq!(entry["metadata"]["produced"], true);
    assert_eq!(
        attach(&mut ledger, work, &uri, "Earlier", "internal"),
        Some(false)
    );
    ledger["resources"][0]["state"] = json!("superseded");
    assert_eq!(
        attach(&mut ledger, work, &uri, "Earlier", "internal"),
        Some(false)
    );
    assert_eq!(ledger["version"], 4);
    assert_eq!(ledger["resources"].as_array().unwrap().len(), 1);
}

async fn enqueue(pool: &PgPool, work: Uuid, operation: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.work_file_link_repairs(id,work_id,operation_uuid,runtime)
                VALUES($1,$2,$3,'claude_agent')",
    )
    .bind(Uuid::new_v4())
    .bind(work)
    .bind(operation)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_work_file_links_repairs_once_on_terminal_tree_and_honors_revocation()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let root = Uuid::new_v4();
    let child = Uuid::new_v4();
    let owner = sqlx::query_scalar::<_, i32>(
        "INSERT INTO public.users(email,hashed_password,is_active)
        VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("links-{root}@example.invalid"))
    .fetch_one(&mut *tx)
    .await?;
    let agent=sqlx::query_scalar::<_,i32>("WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
        INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
        SELECT $1,$2,id,'Ada','Field' FROM title RETURNING id")
        .bind(format!("links-{}",root.simple())).bind(owner).fetch_one(&mut *tx).await?;
    let account = sqlx::query_scalar::<_, i32>(
        "INSERT INTO public.connections(service_id,agent_id,active)
        SELECT id,$1,true FROM public.services WHERE code='file_sharing' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
        VALUES($1,'file_create',true,'ask')",
    )
    .bind(account)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost,objective,status,paused,data,parent_id)
        VALUES ($1,'Root',$3,$4,false,0,'Count','ERROR',false,$5,NULL),
               ($2,'Child',$3,$4,false,0,'Count','ERROR',false,'{}',$1)")
        .bind(root).bind(child).bind(agent).bind(owner).bind(json!({"working_set":{"version":"broken"}})).execute(&mut *tx).await?;
    let operation = Uuid::new_v4();
    let denied = Uuid::new_v4();
    let revoked = Uuid::new_v4();
    let mut receipts = Vec::new();
    for op in [operation, denied, revoked] {
        let receipt = fixture::create_receipt(
            &mut tx,
            agent,
            child,
            op,
            json!({"path":"document://","name":"Earlier report","content":"<p>First</p>"}),
        )
        .await;
        receipts.push(receipt["uri"].as_str().unwrap().to_owned());
    }
    tx.commit().await?;
    enqueue(&pool, child, operation).await?;
    assert_eq!(batch(&pool).await?, 0);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT available_at>now() FROM public.work_file_link_repairs WHERE work_id=$1"
        )
        .bind(child)
        .fetch_one(&pool)
        .await?
    );
    let newer = format!("document://{}", Uuid::new_v4());
    sqlx::query("UPDATE public.work SET data=$2 WHERE id=$1")
        .bind(root)
        .bind(json!({"working_set":{"version":5,"resources":[{
            "role":"primary_working_document","label":"Later","state":"active",
            "reference":newer,"resource_type":"memory_document"}]}}))
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE public.work_file_link_repairs SET available_at=now() WHERE work_id=$1")
        .bind(child)
        .execute(&pool)
        .await?;
    let (a, b) = tokio::try_join!(batch(&pool), batch(&pool))?;
    assert_eq!(a + b, 1);
    enqueue(&pool, child, operation).await?;
    assert_eq!(batch(&pool).await?, 1);
    sqlx::query("UPDATE public.documents SET owner_agent_id=NULL,owner_user_id=$2 WHERE id=$1")
        .bind(Uuid::parse_str(
            receipts[1].strip_prefix("document://").unwrap(),
        )?)
        .bind(owner)
        .execute(&pool)
        .await?;
    enqueue(&pool, child, denied).await?;
    assert_eq!(batch(&pool).await?, 1);
    sqlx::query("UPDATE public.connection_function_state SET state='disabled',enabled=false WHERE connection_id=$1")
        .bind(account).execute(&pool).await?;
    enqueue(&pool, child, revoked).await?;
    assert_eq!(batch(&pool).await?, 1);
    let ledger =
        sqlx::query_scalar::<_, Value>("SELECT data->'working_set' FROM public.work WHERE id=$1")
            .bind(root)
            .fetch_one(&pool)
            .await?;
    assert_eq!(ledger["version"], 6);
    let entries = ledger["resources"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["reference"], newer);
    assert_eq!(entries[0]["state"], "active");
    assert_eq!(entries[1]["reference"], receipts[0]);
    assert_eq!(entries[1]["producer_work_id"], json!(child));
    assert_eq!(entries[1]["revision"], 1);
    assert_eq!(entries[1]["metadata"]["runtime"], "claude_agent");
    assert_eq!(entries[1]["role"], "referenced_document:Earlier ");
    Ok(())
}
