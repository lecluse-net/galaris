use super::*;
use sqlx::PgPool;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_project_directory_rechecks_agent_grants_and_each_action()
-> Result<(), sqlx::Error> {
    let pool =
        PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap()).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let mut tx = pool.begin().await?;
    let title = format!("directory-{}", Uuid::new_v4().simple());
    let (user, agent, connection): (i32, i32, i32) = sqlx::query_as(
        "WITH person AS (
            INSERT INTO users(email,hashed_password,is_active)
            VALUES($1||'@example.invalid','synthetic',true) RETURNING id
         ), r AS (
            INSERT INTO roles(code) VALUES($1) RETURNING id
         ), rights AS (
            INSERT INTO role_privileges(role_id,privilege_id)
            SELECT r.id,p.id FROM r,privileges p WHERE p.code='PROJECT_ACCESS'
         ), membership AS (
            INSERT INTO assignments(user_id,role_id,is_default)
            SELECT u.id,r.id,true FROM person u,r
         ), title AS (
            INSERT INTO titles(label,gender) VALUES('Synthetic','X') RETURNING id
         ), a AS (
            INSERT INTO agents(user_id,title_id,code,first_name,last_name)
            SELECT u.id,t.id,$1,'Synthetic','Coordinator' FROM person u,title t RETURNING id
         ), c AS (
            INSERT INTO connections(service_id,agent_id,singleton_key,active)
            SELECT s.id,a.id,0,true FROM services s,a WHERE s.code='project' RETURNING id
         ) SELECT u.id,a.id,c.id FROM person u,a,c",
    )
    .bind(&title)
    .fetch_one(&mut *tx)
    .await?;
    let (project,share): (i32,Uuid) = sqlx::query_as(
        "WITH config AS (
           INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'project') RETURNING id
         ) INSERT INTO projects(label,owner_user_id,share_id)
           SELECT $1,$2,id FROM config RETURNING id,share_id",
    ).bind(&title).bind(user).fetch_one(&mut *tx).await?;
    let mut ids: Vec<i32> = sqlx::query_scalar(
        "WITH config AS (
           INSERT INTO share_configs(id,resource_kind)
           SELECT gen_random_uuid(),'project_task' FROM generate_series(1,3) RETURNING id
         ) INSERT INTO project_tasks(title,owner_user_id,share_id,project_id,status_id,tracker_id)
           SELECT $1,$2,c.id,$3,s.id,t.id FROM config c CROSS JOIN project_task_status s
           CROSS JOIN project_trackers t WHERE s.is_default AND t.is_default RETURNING id",
    ).bind(&title).bind(user).bind(project).fetch_all(&mut *tx).await?;
    ids.sort_unstable();
    let id = ids[0];
    check_existing_work_link(&mut tx, user, agent, id).await?;

    // Ownership by the manager does not grant the agent access.
    assert!(agent_projects(&mut tx, agent, None, &title, 0, 2).await.unwrap().is_empty());
    assert!(matches!(agent_projects(&mut tx, agent, Some(project), "", 0, 1).await,
        Err(InferenceError::Forbidden)));
    assert!(
        matching(&mut tx, agent, &title, 0, 2)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        fetch(&mut tx, agent, id).await,
        Err(InferenceError::Forbidden)
    ));
    sqlx::query("INSERT INTO share_grants(id,share_id,agent_id,can_write) VALUES(gen_random_uuid(),$1,$2,false)")
        .bind(share).bind(agent).execute(&mut *tx).await?;
    let rows = agent_projects(&mut tx, agent, None, &title.to_uppercase(), 0, 2).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["resource_uri"], format!("galaris://project/{project}"));
    assert_eq!(agent_projects(&mut tx, agent, Some(project), "", 0, 1).await.unwrap(), rows);
    let page = matching(&mut tx, agent, &title.to_uppercase(), 1, 2)
        .await
        .unwrap();
    assert_eq!(page.len(), 2);
    assert_eq!(page[0]["id"], ids[1]);
    assert_eq!(page[1]["id"], ids[2]);
    assert_eq!(page[1]["title"], title);
    assert_eq!(task_label(&page[1]), format!("{title} · {title}"));
    assert!(page[1]["status"].is_string());
    assert!(page[1].get("description").is_none());
    let task = fetch(&mut tx, agent, id).await.unwrap();
    assert_eq!(task["id"], id);
    assert_eq!(task["title"], title);
    assert_eq!(task["resource_uri"], format!("galaris://task/{id}"));
    assert_eq!(task_label(&task), format!("{title} · {title}"));
    assert!(task["events"].is_array());
    let sealed = Observation::detail(&task).unwrap();
    let list = Observation::resources(false, &ids);
    let catalog = Observation::resources(true, &[project]);
    sqlx::query("UPDATE project_tasks SET title=title || ' Updated',lock_version=lock_version+1 WHERE id=$1")
        .bind(id).execute(&mut *tx).await?;
    sealed.authorize(&mut tx, agent, "get", None).await.unwrap();
    list.authorize(&mut tx, agent, "list", None).await.unwrap();
    catalog.authorize(&mut tx, agent, "catalog", None).await.unwrap();
    let mut hidden = task.clone();
    hidden["relations"] = serde_json::json!([{"target_id":i32::MAX}]);
    assert!(matches!(
        Observation::detail(&hidden).unwrap().authorize(&mut tx, agent, "get", None).await,
        Err(InferenceError::Forbidden)
    ));

    sqlx::query(
        "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
                VALUES($1,'project_get',false,'disabled')",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    assert!(matches!(
        sealed.authorize(&mut tx, agent, "get", None).await,
        Err(InferenceError::Forbidden)
    ));
    list.authorize(&mut tx, agent, "list", None).await.unwrap();
    assert!(matches!(
        fetch(&mut tx, agent, id).await,
        Err(InferenceError::Forbidden)
    ));
    assert_eq!(
        matching(&mut tx, agent, &title, 0, 1).await.unwrap()[0]["id"],
        id
    );
    sqlx::query(
        "UPDATE connection_function_state SET function_name='project_list'
                 WHERE connection_id=$1 AND function_name='project_get'",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    assert!(
        matching(&mut tx, agent, &title, 0, 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(fetch(&mut tx, agent, id).await.unwrap()["id"], id);

    sqlx::query("DELETE FROM connection_function_state WHERE connection_id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM share_grants WHERE share_id=$1")
        .bind(share)
        .execute(&mut *tx)
        .await?;
    assert!(
        matching(&mut tx, agent, &title, 0, 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        fetch(&mut tx, agent, id).await,
        Err(InferenceError::Forbidden)
    ));
    for (page, action) in [(&sealed, "get"), (&list, "list"), (&catalog, "catalog")] {
        assert!(matches!(
            page.authorize(&mut tx, agent, action, None).await,
            Err(InferenceError::Forbidden)
        ));
    }
    tx.rollback().await
}

async fn check_existing_work_link(
    tx: &mut Tx<'_>, user: i32, agent: i32, task: i32,
) -> Result<(), sqlx::Error> {
    use crate::app::project::work;

    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost,status,data)
         VALUES ($1,'Existing draft',$2,$3,false,0,'CREATE','{}')",
    ).bind(id).bind(agent).bind(user).execute(&mut **tx).await?;
    let mut caller = Caller { user: Some(user), ..Default::default() };
    assert!(work::attach(tx, &caller, task, id).await.is_err());
    caller.work_edit = true;
    work::attach(tx, &caller, task, id).await.unwrap();
    assert!(work::attach(tx, &caller, task, id).await.is_err());
    let data: Value = sqlx::query_scalar("SELECT data FROM public.work WHERE id=$1")
        .bind(id).fetch_one(&mut **tx).await?;
    assert!(data.get("native_initial").is_none());
    let hidden = work::report(tx, &caller, task).await.unwrap();
    assert!(hidden["works"].as_array().unwrap().is_empty());
    caller.work_read = true;
    let visible = work::report(tx, &caller, task).await.unwrap();
    assert_eq!(visible["works"][0]["id"], id.to_string());
    assert!(matches!(work::authorize_project_report(tx, agent, task, &[id]).await,
        Err(InferenceError::Forbidden)));
    Ok(())
}
