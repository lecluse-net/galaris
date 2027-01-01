#[cfg(test)]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_directory_runs_rechecks_sharing_and_pages_public_events()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_process_events();
    use crate::core::{database, settings::Settings};
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (owner, viewer, run, share) = fixture(&mut tx).await?;
    // A native launcher must not retain access merely by having started it.
    sqlx::query("UPDATE public.process_runs SET launcher_agent_id=$2,data=$3 WHERE id=$1")
        .bind(run)
        .bind(viewer)
        .bind(json!({"amount":{"type":"int","value":12}}))
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO public.process_node_runs
            (id,run_id,node_key,occurrence,admission_order,status,context,output)
         SELECT gen_random_uuid(),$1,'step-'||i,i::text,i,'success',
            jsonb_build_object('private','private-synthetic','foreach_index',i),
            jsonb_build_object('private','private-synthetic')
         FROM generate_series(1,51) i",
    )
    .bind(run)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.process_run_events(run_id,source,event_type,payload)
         SELECT $1,'native',CASE WHEN i=0 THEN 'run.inputs.provenance' ELSE 'step.'||i END,
            jsonb_build_object('private','private-synthetic')
         FROM generate_series(0,51) i ORDER BY i",
    )
    .bind(run)
    .execute(&mut *tx)
    .await?;
    let rows = matching(&mut tx, viewer, "RUN %_", 0, 1).await?;
    assert_eq!(rows[0]["id"], json!(run));
    assert_eq!(data(&mut tx, viewer, run).await?.0["amount"]["value"], 12);
    let first = fetch(&mut tx, viewer, run, 1, 0).await?;
    assert_eq!(first["total"], 51);
    assert_eq!(first["next_node_page"], 2);
    assert_eq!(first["nodes"][49]["iteration"], 50);
    assert_eq!(first["events"][0]["type"], "step.1");
    assert_eq!(first["events"][49]["type"], "step.50");
    assert!(!first.to_string().contains("private-synthetic"));
    let cursor = first["next_event_cursor"].as_i64().unwrap();
    let second = fetch(&mut tx, viewer, run, 2, cursor).await?;
    assert_eq!(second["nodes"][0]["node_key"], "step-51");
    assert_eq!(second["events"][0]["type"], "step.51");
    assert!(second["next_event_cursor"].is_null());
    assert!(second["next_node_page"].is_null());
    assert!(matches!(fetch(&mut tx, owner, run, i64::MAX, 0).await, Err(CapabilityError::InvalidRequest(_))));
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1")
        .bind(share)
        .execute(&mut *tx)
        .await?;
    assert!(matching(&mut tx, viewer, &run.to_string(), 0, 1).await?.is_empty());
    assert!(matches!(fetch(&mut tx, viewer, run, 1, 0).await, Err(CapabilityError::Forbidden)));
    assert!(matches!(data(&mut tx, viewer, run).await, Err(CapabilityError::Forbidden)));
    assert_eq!(fetch(&mut tx, owner, run, 1, 0).await?, first);

    // The launcher rule for external engines is independent of native grants.
    let external = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token)
         SELECT $2,process_id,$3,'n8n',$2::uuid::text,'private-synthetic' FROM public.process_runs WHERE id=$1",
    )
    .bind(run)
    .bind(external)
    .bind(viewer)
    .execute(&mut *tx)
    .await?;
    let observed = fetch(&mut tx, viewer, external, 1, 0).await?;
    assert_eq!(observed["engine_code"], "n8n");
    assert!(!observed.to_string().contains("private-synthetic"));
    assert!(matches!(fetch(&mut tx, owner, external, 1, 0).await, Err(CapabilityError::Forbidden)));
    assert!(matches!(fetch(&mut tx, viewer, external, 2, 0).await, Err(CapabilityError::InvalidRequest(_))));
    assert!(matches!(data(&mut tx, viewer, external).await, Err(CapabilityError::Forbidden)));
    tx.rollback().await?;
    Ok(())
}
