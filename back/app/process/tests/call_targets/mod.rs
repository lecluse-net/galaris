use super::*;
#[cfg(galaris_server)]
use crate::{
    app::process::sharing_router::tests::{token, user},
    core::{crypto::Encryption, params},
};
#[cfg(galaris_server)]
use sqlx::PgPool;
#[cfg(galaris_server)]
use tokio_util::sync::CancellationToken;
#[cfg(galaris_server)]
use uuid::Uuid;

const CHILD: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:g="https://galaris.ai/bpmn/v1">
<process id="Child" isExecutable="true">
<extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn","variables":[
{"name":"request","type":"string","nullable":false},
{"name":"result","type":"int","nullable":false,"default":{"type":"int","value":7}},
{"name":"picture","type":"File","nullable":true,"mime_type":"image/png"}
]}</g:workflow></extensionElements>
<startEvent id="Start"><extensionElements><g:variables>{"inputs":["request"],"outputs":[]}</g:variables><g:config>{}</g:config></extensionElements></startEvent>
<endEvent id="End"><extensionElements><g:variables>{"inputs":[],"outputs":["result","picture"]}</g:variables><g:config>{}</g:config></extensionElements></endEvent>
<sequenceFlow id="Next" sourceRef="Start" targetRef="End"/>
</process></definitions>"#;

#[test]
fn target_contract_requires_only_exposed_outputs_and_checks_nullable_mime_and_format() {
    let requested = json!({"name":"result","type":"int","nullable":true});
    assert!(compatible(std::slice::from_ref(&requested), CHILD));
    assert!(compatible(
        &[],
        &CHILD.replace(" isExecutable=\"true\"", "")
    ));
    assert!(!compatible(
        &[],
        &CHILD.replace("isExecutable=\"true\"", "isExecutable=\"false\"")
    ));
    assert!(!compatible(&[], "<invalid/>"));
    assert!(!compatible(
        &[json!({"name":"request","type":"string","nullable":true})],
        CHILD
    ));
    for (mime, nullable, expected) in [
        ("image/*", true, true),
        ("image/jpeg", true, false),
        ("image/png", false, false),
    ] {
        assert_eq!(
            compatible(
                &[json!({"name":"picture","type":"File","mime_type":mime,"nullable":nullable})],
                CHILD
            ),
            expected
        );
    }
    let document = CHILD.replace("\"File\"", "\"Document\"").replace(
        "\"mime_type\":\"image/png\"",
        "\"document_format\":\"data\"",
    );
    for (format, expected) in [("data", true), ("text", false)] {
        assert_eq!(
            compatible(
                &[
                    json!({"name":"picture","type":"Document","document_format":format,"nullable":true})
                ],
                &document
            ),
            expected
        );
    }
}

#[test]
fn typed_declarations_reject_ambiguous_defaults_and_validate_references() {
    let int = json!({"name":"a","type":"int","nullable":false});
    assert!(!declarations(&[int.clone(), int.clone()]));
    for default in [
        Value::Null,
        json!({"type":"int","value":null}),
        json!({"type":"bool","value":true}),
        json!({"type":"int","value":1.2}),
    ] {
        let mut invalid = int.clone();
        invalid["default"] = default;
        assert!(!declarations(&[invalid]));
    }
    let mut variable = json!({"name":"answer","type":"object","nullable":true,
    "default":{"type":"object","value":{"field":{"type":"Agent","value":1}}}});
    assert!(declarations(&[variable.clone()]));
    variable["default"]["value"]["field"]["value"] = json!(0);
    assert!(!declarations(&[variable]));
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_call_targets_hides_private_titles_and_retains_archived_selection() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let share = Uuid::new_v4();
    let code = format!("call-{share}");
    let owner = user(&pool, &format!("caller-{share}"), true).await;
    let viewer = user(&pool, &format!("viewer-{share}"), false).await;
    sqlx::query("WITH config AS (INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process') RETURNING id),
    service AS (INSERT INTO public.services(code,label,description,connection_schema) VALUES($2,'Synthetic','','{}') RETURNING id)
    INSERT INTO public.process_definitions(service_id,engine_process_id,label,code,bpmn_xml,owner_user_id,share_id,share_kind)
    SELECT service.id,$2,'Synthetic child',$2,$3,$4,config.id,'process' FROM service,config")
    .bind(share).bind(&code).bind(CHILD).bind(owner.0).execute(&pool).await.unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/processes/internal/call-targets",
        listener.local_addr().unwrap()
    );
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::process::routes().with_state(state))
            .await
            .unwrap()
    });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap();
    let post = |token: &str, data: &Value| client.post(&url).bearer_auth(token).json(data).send();
    let owner_token = token(&owner, &key);
    let viewer_token = token(&viewer, &key);
    let data =
        json!({"selected_code":code,"outputs":[{"name":"result","type":"int","nullable":true}]});
    assert_eq!(
        post(&viewer_token, &data).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    for invalid in [
        json!({}),
        json!({"outputs":[],"extra":1}),
        json!({"outputs":[],"selected_code":""}),
        json!({"outputs":[data["outputs"][0],data["outputs"][0]]}),
        json!({"outputs":[{"name":"bad","type":"int","nullable":"false"}]}),
    ] {
        assert_eq!(
            post(&owner_token, &invalid).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let query = |body: &Value| {
        let pending = post(&viewer_token, body);
        async move {
            pending
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='PROCESS_READ'").bind(viewer.1).execute(&pool).await.unwrap();
    let private = query(&data).await;
    assert_eq!(private["selected_title"], Value::Null);
    let visible = |v: &Value| {
        v["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["code"] == code)
    };
    assert!(!visible(&private));
    sqlx::query("INSERT INTO public.share_grants(id,share_id,user_id) VALUES($1,$2,$3)")
        .bind(Uuid::new_v4())
        .bind(share)
        .bind(viewer.0)
        .execute(&pool)
        .await
        .unwrap();
    let shared = query(&data).await;
    assert_eq!(shared["selected_title"], "Synthetic child");
    assert!(visible(&shared));
    let mut mismatch = data.clone();
    mismatch["outputs"][0]["type"] = json!("bool");
    let incompatible = query(&mismatch).await;
    assert!(!visible(&incompatible));
    assert_eq!(incompatible["selected_title"], "Synthetic child");
    sqlx::query("UPDATE public.process_definitions SET archived=true WHERE share_id=$1")
        .bind(share)
        .execute(&pool)
        .await
        .unwrap();
    let archived = query(&data).await;
    assert!(!visible(&archived));
    assert_eq!(archived["selected_title"], "Synthetic child");
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1")
        .bind(share)
        .execute(&pool)
        .await
        .unwrap();
    let revoked = query(&data).await;
    assert!(!visible(&revoked));
    assert_eq!(revoked["selected_title"], Value::Null);
    server.abort();
}
