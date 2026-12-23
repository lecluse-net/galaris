use super::read;
use crate::{
    app::harness::contracts::InferenceError,
    core::{database, settings::Settings},
};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

#[test]
fn sealed_work_page_keeps_owners_membership_and_cursor_when_progress_changes() {
    let entry = |id| json!({"uri":format!("galaris://work/{}",Uuid::from_u128(id)),
        "revision":1,"modified_at":"first","metadata":{"agent_id":1,"status":"RUNNING"}});
    let original = json!({"uri":"galaris://work/","entries":[entry(1),entry(2)],"next_cursor":"2"});
    let same = |page: &Value| super::same_work_page(&json!(original.to_string()), &json!(page.to_string()));
    let mut advanced = original.clone();
    advanced["entries"].as_array_mut().unwrap().reverse();
    advanced["entries"][0]["revision"] = json!(2);
    advanced["entries"][0]["modified_at"] = json!("later");
    advanced["entries"][0]["metadata"]["status"] = json!("SUCCESS");
    assert!(same(&advanced));
    for (field, value) in [("agent_id", json!(2)), ("label", json!("changed"))] {
        let mut changed = advanced.clone();
        changed["entries"][0]["metadata"][field] = value;
        assert!(!same(&changed));
    }
    for replacement in [entry(1), entry(3)] {
        let mut changed = advanced.clone();
        changed["entries"][0] = replacement;
        assert!(!same(&changed));
    }
    advanced["next_cursor"] = json!("4");
    assert!(!same(&advanced));
}

