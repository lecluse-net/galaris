use super::*;
use crate::core::{database, settings::Settings};

#[test]
fn native_text_preserves_plain_editorial_paragraphs_and_rejects_embeds() {
    assert_eq!(
        plain_objective(
            "<p>Question &amp; détail</p><p>Autre ligne<br>Fin.</p>",
            "text/html"
        )
        .as_deref(),
        Some("Question & détail\n\nAutre ligne\nFin.")
    );
    assert_eq!(
        plain_objective("<p><img src=\"resource://synthetic\"></p>", "text/html"),
        None
    );
    assert_eq!(
        plain_objective("![a file](resource://synthetic)", "text/markdown"),
        None
    );
    assert!(text_metadata(
        &json!({"language": "fr", "execution_scope": {"grants": []}})
    ));
    assert!(!text_metadata(
        &json!({"execution_scope": {"grants": [{"target": "resource://synthetic"}]}})
    ));
    assert!(!text_metadata(&json!({"_agent_run_checkpoint": {}})));
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_task_native_launch_refuses_an_existing_owner_and_unrelated_work()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let key = Uuid::new_v4();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("native-task-domain-{key}@example.invalid"))
    .fetch_one(&mut *tx)
    .await?;
    let editor: i32 =
        sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
            .bind(format!("native-task-domain-editor-{key}"))
            .fetch_one(&mut *tx)
            .await?;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='TASK_EDIT'",
    )
    .bind(editor)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
        .bind(user)
        .bind(editor)
        .execute(&mut *tx)
        .await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label,gender) VALUES ('Synthetic','F') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
         VALUES ($1,$2,$3,'Synthetic','Agent') RETURNING id",
    )
    .bind(format!("task-domain-{key}"))
    .bind(user)
    .bind(title)
    .fetch_one(&mut *tx)
    .await?;
    let old_task = Uuid::new_v4();
    let unrelated = Uuid::new_v4();
    for (task, data) in [
        (old_task, json!({})),
        (unrelated, json!({"process_run_id": Uuid::new_v4()})),
    ] {
        sqlx::query(
            "INSERT INTO public.tasks
               (id,label,agent_id,requester_user_id,ai,cost,objective,objective_media_type,forced_route,forced_effort,data)
             VALUES ($1,'Synthetic text',$2,$3,false,0,'<p>Synthetic objective</p>','text/html','EXEC','standard',$4)",
        )
        .bind(task)
        .bind(agent)
        .bind(user)
        .bind(data)
        .execute(&mut *tx)
        .await?;
    }
    // A previous native run may be followed by an explicit Python retry. Its
    // earlier Rust receipt must not make the new attempt replayable.
    let completed = NativeRun {
        inference_id: Uuid::new_v4(),
        claim: TaskClaim {
            task_id: old_task,
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id: agent,
            model_id: 1,
            model_code: "synthetic-old-model".into(),
            reasoning_effort: None,
            executor_profile_effort: Some("standard".into()),
            request_limit: Some(5),
            driver: TaskDriver::Internal,
        },
        base_cost: 0.0,
        dispatch: None,
    };
    seed_legacy_claim(&mut tx, &completed, Uuid::new_v4(), user)
        .await
        .expect("seed historical native claim");
    sqlx::query(
        "UPDATE public.task_attempts SET status='ERROR', finished_at=clock_timestamp() WHERE id=$1",
    )
    .bind(completed.claim.attempt_id)
    .execute(&mut *tx)
    .await?;
    let old_lease = Uuid::new_v4();
    sqlx::query(
        "UPDATE public.tasks SET status='EXEC', lease_owner='synthetic-python-scheduler',
               lease_token=$2, lease_expires_at=clock_timestamp()-interval '1 hour', attempt_count=2
         WHERE id=$1",
    )
    .bind(old_task)
    .bind(old_lease)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.task_attempts (id,task_id,attempt_number,phase,status,worker_id,lease_token)
         VALUES ($1,$2,2,'DISPATCH','CLAIMED','synthetic-python-scheduler',$3)",
    )
    .bind(Uuid::new_v4())
    .bind(old_task)
    .bind(old_lease)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    assert!(matches!(
        launch(&pool, old_task, user, Some(editor), None).await,
        Err(LaunchError::Conflict)
    ));
    assert!(matches!(
        launch(&pool, unrelated, user, Some(editor), None).await,
        Err(LaunchError::Unsupported)
    ));
    let states: Vec<(Uuid, String, Option<Uuid>, i32)> = sqlx::query_as(
        "SELECT id,status::text,lease_token,attempt_count FROM public.tasks WHERE id=ANY($1)",
    )
    .bind(&[old_task, unrelated][..])
    .fetch_all(&pool)
    .await?;
    assert!(states.contains(&(old_task, "EXEC".into(), Some(old_lease), 2)));
    assert!(states.contains(&(unrelated, "CREATE".into(), None, 0)));
    Ok(())
}
