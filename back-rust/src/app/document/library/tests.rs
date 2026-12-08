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
    sqlx::query(
        "INSERT INTO public.share_effective_access(share_id,agent_id,can_write) VALUES($1,$2,true)",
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
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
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
        json!({"limit":501}),
        json!({"offset":-1}),
        json!({"owner":1}),
        json!({"tag_id":tag,"parent_document_id":parent}),
        json!({"created_from":"2024-01-01T00:00:00"}),
        json!({"include_tree_ranges":true,"tree_range_size":99}),
    ] {
        reply(browse(bad), StatusCode::UNPROCESSABLE_ENTITY).await;
    }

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
    assert_eq!(tree_after["entries"][0]["children_count"], 0);
    server.abort();
}
