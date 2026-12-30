use axum::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

pub(in crate::app::process) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    api: &str,
    template: Uuid,
    agent: i32,
    editor_id: i32,
    [owner, editor, stranger]: [&str; 3],
) {
    let share = Uuid::new_v4();
    let code = format!("owner-{share}");
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:owner">
        <process id="example" isExecutable="true">
            <startEvent id="start"/><endEvent id="end"/>
            <sequenceFlow id="link" sourceRef="start" targetRef="end"/>
        </process></definitions>"#;
    let owner_id: i32 = sqlx::query_scalar(
        "WITH config AS (
             INSERT INTO public.share_configs(id,resource_kind)
             VALUES($1,'process') RETURNING id
         )
         INSERT INTO public.process_definitions(service_id,engine_process_id,label,code,
             bpmn_xml,owner_user_id,share_id,share_kind)
         SELECT d.service_id,$2,'Example',$2,$4,d.owner_user_id,config.id,'process'
         FROM public.process_definitions d,config WHERE d.share_id=$3 RETURNING owner_user_id",
    )
    .bind(share)
    .bind(&code)
    .bind(template)
    .bind(xml)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,user_id,can_write)
                 VALUES(gen_random_uuid(),$1,$2,true)",
    )
    .bind(share)
    .bind(editor_id)
    .execute(pool)
    .await
    .unwrap();
    let url = format!("{api}/processes/internal/definitions/{code}/owner");
    let patch = |token: &str, kind: &str, id: i32, version: i32| {
        client
            .patch(&url)
            .bearer_auth(token)
            .json(&json!({"kind":kind,"id":id,"expected_lock_version":version}))
            .send()
    };
    for request in [
        patch(stranger, "agent", agent, 1),
        patch(editor, "user", editor_id, 1),
        patch(owner, "user", editor_id, 1),
    ] {
        assert_eq!(request.await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(
        patch(owner, "team", agent, 1).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let response = patch(owner, "agent", agent, 1)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(response["owner"]["kind"], "agent");
    assert_eq!(response["owner"]["id"], agent);
    assert_eq!(response["can_manage"], true);
    assert_eq!(response["lock_version"], 2);
    assert_eq!(response["graph"]["nodes"][0]["id"], "start");
    assert_eq!(
        patch(owner, "user", owner_id, 1).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let same = patch(owner, "agent", agent, 2)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(same["lock_version"], 2);
    let returned = patch(owner, "user", owner_id, 2)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(returned["owner"]["id"], owner_id);
    assert_eq!(returned["owner"]["is_current_user"], true);
    assert_eq!(returned["lock_version"], 3);
    assert_eq!(returned["revision"], 1);
    assert_eq!(returned["xml"], xml);
    assert_eq!(returned["graph"], response["graph"]);
    let grants:(i64,bool,bool,i32)=sqlx::query_as(
        "SELECT count(*),bool_or(g.agent_id=$2 AND g.can_write),bool_or(g.user_id=$3 AND g.can_write),c.revision
         FROM public.share_grants g JOIN public.share_configs c ON c.id=g.share_id
         WHERE g.share_id=$1 GROUP BY c.revision"
    ).bind(share).bind(agent).bind(editor_id).fetch_one(pool).await.unwrap();
    assert_eq!(grants, (2, true, true, 5));
}
