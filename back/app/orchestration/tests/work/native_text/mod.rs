use super::*;
use crate::core::{database, settings::Settings};

#[test]
fn native_text_keeps_visible_paragraphs_and_inert_resource_references() {
    let formatted = "<p>Compare <strong>A &amp; B</strong></p><ul><li>Cost</li><li>Time</li></ul>";
    let objective = crate::app::orchestration::work::native_create::editorial_html(formatted).unwrap();
    assert_eq!(
        plain_objective(&objective, "text/html").as_deref(),
        Some("Compare A & B\n• Cost\n• Time")
    );
    for (input, reference) in [
        (
            "<p>Open <strong>document:</strong>//synthetic</p>",
            "document://synthetic",
        ),
        (
            "<p>Open <a href=\"https://example.invalid\">a link</a></p>",
            "https://example.invalid",
        ),
        (
            "<p>Read <img src=\"resource://synthetic\"></p>",
            "resource://synthetic",
        ),
        ("<p>Read <strong>![image]</strong></p>", "![image]"),
    ] {
        let html = super::super::native_create::editorial_html(input).expect(input);
        assert!(
            plain_objective(&html, "text/html")
                .unwrap()
                .contains(reference),
            "{html}"
        );
    }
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
        Some("![](resource://synthetic)".to_owned())
    );
    assert_eq!(
        plain_objective("![a file](resource://synthetic)", "text/markdown"),
        Some("![a file](resource://synthetic)".to_owned())
    );
    assert!(text_metadata(
        &json!({"language": "fr", "execution_scope": {"grants": []}})
    ));
    assert!(!text_metadata(
        &json!({"execution_scope": {"grants": [{"target": "resource://synthetic"}]}})
    ));
    assert!(!text_metadata(&json!({"_agent_run_checkpoint": {}})));
    assert!(text_metadata(
        &json!({"note":"annotation", "custom":{"nested":true}})
    ));
    assert!(!text_metadata(&json!({"native_external":{}})));
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_native_launch_refuses_an_existing_owner_and_unrelated_work()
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
    .bind(format!("native-work-domain-{key}@example.invalid"))
    .fetch_one(&mut *tx)
    .await?;
    let editor: i32 =
        sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
            .bind(format!("native-work-domain-editor-{key}"))
            .fetch_one(&mut *tx)
            .await?;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='WORK_EDIT'",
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
    .bind(format!("work-domain-{key}"))
    .bind(user)
    .bind(title)
    .fetch_one(&mut *tx)
    .await?;
    let old_work = Uuid::new_v4();
    let unrelated = Uuid::new_v4();
    for (work, data) in [
        (old_work, json!({})),
        (unrelated, json!({"process_run_id": Uuid::new_v4()})),
    ] {
        sqlx::query(
            "INSERT INTO public.work
               (id,label,agent_id,requester_user_id,ai,cost,objective,objective_media_type,forced_route,forced_effort,data)
             VALUES ($1,'Synthetic text',$2,$3,false,0,'<p>Synthetic objective</p>','text/html','EXEC','standard',$4)",
        )
        .bind(work)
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
        claim: WorkClaim {
            work_id: old_work,
            attempt_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            agent_id: agent,
            model_id: 1,
            model_code: "synthetic-old-model".into(),
            reasoning_effort: None,
            executor_profile_effort: Some("standard".into()),
            request_limit: Some(5),
            driver: WorkDriver::Internal,
        },
        base_cost: 0.0,
        dispatch: None,
    };
    seed_legacy_claim(&mut tx, &completed, Uuid::new_v4(), user)
        .await
        .expect("seed historical native claim");
    sqlx::query(
        "UPDATE public.work_attempts SET status='ERROR', finished_at=clock_timestamp() WHERE id=$1",
    )
    .bind(completed.claim.attempt_id)
    .execute(&mut *tx)
    .await?;
    let old_lease = Uuid::new_v4();
    sqlx::query(
        "UPDATE public.work SET status='EXEC', lease_owner='synthetic-python-scheduler',
               lease_token=$2, lease_expires_at=clock_timestamp()-interval '1 hour', attempt_count=2
         WHERE id=$1",
    )
    .bind(old_work)
    .bind(old_lease)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.work_attempts (id,work_id,attempt_number,phase,status,worker_id,lease_token)
         VALUES ($1,$2,2,'DISPATCH','CLAIMED','synthetic-python-scheduler',$3)",
    )
    .bind(Uuid::new_v4())
    .bind(old_work)
    .bind(old_lease)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    assert!(matches!(
        launch(&pool, old_work, user, Some(editor), None).await,
        Err(LaunchError::Conflict)
    ));
    assert!(matches!(
        launch(&pool, unrelated, user, Some(editor), None).await,
        Err(LaunchError::Unsupported)
    ));
    let states: Vec<(Uuid, String, Option<Uuid>, i32)> = sqlx::query_as(
        "SELECT id,status::text,lease_token,attempt_count FROM public.work WHERE id=ANY($1)",
    )
    .bind(&[old_work, unrelated][..])
    .fetch_all(&pool)
    .await?;
    assert!(states.contains(&(old_work, "EXEC".into(), Some(old_lease), 2)));
    assert!(states.contains(&(unrelated, "CREATE".into(), None, 0)));
    Ok(())
}

#[test]
fn only_direct_execution_starts_in_claude_before_dispatch() {
    for (route, effort, expected) in [
        (None, None, WorkDriver::Internal),
        (None, Some("high"), WorkDriver::Internal),
        (Some("EXEC"), None, WorkDriver::Internal),
        (Some("PLAN"), Some("high"), WorkDriver::Internal),
        (None, Some("standard"), WorkDriver::ClaudeEmbedded),
        (Some("EXEC"), Some("standard"), WorkDriver::ClaudeEmbedded),
        (Some("EXEC"), Some("high"), WorkDriver::ClaudeEmbedded),
    ] {
        assert_eq!(launch_driver(route, effort), expected, "{route:?}/{effort:?}");
    }
}
