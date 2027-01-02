use crate::{
    app::{file_share::goal_directory::read, inference::contracts::InferenceError},
    core::{database, settings::Settings},
};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

async fn agent(db: &mut PgConnection) -> Result<i32, sqlx::Error> {
    let code = format!("goals-{}", Uuid::new_v4().simple());
    sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','N') RETURNING id),
              manager AS (INSERT INTO public.users(email,hashed_password,is_active)
                  VALUES($1,'unused',true) RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $2,manager.id,title.id,'Synthetic','Operator' FROM manager,title RETURNING id",
    )
    .bind(format!("{code}@example.invalid"))
    .bind(code)
    .fetch_one(db)
    .await
}

async fn call(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    tool: &str,
    args: Value,
) -> Result<Value, InferenceError> {
    read(tx, agent, tool, args.as_object().unwrap().clone(), None).await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_goal_directory_pages_cycles_and_rechecks_private_tracking_access()
-> Result<(), Box<dyn std::error::Error>> {
    // Root search also queries Process and needs its access responder.
    crate::subscribe_process_events();
    let env = Settings::from_env()?;
    assert_eq!(env.app_env, "test");
    assert_eq!(env.database.name, "rust_test");
    let pool = database::pool(&env.database);
    let mut tx = pool.begin().await?;
    let owner = agent(&mut tx).await?;
    let peer = agent(&mut tx).await?;
    let (goal, tracking): (Uuid, Uuid) = sqlx::query_as(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'document') RETURNING id
         ), tracking AS (
            INSERT INTO public.documents(id,owner_agent_id,share_id,share_kind,title,provider_code,
                resource_id,content_hash,content,content_profile_version,deletion_protected)
            SELECT gen_random_uuid(),$1,id,'document','Synthetic tracking','native',
                gen_random_uuid()::text,repeat('a',64),'<p>Progress recorded.</p>',1,true
            FROM config RETURNING id
         )
         INSERT INTO public.goals(id,agent_id,title,description,tracking_document_id,revision)
         SELECT gen_random_uuid(),$1,'Synthetic goal','<p>Publish the report.</p>',id,7 FROM tracking
         RETURNING id,tracking_document_id",
    )
    .bind(owner)
    .fetch_one(&mut *tx)
    .await?;
    let uri = format!("galaris://goal/{goal}");
    let folder = format!("{uri}/");
    let mut cycles = Vec::new();
    for sequence in [10000, 2, 1] {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO public.goal_cycles(id,goal_id,sequence,status,created_at)
             VALUES(gen_random_uuid(),$1,$2,'RUNNING',now()+make_interval(secs=>$2::int)) RETURNING id",
        )
        .bind(goal)
        .bind(sequence)
        .fetch_one(&mut *tx)
        .await?;
        cycles.push(format!("galaris://goal_cycle/{id}"));
    }
    let root = call(
        &mut tx,
        owner,
        "file_list",
        json!({"uri":"galaris://goal/"}),
    )
    .await?;
    assert_eq!(root["entries"].as_array().unwrap().len(), 1);
    assert_eq!(root["entries"][0]["uri"], folder);
    assert_eq!(root["entries"][0]["is_collection"], true);
    let hidden = call(&mut tx, peer, "file_list", json!({"uri":"galaris://goal/"})).await?;
    assert_eq!(hidden["entries"], json!([]));
    for (location, query, expected) in [
        ("galaris://goal/", "Publish report", &folder),
        (folder.as_str(), "10000", &cycles[0]),
    ] {
        let input = json!({"uri":location,"query":query});
        let result = crate::app::file_share::directory_search::search(
            &mut tx,
            owner,
            &input,
            &["info", "read", "list"],
        )
        .await?;
        let page: Value = serde_json::from_str(&result)?;
        assert_eq!(page["hits"].as_array().unwrap().len(), 1);
        assert_eq!(page["hits"][0]["resource"]["uri"], expected.as_str());
        assert!(!result.contains("Progress recorded."));
    }
    let input = json!({"uri":"galaris://","query":"Synthetic goal"});
    let denied: Value = serde_json::from_str(
        &crate::app::file_share::directory_search::search(&mut tx, peer, &input, &["info", "read"])
            .await?,
    )?;
    assert_eq!(denied["hits"], json!([]));
    let info = call(&mut tx, owner, "file_info", json!({"uri":uri})).await?;
    assert_eq!(info["revision"], 7);
    let file = call(&mut tx, owner, "file_read", json!({"uri":uri})).await?;
    assert_eq!(file["revision"], 7);
    let payload: Value = serde_json::from_str(file["content"].as_str().unwrap())?;
    assert_eq!(payload["description"], "<p>Publish the report.</p>");
    assert_eq!(payload["tracking_document_id"], json!(tracking));
    assert_eq!(payload["tracking_content"], "<p>Progress recorded.</p>");
    assert_eq!(payload["resource_uri"], uri);
    assert_eq!(payload["revision"], 7);
    let recent = call(
        &mut tx,
        owner,
        "file_list",
        json!({"uri":format!("{folder}cycles/"),"max_entries":2}),
    )
    .await?;
    assert_eq!(recent["entries"][0]["uri"], cycles[0]);
    assert_eq!(recent["entries"][1]["uri"], cycles[1]);
    assert_eq!(recent["next_cursor"], "2");

    for limit in [1, 2, 500] {
        let mut cursor = String::new();
        let mut entries = Vec::new();
        for _ in 0..4 {
            let page = call(
                &mut tx,
                owner,
                "file_list",
                json!({
                    "uri":folder,"max_entries":limit,"cursor":cursor
                }),
            )
            .await?;
            assert_eq!(page["ancestors"][0]["uri"], "galaris://");
            assert_eq!(page["ancestors"][1]["uri"], "galaris://goal/");
            assert_eq!(page["ancestors"][2]["uri"], folder);
            let items = page["entries"].as_array().unwrap();
            assert!(!items.is_empty() && items.len() <= limit);
            entries.extend_from_slice(items);
            if page["truncated"] == false {
                assert!(page["next_cursor"].is_null());
                break;
            }
            assert!(entries.len() < 4);
            let next = page["next_cursor"].as_str().unwrap();
            assert_ne!(cursor, next);
            cursor = next.to_owned();
        }
        let expected = [
            (&uri, "Synthetic goal", 0),
            (&cycles[2], "0001", 1),
            (&cycles[1], "0002", 2),
            (&cycles[0], "10000", 10000),
        ];
        assert_eq!(entries.len(), expected.len());
        for (entry, (path, name, order)) in entries.iter().zip(expected) {
            assert_eq!(entry["uri"], path.as_str());
            assert_eq!(entry["name"], name);
            assert_eq!(entry["metadata"]["sort_order"], order);
        }
    }
    let cycle = &cycles[1];
    let descriptor = call(&mut tx, owner, "file_info", json!({"uri":cycle})).await?;
    assert_eq!(descriptor["name"], "0002");
    let file = call(&mut tx, owner, "file_read", json!({"uri":cycle})).await?;
    let payload: Value = serde_json::from_str(file["content"].as_str().unwrap())?;
    assert_eq!(payload["sequence"], 2);
    assert_eq!(payload["goal_id"], json!(goal));
    assert_eq!(payload["resource_uri"], cycle.as_str());
    for (tool, path) in [
        ("file_list", &folder),
        ("file_info", &folder),
        ("file_read", &uri),
        ("file_info", &uri),
        ("file_read", cycle),
        ("file_info", cycle),
    ] {
        assert_eq!(
            call(&mut tx, peer, tool, json!({"uri":path})).await,
            Err(InferenceError::Forbidden)
        );
    }

    // A team grant must be live on every operation, even with a valid cursor.
    let team: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_groups(name) VALUES('Synthetic team') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.agent_teams(team_id,agent_id) VALUES($1,$2),($1,$3)")
        .bind(team)
        .bind(owner)
        .bind(peer)
        .execute(&mut *tx)
        .await?;
    let delegated = sqlx::query(
        "WITH account AS (
            INSERT INTO public.connections(agent_id,service_id,active)
            SELECT $1,id,true FROM public.services WHERE code='goal'
            ON CONFLICT(service_id,agent_id,singleton_key) DO UPDATE SET active=true RETURNING id)
         INSERT INTO public.connection_params(connection_id,param_name,param_value)
         SELECT id,'services.management_scope','team' FROM account
         ON CONFLICT(connection_id,param_name) DO UPDATE SET param_value='team'",
    )
    .bind(peer)
    .execute(&mut *tx)
    .await?;
    assert_eq!(delegated.rows_affected(), 1);
    let first = call(
        &mut tx,
        peer,
        "file_list",
        json!({"uri":folder,"max_entries":1}),
    )
    .await?;
    let cursor = first["next_cursor"].as_str().unwrap();
    call(&mut tx, peer, "file_read", json!({"uri":cycle})).await?;
    sqlx::query("DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2")
        .bind(team)
        .bind(owner)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        call(
            &mut tx,
            peer,
            "file_list",
            json!({"uri":folder,"cursor":cursor})
        )
        .await,
        Err(InferenceError::Forbidden)
    );
    assert_eq!(
        call(&mut tx, peer, "file_read", json!({"uri":cycle})).await,
        Err(InferenceError::Forbidden)
    );
    tx.rollback().await?;
    Ok(())
}