async fn agent(db: &mut PgConnection) -> Result<i32, sqlx::Error> {
    let code = format!("work-{}", Uuid::new_v4().simple());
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
    read(tx, agent, tool, args.as_object().unwrap().clone()).await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_work_directory_scopes_pages_redacts_reads_and_rechecks_delegation()
-> Result<(), Box<dyn std::error::Error>> {
    let env = Settings::from_env()?;
    assert_eq!(env.app_env, "test");
    assert_eq!(env.database.name, "rust_test");
    let pool = database::pool(&env.database);
    let mut tx = pool.begin().await?;
    let owner = agent(&mut tx).await?;
    let requester = agent(&mut tx).await?;
    let peer = agent(&mut tx).await?;
    let private = Uuid::new_v4();
    let shared = Uuid::new_v4();
    let private_uri = format!("galaris://work/{private}");
    let shared_uri = format!("galaris://work/{shared}");
    let retained = "Synthetic retained content ☀. ".repeat(1000);
    let result = json!({"result":"Report ready","messages":[{
        "type":"tool","tool_arguments":{"query":"Daily report","token":"synthetic-private-token"},
        "tool_result":{"content":retained,"password":"synthetic-private-password"}
    }]});
    sqlx::query(
        "INSERT INTO public.work(id,agent_id,requester_agent_id,label,objective,status,revision,
                                  ai,cost,execution_result,updated_at,deleted_at,data)
         VALUES ($1,$3,NULL,'Private','For the owner','SUCCESS',3,false,0,NULL,now()-interval '1 day',NULL,NULL),
                ($2,$3,$4,'Requested','Prepare the report','SUCCESS',7,false,0,$5,now(),NULL,$6),
                (gen_random_uuid(),$3,$4,'Archived','Hidden','SUCCESS',9,false,0,NULL,now(),now(),NULL)",
    )
    .bind(private)
    .bind(shared)
    .bind(owner)
    .bind(requester)
    .bind(&result)
    .bind(json!({"language":"en","_agent_run_checkpoint":{"state":"internal-marker"}}))
    .execute(&mut *tx)
    .await?;

    let first = call(
        &mut tx,
        owner,
        "file_list",
        json!({"uri":"galaris://work/","max_entries":1}),
    )
    .await?;
    assert_eq!(first["entries"].as_array().unwrap().len(), 1);
    assert_eq!(first["entries"][0]["uri"], shared_uri);
    assert_eq!(first["entries"][0]["revision"], 7);
    assert_eq!(first["truncated"], true);
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = call(
        &mut tx,
        owner,
        "file_list",
        json!({"uri":"galaris://work/","max_entries":1,"cursor":cursor}),
    )
    .await?;
    assert_eq!(second["entries"].as_array().unwrap().len(), 1);
    assert_eq!(second["entries"][0]["uri"], private_uri);
    assert_eq!(second["truncated"], false);
    assert!(second["next_cursor"].is_null());
    let own = call(&mut tx, owner, "file_read", json!({"uri":private_uri})).await?;
    let own: Value = serde_json::from_str(own["content"].as_str().unwrap())?;
    assert_eq!(own["objective"], "For the owner");

    let requested = call(
        &mut tx,
        requester,
        "file_list",
        json!({"uri":"galaris://work/"}),
    )
    .await?;
    assert_eq!(requested["entries"].as_array().unwrap().len(), 1);
    assert_eq!(requested["entries"][0]["uri"], shared_uri);
    assert_eq!(
        call(&mut tx, requester, "file_read", json!({"uri":private_uri})).await,
        Err(InferenceError::Forbidden)
    );
    let info = call(&mut tx, requester, "file_info", json!({"uri":shared_uri})).await?;
    assert_eq!(info["revision"], 7);
    assert_eq!(info["metadata"]["requester_agent_id"], requester);

    // Reassemble by character offsets. Redaction must not truncate useful
    // output or change the execution record persisted by the owner.
    let mut source = String::new();
    let mut offset = 0usize;
    for _ in 0..8 {
        let page = call(
            &mut tx,
            requester,
            "file_read",
            json!({"uri":shared_uri,"offset":offset,"max_chars":10000}),
        )
        .await?;
        assert_eq!(page["revision"], 7);
        assert_eq!(page["start"], offset);
        let chunk = page["content"].as_str().unwrap();
        let size = chunk.chars().count();
        assert!((1..=10000).contains(&size));
        source.push_str(chunk);
        offset += size;
        if page["next_offset"].is_null() {
            assert_eq!(page["total"], offset);
            break;
        }
        assert_eq!(page["next_offset"], offset);
    }
    assert_eq!(info["size"], source.len());
    let payload: Value = serde_json::from_str(&source)?;
    assert_eq!(payload["resource_uri"], shared_uri);
    assert_eq!(payload["agent_id"], owner);
    assert_eq!(payload["requester_agent_id"], requester);
    assert_eq!(payload["data"]["language"], "en");
    assert!(payload["data"].get("_agent_run_checkpoint").is_none());
    assert!(!source.contains("internal-marker"));
    let message = &payload["execution_result"]["messages"][0];
    assert_eq!(
        message["tool_arguments"],
        json!({"query":"Daily report","token":"[REDACTED]"})
    );
    assert_eq!(
        message["tool_result"],
        json!({"content":retained,"password":"[REDACTED]"})
    );
    let stored: Value = sqlx::query_scalar("SELECT execution_result FROM public.work WHERE id=$1")
        .bind(shared)
        .fetch_one(&mut *tx)
        .await?;
    assert_eq!(stored, result);

    // Membership alone is not an administrative delegation.
    sqlx::query("WITH team AS (INSERT INTO public.agent_groups(name) VALUES('Synthetic team') RETURNING id)
        INSERT INTO public.agent_teams(team_id,agent_id) SELECT id,unnest(ARRAY[$1::int,$2::int]) FROM team")
        .bind(owner).bind(peer).execute(&mut *tx).await?;
    let empty = call(&mut tx, peer, "file_list", json!({"uri":"galaris://work/"})).await?;
    assert_eq!(empty["entries"], json!([]));
    for tool in ["file_info", "file_read"] {
        assert_eq!(
            call(&mut tx, peer, tool, json!({"uri":shared_uri})).await,
            Err(InferenceError::Forbidden)
        );
    }
    let connection: i32 = sqlx::query_scalar(
        "WITH account AS (
            INSERT INTO public.connections(agent_id,service_id,active)
            SELECT $1,id,true FROM public.services WHERE code='work'
            ON CONFLICT(service_id,agent_id,singleton_key) DO UPDATE SET active=true RETURNING id)
         INSERT INTO public.connection_params(connection_id,param_name,param_value)
         SELECT id,'services.management_scope','team' FROM account
         ON CONFLICT(connection_id,param_name) DO UPDATE SET param_value='team' RETURNING connection_id",
    )
    .bind(peer)
    .fetch_one(&mut *tx)
    .await?;
    let delegated = call(
        &mut tx,
        peer,
        "file_list",
        json!({"uri":"galaris://work/","max_entries":1}),
    )
    .await?;
    assert_eq!(delegated["entries"][0]["uri"], shared_uri);
    let cursor = delegated["next_cursor"].as_str().unwrap();
    let query = json!({"uri":"galaris://work/","query":"THE REPORT","mode":"text"});
    let hits: Value = serde_json::from_str(
        &crate::app::file_share::directory_search::search(
            &mut tx,
            peer,
            &query,
            &["info", "search"],
        )
        .await?,
    )?;
    assert_eq!(hits["hits"].as_array().unwrap().len(), 1);
    assert_eq!(hits["hits"][0]["resource"]["uri"], shared_uri);
    assert_eq!(hits["hits"][0]["resource"]["capabilities"], json!(["info"]));
    call(&mut tx, peer, "file_read", json!({"uri":private_uri})).await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await?;
    let revoked = call(
        &mut tx,
        peer,
        "file_list",
        json!({"uri":"galaris://work/","cursor":cursor}),
    )
    .await?;
    assert_eq!(revoked["entries"], json!([]));
    let hits: Value = serde_json::from_str(
        &crate::app::file_share::directory_search::search(
            &mut tx,
            peer,
            &query,
            &["info", "search"],
        )
        .await?,
    )?;
    assert_eq!(hits["hits"], json!([]));
    assert_eq!(
        call(&mut tx, peer, "file_read", json!({"uri":private_uri})).await,
        Err(InferenceError::Forbidden)
    );
    tx.rollback().await?;
    Ok(())
}
