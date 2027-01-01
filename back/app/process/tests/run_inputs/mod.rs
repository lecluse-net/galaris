use super::*;
use crate::{
    app::process::sharing_router::tests::{token, user},
    core::{
        crypto::Encryption, params,
        storage,
    },
};
use reqwest::multipart::{Form, Part};
use sqlx::PgPool;
use std::{fs, path::PathBuf, sync::Arc};
use tokio_util::sync::CancellationToken;

#[test]
fn release_receipt_matches_historical_unicode_and_sorted_keys() {
    let input: Contribution = serde_json::from_value(
        json!({"expected_revision":4,"start":true,"values":{"z":"é, 🧪","a":7}}),
    )
    .unwrap();
    assert_eq!(
        apply::receipt(&input, 7),
        json!({"revision":4,"actor":7,
        "digest":"30431b7c825f1ec106a4afa7b5de3f51db2ac2abd08736821d420270bebc7aad"})
    );
}

struct Root(PathBuf);
impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const XML: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:g="https://galaris.ai/bpmn/v1" targetNamespace="urn:fixture">
<process id="Child" isExecutable="true">
<extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn","actors":[{"id":"reviewer","name":"Reviewer","kind":"agent"}],"variables":[
{"name":"amount","type":"int","nullable":false},
{"name":"notes","type":"string","nullable":false},
{"name":"report","type":"File","nullable":false,"mime_type":"text/*"}
]}</g:workflow></extensionElements>
<startEvent id="Start"><extensionElements><g:variables>{"inputs":["amount","notes","report"],"outputs":[]}</g:variables><g:config>{}</g:config></extensionElements></startEvent>
<endEvent id="End"><extensionElements><g:variables>{"inputs":[],"outputs":["report"]}</g:variables><g:config>{}</g:config></extensionElements></endEvent>
<sequenceFlow id="Next" sourceRef="Start" targetRef="End"/>
</process></definitions>"#;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a disposable file store"]
async fn postgres_process_run_inputs_upload_revision_revalidation_and_release_once() {
    crate::subscribe_process_events();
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
    let run = Uuid::new_v4();
    let code = format!("input-{run}");
    let root = Root(storage::configured_file_root().unwrap().join(&code));
    fs::create_dir(&root.0).unwrap();
    sqlx::query("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING").execute(&pool).await.unwrap();
    let disk_id: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&pool)
        .await
        .unwrap();
    fs::write(root.0.join(".store-uuid"), disk_id.to_string()).unwrap();
    let owner = user(&pool, &format!("inputowner-{run}"), true).await;
    let other = user(&pool, &format!("inputother-{run}"), true).await;
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT r.id,p.id FROM public.roles r, public.privileges p WHERE r.id IN ($1,$2) AND p.code='PROCESS_LAUNCH'")
        .bind(owner.1).bind(other.1).execute(&pool).await.unwrap();
    let agent:i32=sqlx::query_scalar("WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
        INSERT INTO public.agents(code,user_id,title_id,first_name,last_name) SELECT $1,$2,id,'Synthetic','Process' FROM title RETURNING id")
        .bind(&code).bind(owner.0).fetch_one(&pool).await.unwrap();
    let (_, graph) = Plan::compile_with_files(XML, run).expect("native File plan");
    let snapshot = json!({"version":1,"workflow_id":code,"process_label":"Fixture","service_code":"galaris","start_event_id":"Start",
        "participant_agents":[agent],"actor_assignments":{"reviewer":agent},"definition":{"graph":graph,"xml":XML,"revision":1},"input":{},"files":[]});
    sqlx::query("WITH config AS (INSERT INTO public.share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id),
        definition AS (INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,bpmn_xml,share_id,share_kind)
        SELECT $1,s.id,$2,'Fixture',$2,$3,config.id,'process' FROM config,public.services s WHERE s.code='galaris' RETURNING id)
        INSERT INTO public.process_runs(id,process_id,launcher_agent_id,requester_user_id,engine_code,correlation_id,callback_token,launch_snapshot,status,input,data,engine_metadata)
        SELECT $4,id,$1,$5,'galaris',$2,'synthetic',$6,'waiting','{}','{}',$7 FROM definition")
        .bind(agent).bind(&code).bind(XML).bind(run).bind(owner.0).bind(snapshot)
        .bind(json!({"input_preparation":{"status":"collecting","issues":{},"names":["amount","notes","report"]}})).execute(&pool).await.unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/processes/internal/runs/{run}/inputs",
        listener.local_addr().unwrap()
    );
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let app = Router::new()
        .route(
            "/api/processes/internal/runs/{id}/inputs",
            patch(contribute),
        )
        .merge(upload::routes(Some(root.0.clone())))
        .with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap();
    let token_owner = token(&owner, &key);
    let denied = token(&other, &key);
    let send = |data: Value| {
        client
            .patch(&url)
            .bearer_auth(&token_owner)
            .json(&data)
            .send()
    };
    let file = |actor: &str, name: &str, revision: i32, mime: &str| {
        let form = Form::new().part(
            "upload",
            Part::text("Synthetic report")
                .file_name("report.txt")
                .mime_str(mime)
                .unwrap(),
        );
        client
            .post(format!("{url}/{name}/file?expected_revision={revision}"))
            .bearer_auth(actor)
            .multipart(form)
            .send()
    };
    assert_eq!(
        file(&denied, "report", 1, "text/plain")
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        file(&token_owner, "amount", 1, "text/plain")
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        file(&token_owner, "report", 1, "application/pdf")
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(json!({"expected_revision":1,"start":true}))
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let notes = "a".repeat(2_000_001);
    let amount = send(json!({"expected_revision":1,"values":{"amount":7,"notes":notes}}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(amount["revision"], 2);
    assert_eq!(amount["data"]["amount"], json!({"type":"int","value":7}));
    assert_eq!(
        file(&token_owner, "report", 1, "text/plain")
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let uploaded = file(&token_owner, "report", 2, "text/plain")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(uploaded["revision"], 3);
    assert_eq!(uploaded["data"]["notes"]["value"], notes);
    let file_id: Uuid =
        sqlx::query_scalar("SELECT file_id FROM public.process_run_files WHERE run_id=$1")
            .bind(run)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        uploaded["data"]["report"]["value"],
        format!("galaris://processes/runs/{run}/attachments/{file_id}")
    );
    assert_eq!(
        fs::read(root.0.join(storage::file_key(file_id))).unwrap(),
        b"Synthetic report"
    );
    let start = json!({"expected_revision":3,"start":true});
    let (a, b) = tokio::join!(send(start.clone()), send(start));
    for response in [a, b] {
        let released = response
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(released["status"], "queued");
        assert_eq!(released["revision"], 3);
    }
    assert_eq!(
        send(json!({"expected_revision":3,"start":true,"values":{"amount":8}}))
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let (jobs,files,origin):(i64,i64,Value)=sqlx::query_as("SELECT (SELECT count(*) FROM public.process_start_jobs WHERE run_id=$1),
        (SELECT count(*) FROM public.process_run_files WHERE run_id=$1), input_provenance FROM public.process_runs WHERE id=$1")
        .bind(run).fetch_one(&pool).await.unwrap();
    assert_eq!((jobs, files), (1, 1));
    assert_eq!(origin["report"]["actor_user_id"], owner.0);
    let mut db = pool.begin().await.unwrap();
    assert!(
        verify_resources(&mut db, run, agent, graph["variables"].as_array().unwrap(), uploaded["data"].as_object().unwrap())
            .await
            .unwrap()
    );
    // The URI alone is not a grant. A typed document can be passed
    // through the plan while both principals have read access.
    let doc=Uuid::new_v4();
    sqlx::query("WITH access AS (
        INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $3,id FROM privileges WHERE code='DOCUMENT_ACCESS' ON CONFLICT DO NOTHING
    ), share AS (
        INSERT INTO share_configs(id,resource_kind) VALUES ($1,'document') RETURNING id
    )
    INSERT INTO documents(id,share_id,share_kind,title,provider_code,resource_id,content_hash,owner_user_id,content)
    SELECT id,id,'document','Synthetic Process result','native',id::text,'synthetic',$2,
        '<p>Committed value</p>' FROM share")
        .bind(doc).bind(owner.0).bind(owner.1).execute(&mut *db).await.unwrap();
    let mut field=json!({"name":"doc","type":"Document","document_format":"text"});
    let selected=json!({"doc":{"type":"Document","value":format!("document://{doc}")}});
    let values=selected.as_object().unwrap();
    let grant=Uuid::new_v4();
    sqlx::query("INSERT INTO share_grants(id,share_id,agent_id,can_write) VALUES($1,$2,$3,false)")
        .bind(grant).bind(doc).bind(agent).execute(&mut *db).await.unwrap();
    assert!(verify_resources(&mut db,run,agent,&[field.clone()],values).await.unwrap());
    field["document_format"]=json!("process");
    assert!(!verify_resources(&mut db,run,agent,&[field.clone()],values).await.unwrap());
    field["document_format"]=json!("text");
    sqlx::query("DELETE FROM share_grants WHERE id=$1").bind(grant).execute(&mut *db).await.unwrap();
    assert!(!verify_resources(&mut db,run,agent,&[field],values).await.unwrap());
    sqlx::query("UPDATE public.process_run_files SET deleted_at=clock_timestamp() WHERE run_id=$1")
        .bind(run)
        .execute(&mut *db)
        .await
        .unwrap();
    assert!(
        !verify_resources(&mut db, run, agent, graph["variables"].as_array().unwrap(), uploaded["data"].as_object().unwrap())
            .await
            .unwrap()
    );
    db.commit().await.unwrap();
    assert!(
        crate::app::process::scheduled_worker::step_selected(&pool, None, Some(run))
            .await
            .unwrap()
    );
    let failed: (String, String) =
        sqlx::query_as("SELECT status,error_code FROM public.process_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        failed,
        ("error".into(), "process_attachment_unavailable".into())
    );
    server.abort();
}
