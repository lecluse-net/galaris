#[test]
fn human_admission_deduplicates_resources_after_html_decoding() {
    let scope = admitted_scope(
        Uuid::new_v4(),
        "<p>docs://item?a&amp;b docs://item?a&amp;b</p>",
        2,
    )
    .unwrap();
    assert_eq!(scope["grants"].as_array().unwrap().len(), 1);
    assert_eq!(scope["grants"][0]["target"], "docs://item?a&b");
    assert_eq!(scope["revision"], 2);
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_project_launch_queues_only_new_unpaused_work_in_the_admission_transaction() {
    let pool = sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()")
        .fetch_one(&pool).await.unwrap(), "rust_test");
    let mut tx = pool.begin().await.unwrap();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active,language)
         VALUES ($1,'synthetic',true,'en') RETURNING id",
    ).bind(format!("launch-{}@example.invalid", Uuid::new_v4()))
        .fetch_one(&mut *tx).await.unwrap();
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES ('Launch','X') RETURNING id)
         INSERT INTO agents(user_id,title_id,code,first_name,last_name)
         SELECT $1,id,$2,'Synthetic','Launch' FROM title RETURNING id",
    ).bind(user).bind(format!("launch-{}", Uuid::new_v4().simple()))
        .fetch_one(&mut *tx).await.unwrap();
    let task: i32 = sqlx::query_scalar(
        "WITH policy AS (
            INSERT INTO share_configs(id,resource_kind) VALUES (gen_random_uuid(),'project_task') RETURNING id
         ), project_policy AS (
            INSERT INTO share_configs(id,resource_kind) VALUES (gen_random_uuid(),'project') RETURNING id
         ), workspace AS (
            INSERT INTO projects(label,owner_user_id,share_id)
            SELECT 'Launch project',$1,id FROM project_policy RETURNING id
         )
         INSERT INTO project_tasks(title,owner_user_id,share_id,status_id,tracker_id,project_id)
         SELECT 'Synthetic launch',$1,p.id,s.id,t.id,w.id FROM policy p CROSS JOIN workspace w
         CROSS JOIN project_task_status s CROSS JOIN project_trackers t
         WHERE s.is_default AND t.is_default RETURNING id",
    ).bind(user).fetch_one(&mut *tx).await.unwrap();
    let draft = |paused| WorkCreate {
        agent_id: Some(agent),
        label: "Synthetic work".into(),
        project_task_uri: Some(format!("galaris://task/{task}")),
        paused,
        ..Default::default()
    };
    for paused in [true, false] {
        let id = create_in(&mut tx, draft(paused), user, Some(41), false, None).await.unwrap();
        let data: serde_json::Value = sqlx::query_scalar(
            "SELECT data FROM public.work WHERE id=$1 AND project_task_id=$2 AND paused=$3",
        ).bind(id).bind(task).bind(paused).fetch_one(&mut *tx).await.unwrap();
        if paused {
            assert!(data.get("native_initial").is_none());
            assert_eq!(data["pause_reasons"], json!(["user"]));
        } else {
            assert_eq!(data["native_initial"], json!({"user":user, "role":41}));
        }
        assert!(!sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM public.work WHERE id=$1)")
            .bind(id).fetch_one(&pool).await.unwrap());
    }
    sqlx::query("UPDATE project_tasks SET archived_at=now() WHERE id=$1")
        .bind(task).execute(&mut *tx).await.unwrap();
    assert!(matches!(create_in(&mut tx, draft(false), user, Some(41), false, None).await,
        Err(LaunchError::NotFound)));
    tx.rollback().await.unwrap();
    assert!(!sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM public.work WHERE project_task_id=$1)")
        .bind(task).fetch_one(&pool).await.unwrap());
}
