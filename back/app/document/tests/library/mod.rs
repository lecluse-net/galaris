use std::time::Duration;

use serde_json::json;
use sqlx::{PgConnection, PgPool};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::document::agent_library::tests::{agent, document, user};

async fn folder(db: &mut PgConnection, owner: i32, name: &str, parent: Option<Uuid>) -> Uuid {
    sqlx::query_scalar(
        "WITH config AS (
           INSERT INTO public.share_configs(id,resource_kind)
           VALUES(gen_random_uuid(),'document') RETURNING id
         )
         INSERT INTO public.document_tags(id,user_id,name,parent_id,share_id,share_kind)
         SELECT gen_random_uuid(),$1,$2,$3,id,'document' FROM config RETURNING id",
    )
    .bind(owner)
    .bind(name)
    .bind(parent)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn reply(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, expected, "{text}");
    serde_json::from_str(&text).unwrap()
}

fn ids(page: &Value) -> Vec<Uuid> {
    page["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| Uuid::parse_str(row["item"]["id"].as_str().unwrap()).unwrap())
        .collect()
}

async fn check_native_formats(
    client: &reqwest::Client,
    api: &str,
    reader: &str,
    editor: &str,
    admin: &str,
    unrelated: &str,
) {
    let formats = || client.get(format!("{api}/formats"));
    let imports = || client.get(format!("{api}/import-formats"));
    for request in [formats(), imports()] {
        reply(request, StatusCode::UNAUTHORIZED).await;
    }
    reply(formats().bearer_auth(unrelated), StatusCode::FORBIDDEN).await;
    for token in [reader, admin, unrelated] {
        reply(imports().bearer_auth(token), StatusCode::FORBIDDEN).await;
    }
    let catalogue = reply(formats().bearer_auth(reader), StatusCode::OK).await;
    for token in [editor, admin] {
        assert_eq!(reply(formats().bearer_auth(token), StatusCode::OK).await, catalogue);
    }
    let supported = reply(imports().bearer_auth(editor), StatusCode::OK).await;
    let extensions = supported["extensions"].as_array().unwrap();
    let media_types = supported["media_types"].as_array().unwrap();
    for entries in [extensions, media_types] {
        assert!(entries.windows(2).all(|pair| pair[0].as_str().unwrap() < pair[1].as_str().unwrap()));
    }
    for extension in [".pdf", ".docx", ".odt", ".xls", ".epub", ".webp", ".markdown", ".xmind"] {
        assert!(extensions.contains(&json!(extension)));
    }
    assert!(!extensions.contains(&json!(".zip")));
    for alias in ["text/x-markdown", "application/rtf", "application/x-freeplane", "text/x-opml"] {
        assert!(media_types.contains(&json!(alias)));
    }
    for (code, mime, pdf, thumbnail) in [
        ("text", "text/html", "native", "native"),
        ("data", "application/json", "fallback", "fallback"),
        ("mindmap", "application/vnd.galaris.mindmap+json", "native", "fallback"),
    ] {
        let format = catalogue.as_array().unwrap().iter().find(|f| f["code"] == code).unwrap();
        assert_eq!(format["provider"], "galaris");
        assert_eq!(format["storage_kind"], "text");
        assert_eq!(format["media_type"], mime);
        assert_eq!(format["capabilities"]["editor"], "native");
        assert_eq!(format["capabilities"]["pdf"], pdf);
        assert_eq!(format["capabilities"]["thumbnail"], thumbnail);
        assert_eq!(format["capability_complete"], true);
        assert_eq!(format["qualification"], "not_run");
        assert!(format.get("plugin_editor").is_none());
        assert!(media_types.contains(&format["media_type"]));
        for extension in format["import_extensions"].as_array().unwrap() {
            assert!(extensions.contains(extension));
        }
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_document_library_http_pages_metadata_and_rechecks_live_grants() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let mut tx = pool.begin().await.unwrap();
    let (reader, token) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let (_, admin) = user(&mut tx, &["DOCUMENT_ADMIN"]).await;
    let (another_user, no_access) = user(&mut tx, &["AGENT_MANAGE_ALL"]).await;
    let managed = agent(&mut tx, reader, "Synthetic Reader Agent", false).await;
    let other_agent = agent(&mut tx, another_user, "Synthetic Other Owner", true).await;
    let (parent, _) = document(&mut tx, Some(reader), None, "text", &["Parent keyword"]).await;
    let (child, share) =
        document(&mut tx, None, Some(other_agent), "data", &["Visible Data"]).await;
    let (grandchild, _) = document(&mut tx, Some(reader), None, "text", &[]).await;
    let (private, _) = document(
        &mut tx,
        None,
        Some(other_agent),
        "text",
        &["private fixture keyword"],
    )
    .await;
    let (root, _) = document(&mut tx, Some(reader), None, "text", &["Root document"]).await;
    let (from_child_folder, _) =
        document(&mut tx, Some(reader), None, "text", &["Child folder"]).await;
    let tag = folder(&mut tx, reader, "Fixture folder", None).await;
    let nested_tag = folder(&mut tx, reader, "Fixture child folder", Some(tag)).await;
    let foreign_tag = folder(&mut tx, another_user, "Fixture foreign folder", None).await;
    let topic: Uuid = sqlx::query_scalar(
        "INSERT INTO public.topics(id,title)
         VALUES(gen_random_uuid(),'Synthetic library topic') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.documents SET title=CASE WHEN id=$1 THEN 'A parent'
            WHEN id=$2 THEN 'B child' ELSE 'C grandchild' END,
          created_at=CASE WHEN id=$1 THEN '2024-01-01'::timestamptz WHEN id=$2
            THEN '2024-01-02'::timestamptz ELSE '2024-01-03'::timestamptz END,
          topic_id=CASE WHEN id=$2 THEN $4 END,
          search_text=CASE WHEN id=$2 THEN 'needle from indexed text' ELSE '' END
         WHERE id=ANY(ARRAY[$1::uuid,$2::uuid,$3::uuid])",
    )
    .bind(parent)
    .bind(child)
    .bind(grandchild)
    .bind(topic)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.document_tag_assignments(id,tag_id,document_id,position)
         VALUES(gen_random_uuid(),$1,$3,11),(gen_random_uuid(),$2,$4,12)",
    )
    .bind(tag)
    .bind(nested_tag)
    .bind(parent)
    .bind(from_child_folder)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.document_nesting(id,user_id,parent_document_id,document_id,position)
         VALUES(gen_random_uuid(),$1,$2,$3,15),(gen_random_uuid(),$1,$3,$4,16)",
    )
    .bind(reader)
    .bind(parent)
    .bind(child)
    .bind(grandchild)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.document_list_positions(id,user_id,document_id,position,at_root)
         VALUES(gen_random_uuid(),$1,$2,3,true)",
    )
    .bind(reader)
    .bind(root)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
         VALUES(gen_random_uuid(),$1,$2,true)",
    )
    .bind(share)
    .bind(managed)
    .execute(&mut *tx)
    .await
    .unwrap();

    // Generate many small resources before HTTP, not 505 editor requests.
    let marker = format!("fixturelibrary{}", Uuid::new_v4().simple());
    sqlx::query(
        "WITH ids AS MATERIALIZED (
             SELECT n,gen_random_uuid() AS id,gen_random_uuid() AS share_id FROM generate_series(1,505) n
         ), configs AS (
             INSERT INTO public.share_configs(id,resource_kind) SELECT share_id,'document' FROM ids RETURNING id
         )
         INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,
             resource_id,content_hash,media_type,content)
         SELECT i.id,c.id,'document',$1 || ' ' || lpad(i.n::text,3,'0'),$2,'native',
             i.id::text,repeat('0',64),'text/html','never load our synthetic body'
         FROM ids i JOIN configs c ON c.id=i.share_id",
    ).bind(&marker).bind(reader).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/documents/library",
        listener.local_addr().unwrap()
    );
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let app = crate::app::document::routes().with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    // The folder picker selects one principal. An Agent may discover
    // an ancestor via its nested Data document, but cannot read siblings.
    let collections = url.replace("/library", "/folder-collections");
    let folder_page = |path: &str| client.get(format!("{collections}{path}")).bearer_auth(&token);
    reply(client.get(&collections), StatusCode::UNAUTHORIZED).await;
    reply(client.get(&collections).bearer_auth(&no_access), StatusCode::FORBIDDEN).await;
    reply(folder_page("?limit=0"), StatusCode::UNPROCESSABLE_ENTITY).await;
    reply(folder_page("?limit=501"), StatusCode::OK).await;
    reply(folder_page(&format!("/{foreign_tag}")), StatusCode::NOT_FOUND).await;
    reply(folder_page(&format!("?agent_id={other_agent}")), StatusCode::NOT_FOUND).await;
    let folders = reply(folder_page("?query=Fixture&limit=1"), StatusCode::OK).await;
    assert_eq!(folders["entries"].as_array().unwrap().len(), 1);
    assert_eq!(folders["next_cursor"], "1");
    assert_eq!(folders["folder"]["uri"], "document://folders/");
    let metadata = reply(folder_page(&format!("/{tag}?metadata_only=true")), StatusCode::OK).await;
    assert_eq!(metadata["total"], 0);
    assert!(metadata.get("next_cursor").is_none());
    let own_page = reply(folder_page(&format!("/{tag}")), StatusCode::OK).await;
    assert_eq!(own_page["total"], 4, "{own_page}");
    assert_eq!(own_page["entries"][0]["uri"], format!("document://folders/{nested_tag}/"));
    let branch = format!("/{tag}?agent_id={managed}");
    let by_agent = reply(folder_page(&branch), StatusCode::OK).await;
    assert_eq!(by_agent["total"], 1, "{by_agent}");
    assert_eq!(by_agent["entries"][0]["uri"], format!("document://{child}"));
    let unauthenticated = |body: Value| {
        client
            .post(&url)
            .header("content-type", "application/json")
            .body(body.to_string())
    };
    let browse = |body: Value| unauthenticated(body).bearer_auth(&token);
    reply(unauthenticated(json!({})), StatusCode::UNAUTHORIZED).await;
    reply(
        unauthenticated(json!({})).bearer_auth(&no_access),
        StatusCode::FORBIDDEN,
    )
    .await;
    for bad in [
        json!({"limit":0}),
        json!({"offset":-1}),
        json!({"owner":1}),
        json!({"tag_id":tag,"parent_document_id":parent}),
        json!({"created_from":"2024-01-01T00:00:00"}),
        json!({"include_tree_ranges":true,"tree_range_size":0}),
    ] {
        reply(browse(bad), StatusCode::UNPROCESSABLE_ENTITY).await;
    }

    let large = reply(
        browse(json!({"query":marker,"limit":501,"include_tree_ranges":true,"tree_range_size":99})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(ids(&large).len(), 501);
    assert_eq!(large["has_more"], true);
    let first = reply(
        browse(json!({"query":format!(" {marker} "),"include_tree_ranges":true})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(first["query"], marker);
    assert_eq!(first["total"], 505);
    assert_eq!(ids(&first).len(), 50);
    assert_eq!(first["has_more"], true);
    assert_eq!(
        first["entries"][0]["item"]["title"],
        format!("{marker} 001")
    );
    assert!(first["entries"][0]["item"].get("payload").is_none());
    assert!(!first.to_string().contains("never load our synthetic body"));
    assert_eq!(first["tree_ranges"].as_array().unwrap().len(), 6);
    assert_eq!(
        first["tree_ranges"][0],
        json!({
            "offset":0,"size":100,"first_title":format!("{marker} 001"),"last_title":format!("{marker} 100")
        })
    );
    let last = reply(
        browse(json!({
            "query":marker,"offset":5,"limit":500,"sort_desc":true,"include_keywords":false,
        })),
        StatusCode::OK,
    )
    .await;
    assert_eq!(ids(&last).len(), 500);
    assert_eq!(last["entries"][0]["item"]["title"], format!("{marker} 500"));
    assert_eq!(
        last["entries"][499]["item"]["title"],
        format!("{marker} 001")
    );
    assert_eq!(last["has_more"], false);
    assert_eq!(last["keywords"], json!([]));
    let empty = reply(browse(json!({"query":marker,"offset":505})), StatusCode::OK).await;
    assert!(ids(&empty).is_empty());
    assert_eq!(empty["total"], 505);

    let tagged = reply(
        browse(json!({"tag_id":tag,"include_descendants":false,"sort_by":"position"})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(ids(&tagged), [parent]);
    assert_eq!(tagged["entries"][0]["position"], 11);
    assert_eq!(tagged["entries"][0]["tags"][0]["id"], tag.to_string());
    assert_eq!(tagged["entries"][0]["children_count"], 1);
    let deep = reply(
        browse(json!({"tag_id":tag,"document_ids":[parent,child,grandchild,from_child_folder]})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(ids(&deep), [parent, child, grandchild, from_child_folder]);
    let nested = reply(
        browse(json!({"parent_document_id":parent,"include_descendants":false})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(ids(&nested), [child]);
    assert_eq!(
        nested["entries"][0]["parent_document_id"],
        parent.to_string()
    );
    assert_eq!(nested["entries"][0]["position"], 15);
    assert_eq!(
        nested["entries"][0]["user_access"],
        json!({"can_read":false,"can_write":false})
    );
    assert_eq!(nested["entries"][0]["agent_ids"], json!([managed]));
    assert_eq!(nested["entries"][0]["writable_agent_ids"], json!([managed]));
    reply(browse(json!({"tag_id":foreign_tag})), StatusCode::NOT_FOUND).await;
    reply(
        browse(json!({"parent_document_id":private})),
        StatusCode::NOT_FOUND,
    )
    .await;
    let roots = reply(browse(json!({"classification":"root"})), StatusCode::OK).await;
    assert_eq!(ids(&roots), [root]);

    let criteria = reply(browse(json!({
        "query":"needle","keyword":"Visible Data","document_format":"data",
        "topic_id":topic,"topic_classification":"classified","agent_classification":"classified",
        "owner_kind":"agent","owner":other_agent,"include_owners":true,
        "created_from":"2024-01-02T00:00:00Z","created_until":"2024-01-03T00:00:00Z",
        "updated_from":"2024-01-02T00:00:00Z","updated_until":"2024-01-03T00:00:00Z",
    })),StatusCode::OK).await;
    assert_eq!(ids(&criteria), [child]);
    assert_eq!(
        criteria["entries"][0]["item"]["primary_url"],
        format!("data://{child}")
    );
    assert!(
        criteria["owners"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == other_agent && entry["kind"] == "agent")
    );
    assert!(
        criteria["keywords"]
            .as_array()
            .unwrap()
            .contains(&json!("Parent keyword"))
    );
    assert!(!criteria.to_string().contains("private fixture keyword"));

    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1 AND agent_id=$2")
        .bind(share)
        .bind(managed)
        .execute(&pool)
        .await
        .unwrap();
    let revoked = reply(
        browse(json!({
            "document_ids":[child,private],"include_owners":true,"include_keywords":true,
        })),
        StatusCode::OK,
    )
    .await;
    assert!(ids(&revoked).is_empty());
    assert_eq!(revoked["total"], 0);
    assert!(!revoked.to_string().contains("Visible Data"));
    assert!(!revoked.to_string().contains("Synthetic Other Owner"));
    let tree_after = reply(browse(json!({"tag_id":tag})), StatusCode::OK).await;
    assert_eq!(ids(&tree_after), [parent, from_child_folder]);
    reply(folder_page(&branch), StatusCode::NOT_FOUND).await;
    assert_eq!(tree_after["entries"][0]["children_count"], 0);
    // A reference changes only metadata. It grants no access to the
    // target and remains detachable after the target grant is revoked.
    let mut tx = pool.begin().await.unwrap();
    let (writer, editor) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let (carrier, carrier_share) = document(&mut tx, Some(writer), None, "text", &[]).await;
    let (target, target_share) = document(&mut tx, None, Some(other_agent), "data", &[]).await;
    sqlx::query("INSERT INTO share_grants(id,share_id,user_id,can_write)
                 VALUES(gen_random_uuid(),$1,$3,false),(gen_random_uuid(),$2,$4,false)")
        .bind(carrier_share).bind(target_share).bind(reader).bind(writer)
        .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let references = url.replace("/library", &format!("/{carrier}/dataset-attachments"));
    let attach = |token: &str, data: Uuid, version: i32| {
        client.put(&references).bearer_auth(token)
            .header("content-type", "application/json")
            .body(json!({"dataset_id":data,"expected_lock_version":version}).to_string())
    };
    reply(attach(&token, target, 1), StatusCode::FORBIDDEN).await;
    reply(attach(&editor, child, 1), StatusCode::NOT_FOUND).await;
    let attached = reply(attach(&editor, target, 1), StatusCode::OK).await;
    assert_eq!(attached["lock_version"], 2);
    assert_eq!(attached["items"][0]["available"], true);
    assert_eq!(attached, reply(attach(&editor, target, 1), StatusCode::OK).await);
    let unavailable = json!({"lock_version":2,"items":[
        {"uri":format!("data://{target}"),"available":false,"title":null}
    ]});
    assert_eq!(reply(client.get(&references).bearer_auth(&token), StatusCode::OK).await, unavailable);
    sqlx::query("DELETE FROM share_grants WHERE share_id=$1")
        .bind(target_share).execute(&pool).await.unwrap();
    assert_eq!(reply(client.get(&references).bearer_auth(&editor), StatusCode::OK).await, unavailable);
    let detach = |version| client.delete(format!("{references}/{target}?expected_lock_version={version}")).bearer_auth(&editor);
    reply(detach(1), StatusCode::CONFLICT).await;
    let detached = reply(detach(2), StatusCode::OK).await;
    assert_eq!(detached, json!({"lock_version":3,"items":[]}));
    assert_eq!(detached, reply(detach(2), StatusCode::OK).await);
    let durable: (i32,i64) = sqlx::query_as(
        "SELECT revision,(SELECT count(*) FROM memory_automation_jobs
          WHERE kind='document_projection' AND payload->>'identity'=d.id::text)
         FROM documents d WHERE id=$1"
    ).bind(carrier).fetch_one(&pool).await.unwrap();
    assert_eq!(durable, (1,4));

    let run = Uuid::new_v4();
    let code = format!("Fixture_{run}");
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:synthetic">
         <process id="Fixture"><startEvent id="start"/><endEvent id="end"/>
         <sequenceFlow id="path" sourceRef="start" targetRef="end"/></process></definitions>"#;
    sqlx::query(
        "WITH service AS (
             INSERT INTO services(code,label,description,connection_schema) VALUES($1,'Synthetic','','{}') RETURNING id
         ), sharing AS (
             INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id
         ), definition AS (
             INSERT INTO process_definitions(owner_user_id,service_id,engine_process_id,label,code,share_id,share_kind,bpmn_xml)
             SELECT $2,service.id,$1,'Synthetic Process',$1,sharing.id,'process',$3 FROM sharing,service RETURNING id
         )
         INSERT INTO process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,launch_snapshot)
         SELECT $4,id,$5,'galaris',$1,'synthetic',jsonb_build_object('process_label','Run','definition',jsonb_build_object('graph','{}'::jsonb)) FROM definition"
    ).bind(&code).bind(writer).bind(xml).bind(run).bind(other_agent).execute(&pool).await.unwrap();
    let processes = url.replace("/library", &format!("/{carrier}/process-attachments"));
    let attach_process = |uri: String, version: i32| {
        client.put(&processes).bearer_auth(&editor)
            .header("content-type","application/json")
            .body(json!({"uri":uri,"expected_lock_version":version}).to_string())
    };
    let linked = reply(attach_process(format!("galaris://process/{code}"), 3), StatusCode::OK).await;
    assert_eq!(linked["items"][0]["uri"], format!("galaris://processes/{code}"));
    assert_eq!(reply(attach_process(format!("galaris://processes/{code}"), 3), StatusCode::OK).await, linked);
    let with_run = reply(attach_process(format!("galaris://processes/runs/{run}"), 4), StatusCode::OK).await;
    assert_eq!(with_run["items"][1]["kind"], "process_run");
    assert_eq!(with_run["items"][1]["title"], "Run");
    let hidden = reply(client.get(&processes).bearer_auth(&token), StatusCode::OK).await;
    assert!(hidden["items"].as_array().unwrap().iter().all(|v| v["title"].is_null() && v["available"] == false));
    // The explicit owner contract does not confer administrator fallback.
    let mut tx = pool.begin().await.unwrap();
    let owner = agent(&mut tx, writer, "Owner", false).await;
    let collaborator = agent(&mut tx, writer, "Collaborator", false).await;
    let (shared, _) = document(&mut tx, None, Some(owner), "text", &[]).await;
    tx.commit().await.unwrap();
    let grant = |selected: i32, target: i32| url.replace("/library",
        &format!("/{shared}/grants/{target}?owner_agent_id={selected}"));
    let set = |selected: i32, target: i32| client.put(grant(selected, target)).bearer_auth(&editor)
        .header("content-type","application/json").body(r#"{"can_write":true}"#);
    reply(set(owner, owner), StatusCode::CONFLICT).await;
    reply(set(owner, other_agent), StatusCode::NOT_FOUND).await;
    reply(set(collaborator, owner), StatusCode::FORBIDDEN).await;
    let granted = reply(set(owner, collaborator), StatusCode::OK).await;
    assert_eq!(granted["grants"],json!([{"agent_id":collaborator,"can_write":true}]));
    assert_eq!(granted["revision"], 1);
    let revoke = || client.delete(grant(owner,collaborator)).bearer_auth(&editor);
    let revoked = reply(revoke(), StatusCode::OK).await;
    assert_eq!(revoked["grants"],json!([]));
    assert_eq!(revoked["lock_version"], 3);
    assert_eq!(reply(revoke(), StatusCode::OK).await["lock_version"], 3);
    sqlx::query(
        "INSERT INTO document_revisions(id,document_id,revision,provider_code,resource_id,content_hash,
          content_type,media_type,title,content,document_content_version)
         VALUES(gen_random_uuid(),$1,1,'native','synthetic','old','text','text/html','Synthetic',
                '<p>Previous text</p>',true)"
    ).bind(shared).execute(&pool).await.unwrap();
    sqlx::query("UPDATE documents SET revision=2 WHERE id=$1")
        .bind(shared).execute(&pool).await.unwrap();
    let history = url.replace("/library",&format!("/{shared}/content-revisions"));
    let revisions = reply(client.get(&history).bearer_auth(&editor), StatusCode::OK).await;
    assert_eq!(revisions["items"][0].get("work_id"),Some(&Value::Null));
    let previous = reply(client.get(format!("{history}/1")).bearer_auth(&editor), StatusCode::OK).await;
    assert_eq!(previous["created_at"],revisions["items"][0]["created_at"]);
    assert_eq!(previous["content"],"<p>Previous text</p>");
    assert_eq!(previous.get("work_id"),Some(&Value::Null));
    let folders = url.replace("/library",&format!("/folders?agent_id={owner}&details="));
    let by_name = reply(client.get(format!("{folders}true")).bearer_auth(&editor),StatusCode::OK).await;
    assert_eq!(by_name,reply(client.get(format!("{folders}1")).bearer_auth(&editor),StatusCode::OK).await);
    reply(client.get(url.replace("/library",&format!("/{shared}?agent_id={owner}")))
        .bearer_auth(&token), StatusCode::FORBIDDEN).await;
    let diff = |version| client.get(url.replace("/library",
        &format!("/{shared}/content-revisions/{version}/diff")));
    reply(diff(1).bearer_auth(&token), StatusCode::FORBIDDEN).await;
    reply(diff(8).bearer_auth(&editor), StatusCode::NOT_FOUND).await;
    let compared = reply(diff(1).bearer_auth(&editor), StatusCode::OK).await;
    assert_eq!(compared["structure_changed"],true);
    assert_eq!(compared["current_revision"],2);
    assert_eq!(compared["previous_html"],"<p>Previous text</p>");
    assert_eq!(compared["hunks"][0]["lines"][0]["text"],"Previous text");
    // A readable host is neither consent nor a grant on the Data document.
    use sha2::{Digest, Sha256};
    let mut tx = pool.begin().await.unwrap();
    let (data, _) = document(&mut tx, Some(writer), None, "data", &[]).await;
    let missing = Uuid::new_v4();
    let html = format!(r#"<form data-dataset="data://{data}"></form>
        <div data-dataset="data://{missing}" data-dataset-alias="missing"></div>
        <div data-dataset="document://{data}" data-dataset-alias="mirror"></div>"#);
    sqlx::query("UPDATE documents SET content=$2, content_hash=$3 WHERE id=$1")
        .bind(carrier).bind(&html).bind(hex::encode(Sha256::digest(&html)))
        .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let permissions = url.replace("/library", &format!("/{carrier}/app-permissions"));
    let app = url.replace("/library", &format!("/{carrier}/apps/document-html/datasets/entries"));
    // The internal picker sees legacy references first, validates the whole
    // requested batch and never copies a source's rights onto its carrier.
    let internal = url.replace("/library", &format!("/{carrier}/internal-attachments"));
    let inspect = |user: &str, agent: i32| {
        client.get(format!("{internal}?resource_agent_id={agent}")).bearer_auth(user)
    };
    let edit = |user: &str, uris: Value, version: i32, remove: bool| {
        client.put(&internal).bearer_auth(user)
            .header("content-type", "application/json")
            .body(json!({"uris":uris,"expected_lock_version":version,
                         "resource_agent_id":owner,"remove":remove}).to_string())
    };
    let uri = format!("data://{data}");
    reply(inspect(&editor, 0), StatusCode::UNPROCESSABLE_ENTITY).await;
    reply(inspect(&no_access, other_agent), StatusCode::FORBIDDEN).await;
    // The resource agent is selected independently from the carrier actor.
    // Out-of-scope requests must not disclose whether the carrier is readable.
    reply(
        client.get(format!("{internal}?resource_agent_id={other_agent}&agent_id={owner}"))
            .bearer_auth(&editor),
        StatusCode::NOT_FOUND,
    ).await;
    reply(
        client.get(format!("{internal}?resource_agent_id={owner}&agent_id={owner}"))
            .bearer_auth(&editor),
        StatusCode::FORBIDDEN,
    ).await;
    reply(
        client.get(url.replace("/library", &format!("/bad-id/internal-attachments?resource_agent_id={owner}")))
            .bearer_auth(&editor),
        StatusCode::UNPROCESSABLE_ENTITY,
    ).await;
    let legacy = reply(inspect(&editor, owner), StatusCode::OK).await;
    let version = legacy["lock_version"].as_i64().unwrap() as i32;
    assert_eq!(legacy["items"].as_array().unwrap().len(), 2);
    for (item, reference) in legacy["items"].as_array().unwrap().iter()
        .zip(with_run["items"].as_array().unwrap())
    {
        assert_eq!(item["uri"], reference["uri"]);
        assert_eq!(item["available"], true);
    }
    reply(inspect(&editor, other_agent), StatusCode::NOT_FOUND).await;
    reply(edit(&token, json!([uri]), version, false), StatusCode::FORBIDDEN).await;
    reply(edit(&editor, json!([uri, format!("data://{}",Uuid::new_v4())]), version, false),
          StatusCode::NOT_FOUND).await;
    assert_eq!(reply(inspect(&editor, owner), StatusCode::OK).await, legacy);
    let attached = reply(edit(&editor, json!([uri, uri]), version, false), StatusCode::OK).await;
    assert_eq!(attached["items"].as_array().unwrap().len(), 3);
    assert_eq!(attached["items"][0]["uri"], uri);
    assert_eq!(attached["items"][0]["available"], true);
    assert_eq!(attached["lock_version"], version + 1);
    let replay = reply(edit(&editor, json!([uri]), version, false), StatusCode::OK).await;
    assert_eq!(replay["lock_version"], version + 1);
    let concealed = reply(inspect(&token, managed), StatusCode::OK).await;
    assert_eq!(concealed["items"][0], json!({"uri":uri,"name":null,"available":false}));
    reply(edit(&editor, json!([uri]), version, true), StatusCode::CONFLICT).await;
    let unlinked = reply(edit(&editor, json!([uri]), version + 1, true), StatusCode::OK).await;
    assert_eq!(unlinked["items"], legacy["items"]);
    assert_eq!(unlinked["lock_version"], version + 2);
    // A reference to the same resource in a mixed selection changes once.
    // Removing a Process run leaves the linked definition intact.
    let resource = format!("document://{shared}");
    let run_uri = format!("galaris://processes/runs/{run}");
    let batch = json!([resource, resource, run_uri]);
    let added = reply(edit(&editor, batch.clone(), version + 2, false), StatusCode::OK).await;
    assert_eq!(added["items"].as_array().unwrap().len(), 3);
    assert_eq!(reply(edit(&editor, batch.clone(), version + 2, false), StatusCode::OK).await, added);
    let removed = reply(edit(&editor, batch.clone(), version + 3, true), StatusCode::OK).await;
    assert_eq!(removed["items"].as_array().unwrap().len(), 1);
    assert_eq!(removed["items"][0]["uri"], linked["items"][0]["uri"]);
    assert_eq!(reply(edit(&editor, batch, version + 3, true), StatusCode::OK).await, removed);
    let disconnect = || client.put(&processes).bearer_auth(&editor)
        .header("content-type","application/json")
        .body(json!({"uri":format!("galaris://process/{code}"), "remove":true,
                     "expected_lock_version":version+4}).to_string());
    let empty = reply(disconnect(), StatusCode::OK).await;
    assert_eq!(empty["items"], json!([]));
    assert_eq!(reply(disconnect(), StatusCode::OK).await, empty);
    // Unavailable prior runs must not prevent linking another authorized Process.
    let prior_runs: Vec<_> = (0..50)
        .map(|_| format!("galaris://processes/runs/{}", Uuid::new_v4()))
        .collect();
    sqlx::query("UPDATE documents SET metadata=jsonb_set(metadata,'{process_attachments}',$2) WHERE id=$1")
        .bind(carrier).bind(json!(prior_runs)).execute(&pool).await.unwrap();
    let current = empty["lock_version"].as_i64().unwrap() as i32;
    let extra = reply(attach_process(format!("galaris://process/{code}"), current), StatusCode::OK).await;
    let items = extra["items"].as_array().unwrap();
    assert_eq!(items.len(), 51);
    for (item, uri) in items.iter().zip(&prior_runs) {
        assert_eq!(item, &json!({"uri":uri,"title":null,"available":false}));
    }
    assert_eq!(items[50], linked["items"][0]);
    assert_eq!(reply(client.get(&processes).bearer_auth(&editor), StatusCode::OK).await, extra);
    // Old manifests can repeat URIs within and across families. The picker
    // deduplicates them without preventing a legitimate new reference.
    let stale = format!("data://{}", Uuid::new_v4());
    let old_manifest = json!({
        "dataset_attachments":vec![stale.clone(); 50],
        "resource_attachments":[stale],
        "topic_assignment":{"source":"synthetic"}
    });
    sqlx::query("UPDATE documents SET metadata=$2 WHERE id=$1")
        .bind(shared).bind(&old_manifest).execute(&pool).await.unwrap();
    let old_url = internal.replace(&carrier.to_string(), &shared.to_string());
    let read_old = || client
        .get(format!("{old_url}?resource_agent_id={owner}&agent_id={owner}"))
        .bearer_auth(&editor);
    let old = reply(read_old(), StatusCode::OK).await;
    assert_eq!(old["items"], json!([{"uri":stale,"name":null,"available":false}]));
    let write_old = |target: &str, remove: bool, current: &Value| client
        .put(format!("{old_url}?actor_agent_id={owner}"))
        .bearer_auth(&editor)
        .header("content-type","application/json")
        .body(json!({"resource_agent_id":owner,"expected_lock_version":current["lock_version"],
                     "uris":[target],"remove":remove}).to_string());
    let extended = reply(write_old(&uri, false, &old), StatusCode::OK).await;
    assert_eq!(extended["items"].as_array().unwrap().len(), 2);
    reply(write_old(&stale, true, &old), StatusCode::CONFLICT).await;
    assert_eq!(reply(read_old(), StatusCode::OK).await, extended);
    let removed = reply(write_old(&uri, true, &extended), StatusCode::OK).await;
    let cleared = reply(write_old(&stale, true, &removed), StatusCode::OK).await;
    assert_eq!(cleared["items"], json!([]));
    assert_eq!(reply(read_old(), StatusCode::OK).await, cleared);
    let metadata: Value = sqlx::query_scalar("SELECT metadata FROM documents WHERE id=$1")
        .bind(shared).fetch_one(&pool).await.unwrap();
    assert_eq!(metadata["topic_assignment"], old_manifest["topic_assignment"]);
    assert_eq!(metadata["dataset_attachments"], json!([]));
    assert_eq!(metadata["resource_attachments"], json!([]));
    let consent = |jwt: &str, access: Value| client.put(format!("{permissions}/document-html/entries"))
        .bearer_auth(jwt).header("content-type","application/json")
        .body(json!({"document_revision":1,"access":access}).to_string());
    let application = |input: Value| client.post(&app).bearer_auth(&editor)
        .header("content-type","application/json").body(input.to_string());
    let pending = reply(client.get(&permissions).bearer_auth(&token), StatusCode::OK).await;
    assert_eq!(pending["grants"][0]["dataset_id"], data.to_string());
    assert!(pending["grants"][0]["dataset_title"].is_null());
    reply(consent(&token, json!("write")), StatusCode::FORBIDDEN).await;
    reply(consent(&token, json!("read")), StatusCode::NOT_FOUND).await;
    let read = json!({"document_revision":1});
    let blocked = reply(application(read.clone()), StatusCode::FORBIDDEN).await;
    assert_eq!(blocked["detail"]["code"], "permission_required");
    let granted = reply(consent(&editor, json!("read")), StatusCode::OK).await;
    // A missing binding must not shift later declarations or duplicate an
    // existing consent onto a second alias of the same Data document.
    let bindings = granted["grants"].as_array().unwrap();
    assert_eq!(bindings.len(), 3);
    assert_eq!(bindings[0]["access"], "read");
    assert!(bindings[0]["dataset_title"].is_string());
    assert_eq!(bindings[1]["alias"], "missing");
    assert!(bindings[1]["dataset_title"].is_null());
    assert_eq!(bindings[2]["alias"], "mirror");
    assert_eq!(bindings[2]["dataset_title"], bindings[0]["dataset_title"]);
    assert!(bindings[2]["access"].is_null());
    assert_eq!(reply(consent(&editor, json!("read")), StatusCode::OK).await, granted);
    assert_eq!(reply(application(read.clone()),StatusCode::OK).await, json!({"revision":1,"data":{}}));
    let replace = json!({"document_revision":1,"operation":"replace","expected_revision":1,"value":[]});
    reply(application(replace.clone()), StatusCode::FORBIDDEN).await;
    reply(consent(&editor, json!("write")), StatusCode::OK).await;
    reply(application(replace.clone()), StatusCode::OK).await;
    reply(application(replace), StatusCode::CONFLICT).await;
    let append = json!({"document_revision":1,"operation":"append","expected_revision":2,"value":null});
    assert_eq!(reply(application(append),StatusCode::OK).await, json!({"revision":3,"data":[null]}));
    let revoked = reply(consent(&editor, Value::Null), StatusCode::OK).await;
    assert_eq!(reply(consent(&editor, Value::Null), StatusCode::OK).await, revoked);
    reply(application(read), StatusCode::FORBIDDEN).await;
    sqlx::query("UPDATE documents SET revision=2 WHERE id=$1")
        .bind(carrier).execute(&pool).await.unwrap();
    reply(consent(&editor, json!("write")), StatusCode::CONFLICT).await;
    // The full batch must validate before any lock or projection advances.
    let mut tx = pool.begin().await.unwrap();
    let (a,_) = document(&mut tx,Some(writer),None,"text",&["Straße"]).await;
    let (b,_) = document(&mut tx,Some(writer),None,"data",&["Straße"]).await;
    tx.commit().await.unwrap();
    let replace_words = |jwt:&str, v1:i32, v2:i32| client.post(format!("{url}/keywords"))
        .bearer_auth(jwt).header("content-type","application/json")
        .body(json!({"documents":[{"id":a,"expected_lock_version":v1},{"id":b,"expected_lock_version":v2}],
            "source_keywords":["STRASSE"],"keyword":"Replacement"}).to_string());
    reply(replace_words(&token,1,1),StatusCode::FORBIDDEN).await;
    reply(replace_words(&editor,1,2),StatusCode::CONFLICT).await;
    for version in [1,2] {
        let response = replace_words(&editor,version,version).send().await.unwrap();
        assert_eq!(response.status(),StatusCode::NO_CONTENT);
    }
    let changes: Vec<(i32,i32,Value,i64)> = sqlx::query_as(
        "SELECT revision,lock_version,keywords,(SELECT count(*) FROM memory_automation_jobs
            WHERE kind='document_projection' AND payload->>'identity'=d.id::text)
         FROM documents d WHERE id IN ($1,$2)"
    ).bind(a).bind(b).fetch_all(&pool).await.unwrap();
    assert_eq!(changes,vec![(1,2,json!(["Replacement"]),2);2]);
    let api = url.strip_suffix("/library").unwrap();
    check_native_formats(&client, api, &token, &editor, &admin, &no_access).await;
    // A personal folder is invisible to another account. Deleting its branch
    // must keep the original document and schedule a placement refresh.
    let created = reply(
        client.post(format!("{api}/tags")).bearer_auth(&editor)
            .header("content-type","application/json")
            .body(json!({"name":" Synthetic "}).to_string()),
        StatusCode::OK,
    ).await;
    assert_eq!(created["name"], "Synthetic");
    let tag = created["id"].as_str().unwrap();
    let remove_tag = |jwt:&str, query:&str|
        client.delete(format!("{api}/tags/{tag}{query}")).bearer_auth(jwt);
    reply(remove_tag(&token,"?confirmed=true"),StatusCode::NOT_FOUND).await;
    let moved = client.put(format!("{api}/{a}/tags/{tag}")).bearer_auth(&editor)
        .send().await.unwrap();
    assert_eq!(moved.status(),StatusCode::NO_CONTENT);
    let preview = reply(remove_tag(&editor,""),StatusCode::OK).await;
    assert_eq!(preview, json!({"deleted":false,"tag_count":1,"document_count":1}));
    let removed = reply(remove_tag(&editor,"?confirmed=1"),StatusCode::OK).await;
    assert_eq!(removed["deleted"], true);
    let preserved: (i32,i64) = sqlx::query_as(
        "SELECT revision,(SELECT count(*) FROM memory_automation_jobs
            WHERE kind='document_projection' AND payload->>'identity'=d.id::text)
         FROM documents d WHERE id=$1 AND deleted_at IS NULL"
    ).bind(a).fetch_one(&pool).await.unwrap();
    assert_eq!(preserved.0,1);
    assert!(preserved.1>2);
    server.abort();
}
