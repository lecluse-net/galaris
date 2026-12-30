#[path = "work_panel/processes.rs"]
mod processes;

use super::*;

async fn read(client: &reqwest::Client, endpoint: &str, bearer: &str) -> (StatusCode, Value) {
    let response = client
        .get(endpoint)
        .bearer_auth(bearer)
        .send()
        .await
        .unwrap();
    (response.status(), response.json().await.unwrap())
}

pub(super) async fn exercise(
    pool: &PgPool,
    client: &reqwest::Client,
    endpoint: &str,
    source: &Source,
    key: &str,
    anchor: Uuid,
    root: Uuid,
) {
    let url = format!("{}/work", endpoint.strip_suffix("/messages").unwrap());
    let selected = format!("{url}?from_message_id={anchor}");
    let actor = token(source.requester, source.role, "requester", source.room, key);
    let outsider = token(source.other, source.role, "other", source.room, key);
    assert_eq!(
        read(client, &selected, &actor).await.0,
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='WORK_ACCESS'",
    )
    .bind(source.role)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        read(client, &selected, &outsider).await.0,
        StatusCode::FORBIDDEN
    );
    let as_agent = format!("{selected}&agent_id={}", source.agent);
    assert_eq!(
        read(client, &as_agent, &actor).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, page) = read(client, &selected, &actor).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 1);
    assert_eq!(page["page_size"], 10);
    assert_eq!(page["items"][0]["id"], json!(root));
    assert_eq!(page["items"][0]["directly_linked"], true);
    assert_eq!(page["items"][0]["execution_result"]["result"], ANSWER);
    assert_eq!(
        read(client, &format!("{url}?page_size=501"), &actor)
            .await
            .1["page_size"],
        501
    );
    assert_eq!(
        read(client, &format!("{url}?page_size=0"), &actor).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        read(
            client,
            &format!("{url}?from_message_id={}", Uuid::new_v4()),
            &actor
        )
        .await
        .1["total"],
        0
    );

    let child = Uuid::new_v4();
    let causal = Uuid::new_v4();
    let delegated: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
        SELECT $1,$2,title_id,'Delegated','Fixture' FROM public.agents WHERE id=$3 RETURNING id",
    )
    .bind(format!("delegated-{}", child.simple()))
    .bind(source.other)
    .bind(source.agent)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.work(id,label,agent_id,status,ai,cost,parent_id,source_work_id,data,paused)
        VALUES ($1,'Delegated child',$4,'SUCCESS',true,0,$3,$3,'{}',false),
               ($2,'Causal child',$4,'SUCCESS',true,0,NULL,$1,'{\"_agent_run_checkpoint\":\"private-sentinel\"}',false),
               (gen_random_uuid(),'Waiting',$5,'EXEC',true,0,NULL,NULL,'{\"pause_reasons\":[\"await\"]}',true),
               (gen_random_uuid(),'Manual pause',$5,'EXEC',true,0,NULL,NULL,'{\"pause_reasons\":[\"user\"]}',true),
               (gen_random_uuid(),'Agent pause',$5,'EXEC',true,0,NULL,NULL,'{\"pause_reasons\":[\"agent:4\"]}',true)")
        .bind(child).bind(causal).bind(root).bind(delegated).bind(source.agent).execute(pool).await.unwrap();
    let (_, page) = read(client, &selected, &actor).await;
    assert_eq!(page["total"], 3);
    assert!(!page.to_string().contains("private-sentinel"));
    let rows = page["items"].as_array().unwrap();
    for (id, parent) in [(child, root), (causal, child)] {
        let item = rows.iter().find(|row| row["id"] == json!(id)).unwrap();
        assert_eq!(item["tree_parent_id"], json!(parent));
        assert_eq!(item["directly_linked"], false);
    }
    processes::exercise(pool, client, endpoint, source, key, anchor, causal).await;
    let (_, third) = read(client, &format!("{selected}&page=3&page_size=1"), &actor).await;
    assert_eq!(third["total"], 3);
    assert_eq!(third["items"][0]["id"], json!(root));
    let manager: i32 = sqlx::query_scalar("SELECT user_id FROM public.agents WHERE id=$1")
        .bind(source.agent)
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(manager)
        .bind(source.role)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='CHAT_IMPERSONATE'",
    )
    .bind(source.role)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        read(client, &as_agent, &actor).await.0,
        StatusCode::FORBIDDEN
    );
    let manager = token(manager, source.role, "manager", source.room, key);
    let (status, page) = read(client, &as_agent, &manager).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 4);
    assert!(
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["label"] == "Waiting")
    );
}
