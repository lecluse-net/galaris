//! Existing rounds without a native execution receipt.
use axum::http::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    history_router::history_routes, message_router::tests::new_user,
    push_delivery::tests::test_pool,
};
use crate::core::http::AppState;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_chat_room_work_reads_external_history_under_live_membership()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_process_events();
    let pool = test_pool().await;
    let room = Uuid::new_v4();
    let code = format!("external-{}", room.simple());
    let (viewer, _) = new_user(&pool, &code).await;
    let (manager, _) = new_user(&pool, &format!("manager-{code}")).await;
    let token = format!("ut_{}", Uuid::new_v4().simple());
    let (role, agent, service, connection): (i32, i32, i32, i32) = sqlx::query_as(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES ('Synthetic','N') RETURNING id),
         agent AS (INSERT INTO agents(user_id,title_id,code,first_name,last_name)
           SELECT $1,id,$2,'Synthetic','Agent' FROM title RETURNING id),
         service AS (INSERT INTO services(code,label,description,connection_schema,messenger_config)
           VALUES ($2,'Synthetic external','','{}','{\"service\":\"matrix\"}') RETURNING id),
         account AS (INSERT INTO connections(agent_id,service_id,active)
           SELECT agent.id,service.id,false FROM agent,service RETURNING id),
         reader AS (INSERT INTO roles(code) VALUES ($2) RETURNING id),
         granted AS (INSERT INTO role_privileges(role_id,privilege_id)
           SELECT reader.id,p.id FROM reader,privileges p WHERE p.code='WORK_EDIT'),
         assigned AS (INSERT INTO assignments(user_id,role_id,is_default)
           SELECT $3,id,true FROM reader),
         credential AS (INSERT INTO user_tokens(user_id,token_encrypted,token_hash,enabled)
           VALUES ($3,'synthetic',$4,true))
         SELECT reader.id,agent.id,service.id,account.id FROM reader,agent,service,account",
    )
    .bind(manager)
    .bind(&code)
    .bind(viewer)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .fetch_one(&pool)
    .await?;
    let member = Uuid::new_v4();
    let anchor = Uuid::new_v4();
    let root = Uuid::new_v4();
    sqlx::query(
        "WITH room AS (INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
            VALUES ($1,$2,'room','Synthetic','direct','text') RETURNING id),
         identity AS (INSERT INTO messenger_users(id,service_id,galaris_user_id,external_id)
            VALUES ($3,$4,$5,$6) RETURNING id),
         membership AS (INSERT INTO messenger_room_users(room_id,user_id)
            SELECT room.id,identity.id FROM room,identity),
         msg AS (INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id)
            SELECT $7,$2,$4,'matrix','historical','inbound',id FROM room RETURNING id),
         turn AS (INSERT INTO conversation_rounds(id,room_id,status,driver_code)
            SELECT gen_random_uuid(),id,'SUCCESS','internal' FROM room RETURNING id),
         input AS (INSERT INTO conversation_round_messages(round_id,message_id,role,sequence)
            SELECT turn.id,msg.id,'input',1 FROM turn,msg),
         history AS (INSERT INTO work(id,agent_id,label,status,ai,cost,data,execution_result)
            VALUES ($8,$9,'Historical','SUCCESS',true,0,'{\"_agent_run_checkpoint\":\"private-checkpoint\"}',
                    '{\"result\":\"Prior response\",\"messages\":[{\"tool_result\":{\"token\":\"private-token\"}}]}')
            RETURNING id),
         pending AS (INSERT INTO work(id,agent_id,label,status,ai,cost)
            VALUES(gen_random_uuid(),$9,'Unrelated','EXEC',true,0))
         INSERT INTO conversation_work_links(id,round_id,work_id,action_key)
            SELECT gen_random_uuid(),turn.id,history.id,'original' FROM turn,history",
    ).bind(room).bind(connection).bind(member).bind(service).bind(viewer)
        .bind(format!("user:{viewer}")).bind(anchor).bind(root).bind(agent).execute(&pool).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!(
        "http://{}/api/chat/rooms/{room}/work",
        listener.local_addr()?
    );
    let router = history_routes()
        .merge(super::profile_routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: None,
            shutdown: CancellationToken::new(),
        });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(8))
        .build()?;
    let read = |query: &str| {
        client
            .get(format!("{url}{query}"))
            .bearer_auth(&token)
            .send()
    };
    // A committed prompt updates the room while Chat reloads all three panels.
    let panel = |name: &str| {
        let base = url.trim_end_matches("/work");
        match name {
            "previews" => format!("{base}/messages/{anchor}/previews"),
            _ => format!("{base}/{name}?from_message_id={anchor}&page_size=500"),
        }
    };
    let load_panel = async |name: &str| -> Result<Value, sqlx::Error> {
        let mut write = pool.begin().await?;
        sqlx::query("UPDATE messenger_rooms SET updated_at=clock_timestamp() WHERE id=$1")
            .bind(room)
            .execute(&mut *write)
            .await?;
        let (status, body) = super::history_router::tests::get_during_write(&pool, write, async {
            let response = client
                .get(panel(name))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap();
            (response.status(), response.json::<Value>().await.unwrap())
        })
        .await;
        assert_eq!(status, StatusCode::OK, "{name}: {body:?}");
        Ok(body)
    };
    let page = load_panel("work").await?;
    assert_eq!(page["total"], 1);
    let work = &page["items"][0];
    assert_eq!(work["id"], json!(root));
    assert_eq!(work["directly_linked"], true);
    assert_eq!(work["execution_result"]["result"], "Prior response");
    assert!(!page.to_string().contains("private-"));
    assert_eq!(
        read(&format!("?agent_id={agent}")).await?.status(),
        StatusCode::FORBIDDEN
    );
    let activity = format!("{}/activity", url.trim_end_matches("/work"));
    let round: Uuid = sqlx::query_scalar("SELECT id FROM conversation_rounds WHERE room_id=$1")
        .bind(room)
        .fetch_one(&pool)
        .await?;
    let detail = format!("{activity}/{round}");
    let get = |url: &str| client.get(url).bearer_auth(&token).send();
    assert_eq!(get(&detail).await?.status(), StatusCode::FORBIDDEN);
    let resources = [
        "documents",
        "processes",
        #[cfg(target_os = "linux")]
        "previews",
    ];
    for name in resources {
        assert_eq!(get(&panel(name)).await?.status(), StatusCode::FORBIDDEN);
    }
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges
         WHERE code IN ('CHAT_ACCESS','PROCESS_READ','DOCUMENT_ACCESS')",
    )
    .bind(role)
    .execute(&pool)
    .await?;
    for name in resources {
        let body = load_panel(name).await?;
        if name == "previews" {
            assert_eq!(body, json!([]));
        } else {
            assert_eq!(body["total"], 0, "{name}: {body:?}");
        }
    }
    let result = json!({
        "result":"Final answer", "prompt":"private-prompt", "tools_used":["search"],
        "success":false, "cost":-2, "execution_time":1.5,
        "messages":[
            {"type":"text","content":"private-retry"},
            {"type":"tool","tool_name":"search","content":"token=private-value",
             "tool_arguments":{"query":"safe","auth":{"api_key":"private-api"}},
             "tool_result":{"found":true},"execution_time":true},
            {"type":"tool","tool_name":"thinking","content":"Step",
             "tool_result":{"notes":"private-notes"}}
        ],
        "metadata":{"error":"failure password=private-error"}
    });
    let response = Uuid::new_v4();
    sqlx::query(
        "WITH finished AS (UPDATE conversation_rounds SET execution_result=$2,last_error='private-fallback'
            WHERE id=$1 RETURNING room_id),
         paused AS (INSERT INTO conversation_rounds(id,room_id,status,driver_code,created_at)
            SELECT gen_random_uuid(),room_id,'PAUSED','internal',now()-interval '1 day' FROM finished),
         output AS (INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id)
            SELECT $3,$4,$5,'matrix','historical-reply','outbound',room_id FROM finished RETURNING id)
         INSERT INTO conversation_round_messages(round_id,message_id,role,sequence,response_sequence)
            SELECT $1,id,'output',2,1 FROM output",
    ).bind(round).bind(result).bind(response).bind(connection).bind(service).execute(&pool).await?;
    let page: Value = get(&format!("{activity}?page_size=1"))
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(page["total"], 2);
    assert_eq!(page["items"][0]["message_ids"], json!([response, anchor]));
    assert_eq!(page["items"][0]["response_message_id"], json!(response));
    assert_eq!(page["items"][0]["tools_used"], json!(["search"]));
    let older: Value = get(&format!("{activity}?page_size=1&page=2"))
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(
        older["items"][0]["available_actions"],
        json!(["resume", "stop", "respond"])
    );
    let trace: Value = get(&detail).await?.error_for_status()?.json().await?;
    assert!(!trace.to_string().contains("private-"));
    assert_eq!(trace["success"], false);
    assert_eq!(trace["cost"], 0.0);
    assert_eq!(trace["execution_time"], 1.5);
    let steps = &trace["interactions"];
    assert_eq!(steps[0]["sequence"], 1);
    assert_eq!(
        steps[0]["arguments"],
        json!({"query":"safe","auth":{"api_key":"[redacted]"}})
    );
    assert_eq!(steps[0]["content"], "token=[redacted]");
    assert_eq!(steps[1]["result"], json!({}));
    assert_eq!(steps[2]["content"], "Final answer");
    assert_eq!(steps[3]["content"], "failure password=[redacted]");
    assert_eq!(
        get(&format!("{activity}/{}", Uuid::new_v4()))
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&format!("{activity}?page=bad")).await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        get(&format!("{detail}?agent_id={agent}")).await?.status(),
        StatusCode::FORBIDDEN
    );
    // Only ongoing Work and automatic waits supplement the linked tree.
    let standalone: Uuid = sqlx::query_scalar(
        "UPDATE work SET paused=true,data='{\"pause_reasons\":[\"await\"]}'
         WHERE agent_id=$1 AND label='Unrelated' RETURNING id",
    ).bind(agent).fetch_one(&pool).await?;
    assert_eq!(read("").await?.json::<Value>().await?["total"], 1);
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='AGENT_MANAGE_ALL'")
        .bind(role).execute(&pool).await?;
    let page = read("").await?.json::<Value>().await?;
    assert_eq!(page["total"], 2);
    assert!(page["items"].as_array().unwrap().iter().any(|w|
        w["id"] == json!(standalone) && w["paused"] == true && w["directly_linked"] == false));
    let recent = Uuid::new_v4();
    sqlx::query("INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id)
        VALUES ($1,$2,$3,'matrix','recent','inbound',$4)")
        .bind(recent).bind(connection).bind(service).bind(room).execute(&pool).await?;
    let recent_only = format!("?from_message_id={recent}");
    let page = read(&recent_only).await?.json::<Value>().await?;
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["id"], json!(standalone));
    for reason in ["user", "agent:42:hold"] {
        sqlx::query("UPDATE work SET data=$2 WHERE id=$1")
            .bind(standalone).bind(json!({"pause_reasons":["await", reason]}))
            .execute(&pool).await?;
        assert_eq!(read(&recent_only).await?.json::<Value>().await?["total"], 0);
    }
    sqlx::query("UPDATE work SET paused=false,data='{}' WHERE id=$1")
        .bind(standalone).execute(&pool).await?;
    assert_eq!(read(&recent_only).await?.json::<Value>().await?["total"], 1);
    for status in ["ERROR", "SUCCESS"] {
        sqlx::query("UPDATE work SET status=$2::text::workstatus WHERE id=$1")
            .bind(standalone).bind(status).execute(&pool).await?;
        assert_eq!(read(&recent_only).await?.json::<Value>().await?["total"], 0);
        let page = load_panel("work").await?;
        assert_eq!(page["total"], 1);
        assert_eq!(page["items"][0]["id"], json!(root));
    }
    sqlx::query("UPDATE work SET status='EXEC',deleted_at=now() WHERE id=$1")
        .bind(standalone).execute(&pool).await?;
    let page = read("").await?.json::<Value>().await?;
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["id"], json!(root));
    sqlx::query("UPDATE messenger_users SET galaris_user_id=NULL WHERE id=$1")
        .bind(member)
        .execute(&pool)
        .await?;
    // A user:<id> alias has no authority on an external service.
    assert_eq!(read("").await?.status(), StatusCode::FORBIDDEN);
    for name in resources {
        assert_eq!(get(&panel(name)).await?.status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(get(&activity).await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(get(&detail).await?.status(), StatusCode::FORBIDDEN);
    server.abort();
    Ok(())
}
