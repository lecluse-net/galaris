use crate::app::process::bpmn_linear_compiler::validation::authoring;
use axum::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

pub(in crate::app::process) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    api: &str,
    [owner, editor, stranger]: [&str; 3],
    existing_share: Uuid,
) {
    let share = Uuid::new_v4();
    let code = format!("simulation_{}", share.simple());
    let mut graph = json!({
        "schema_version":"galaris.bpmn/v2",
        "variables":[{"name":"result","type":"string","nullable":false,"default":{"type":"string","value":"original"}}],
        "nodes":[{"id":"begin","kind":"start","title":"Start"},{"id":"finish","kind":"end","title":"End","outputs":["result"]}],
        "flows":[{"id":"done","source":"begin","target":"finish"}]
    });
    let xml = authoring::prepare(&code, &json!({"graph":graph})).unwrap();
    let id: i32 = sqlx::query_scalar(
        "WITH config AS (
             INSERT INTO public.share_configs(id,resource_kind)
             VALUES($1,'process') RETURNING id
         )
         INSERT INTO public.process_definitions(service_id,engine_process_id,label,code,
             bpmn_xml,owner_user_id,share_id,share_kind)
         SELECT d.service_id,$2,'Simulation',$2,$4,d.owner_user_id,config.id,'process'
         FROM public.process_definitions d,config WHERE d.share_id=$3 RETURNING id",
    )
    .bind(share)
    .bind(&code)
    .bind(existing_share)
    .bind(&xml)
    .fetch_one(pool)
    .await
    .unwrap();
    graph["variables"][0]["default"]["value"] = json!("edited");
    let body = json!({"graph":graph,"definition":{"code":code,"revision":1},
        "expected":{"result":{"type":"string","value":"edited"}}});
    let url = format!("{api}/processes/internal/simulate");
    let post = |token: &str, data: &Value| client.post(&url).bearer_auth(token).json(data).send();
    for token in [editor, stranger] {
        assert_eq!(
            post(token, &body).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let mut stale = body.clone();
    stale["definition"]["revision"] = json!(2);
    assert_eq!(
        post(owner, &stale).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let response = post(owner, &body).await.unwrap();
    let status = response.status();
    let result = response.json::<Value>().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["draft"]["output"], body["expected"]);
    assert_eq!(result["draft"]["exact_check"], true);
    assert_eq!(
        result["saved"]["output"]["result"],
        json!({"type":"string","value":"original"})
    );
    assert_eq!(result["saved"]["exact_check"], false);
    assert_eq!(result["difference"]["kind"], "values");
    assert!(result["draft"]["steps"][1].get("values").is_none());
    let unchanged: bool = sqlx::query_scalar(
        "SELECT d.bpmn_xml=$2 AND d.revision=1 AND NOT EXISTS (
            SELECT FROM public.process_runs r WHERE r.process_id=d.id
         ) FROM public.process_definitions d WHERE d.id=$1",
    )
    .bind(id)
    .bind(&xml)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(unchanged);
}
