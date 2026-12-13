use axum::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

pub(in crate::app::process) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    api: &str,
    [owner, editor, stranger]: [&str; 3],
    existing_share: Uuid,
    editor_id: i32,
) {
    let share = Uuid::new_v4();
    let code = format!("detail-{share}");
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:detail">
        <process id="example" isExecutable="true">
            <startEvent id="start"/><endEvent id="end"/>
            <sequenceFlow id="link" sourceRef="start" targetRef="end"/>
        </process></definitions>"#;
    let url = format!("{api}/processes/internal/definitions/{code}");
    let get = |token: &str| client.get(&url).bearer_auth(token).send();
    let read = |token: &str| {
        let response = get(token);
        async move {
            response
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    assert_eq!(get(owner).await.unwrap().status(), StatusCode::NOT_FOUND);
    let id: i32 = sqlx::query_scalar(
        "WITH config AS (
             INSERT INTO public.share_configs(id,resource_kind)
             VALUES($1,'process') RETURNING id
         )
         INSERT INTO public.process_definitions(service_id,engine_process_id,label,code,
             bpmn_xml,owner_user_id,share_id,share_kind,archived)
         SELECT d.service_id,$2,'Example',$2,$4,d.owner_user_id,config.id,'process',true
         FROM public.process_definitions d,config WHERE d.share_id=$3 RETURNING id",
    )
    .bind(share)
    .bind(&code)
    .bind(existing_share)
    .bind(xml)
    .fetch_one(pool)
    .await
    .unwrap();
    let detail = read(owner).await;
    assert_eq!(detail["id"], id);
    assert_eq!(detail["title"], "Example");
    assert_eq!(detail["owner"]["is_current_user"], true);
    assert_eq!(detail["can_manage"], true);
    assert_eq!(detail["archived"], true);
    assert_eq!(detail["xml"], xml);
    assert_eq!(detail["graph"]["nodes"][0]["id"], "start");
    assert_eq!(detail["target_namespace"], "urn:detail");
    assert_eq!(detail["declared_executable"], true);
    assert!(detail.get("imports").is_none());
    assert_eq!(get(editor).await.unwrap().status(), StatusCode::FORBIDDEN);
    crate::app::process::definition_validation::tests::verify(
        client, api, [owner, editor, stranger], &code, xml,
    ).await;
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,user_id,can_write)
                 VALUES(gen_random_uuid(),$1,$2,false)",
    )
    .bind(share)
    .bind(editor_id)
    .execute(pool)
    .await
    .unwrap();
    let shared = read(editor).await;
    assert_eq!(shared["owner"]["is_current_user"], false);
    assert_eq!(shared["can_write"], false);
    assert_eq!(shared["can_manage"], false);

    let sources = json!({"location":"main.bpmn", "imports":{"other.bpmn":"<other/>"}});
    sqlx::query(
        "WITH changed AS (
             UPDATE public.process_definitions SET bpmn_xml='<unsupported/>',revision=2,lock_version=3
             WHERE id=$1 RETURNING id,bpmn_xml,revision
         )
         INSERT INTO public.process_definition_revisions(id,process_id,revision,bpmn_xml,bpmn_sources)
         SELECT gen_random_uuid(),id,revision,bpmn_xml,$2 FROM changed",
    )
    .bind(id)
    .bind(&sources)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE public.share_configs SET global_access=2 WHERE id=$1")
        .bind(share)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(get(stranger).await.unwrap().status(), StatusCode::FORBIDDEN);
    let updated = read(editor).await;
    assert_eq!(updated["revision"], 2);
    assert_eq!(updated["lock_version"], 3);
    assert_eq!(updated["can_write"], true);
    assert_eq!(updated["can_manage"], false);
    assert_eq!(updated["xml"], "<unsupported/>");
    assert_eq!(updated["graph"], Value::Null);
    assert_eq!(updated["location"], sources["location"]);
    assert_eq!(updated["imports"], sources["imports"]);
    crate::app::process::definition_archive::verify(
        pool, client, &url, id, xml, [owner, editor, stranger],
    ).await;
    sqlx::query(
        "WITH revoke AS (UPDATE public.share_configs SET global_access=0 WHERE id=$1)
         DELETE FROM public.share_grants WHERE share_id=$1",
    )
    .bind(share)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(get(editor).await.unwrap().status(), StatusCode::FORBIDDEN);
}
