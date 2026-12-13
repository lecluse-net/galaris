use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, types::Json as DbJson};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;

pub(in crate::app::document) async fn user(
    db: &mut PgConnection,
    privileges: &[&str],
) -> (i32, String) {
    let nonce = Uuid::new_v4().simple().to_string();
    let identity: i32 = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("branches-{nonce}@example.invalid"))
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("branches-{nonce}"))
        .fetch_one(&mut *db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(privileges)
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(identity)
        .bind(role)
        .execute(&mut *db)
        .await
        .unwrap();
    let token = format!("ut_synthetic_branches_{nonce}");
    sqlx::query(
        "INSERT INTO public.user_tokens(user_id,label,token_encrypted,token_hash,enabled)
         VALUES($1,'Document branches','synthetic',$2,true)",
    )
    .bind(identity)
    .bind(hex::encode(Sha256::digest(&token)))
    .execute(db)
    .await
    .unwrap();
    (identity, token)
}

pub(in crate::app::document) async fn agent(
    db: &mut PgConnection,
    manager: i32,
    name: &str,
    avatar: bool,
) -> i32 {
    sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
         INSERT INTO public.agents(user_id,title_id,code,first_name,last_name,avatar)
         SELECT $1,id,'doc-branch-' || gen_random_uuid(),$2,'',
                CASE WHEN $3 THEN decode('000102','hex') END FROM title RETURNING id",
    )
    .bind(manager)
    .bind(name)
    .bind(avatar)
    .fetch_one(db)
    .await
    .unwrap()
}

pub(in crate::app::document) async fn document(
    db: &mut PgConnection,
    human_owner: Option<i32>,
    agent_owner: Option<i32>,
    format: &str,
    keywords: &[&str],
) -> (Uuid, Uuid) {
    let id = Uuid::new_v4();
    let share = Uuid::new_v4();
    sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'document')")
        .bind(share)
        .execute(&mut *db)
        .await
        .unwrap();
    let (media, content) = match format {
        "data" | "dataset" => ("application/json", "{}"),
        "process" => ("application/bpmn+xml", "<definitions/>"),
        _ => ("text/html", "<p>Not part of any branch response</p>"),
    };
    sqlx::query(
        "INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,owner_agent_id,
         provider_code,resource_id,document_format,content_hash,media_type,content,keywords)
         VALUES($1,$2,'document','Synthetic unrelated title',$3,$4,'native',$5,$6,$7,$8,$9,$10)",
    )
    .bind(id)
    .bind(share)
    .bind(human_owner)
    .bind(agent_owner)
    .bind(id.to_string())
    .bind(format)
    .bind(hex::encode(Sha256::digest(content)))
    .bind(media)
    .bind(content)
    .bind(DbJson(keywords))
    .execute(db)
    .await
    .unwrap();
    (id, share)
}

async fn branches(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let raw = response.text().await.unwrap();
    assert_eq!(status, expected, "{raw}");
    serde_json::from_str(&raw).unwrap()
}

fn fixture_branches(body: Value, ids: &[i32]) -> Value {
    // The global catalogue can also see unrelated rows left by earlier cases.
    // Keep its server ordering, but compare only this scenario's Agent branches.
    Value::Array(
        body.as_array()
            .unwrap()
            .iter()
            .filter(|branch| ids.iter().any(|id| branch["id"] == *id))
            .cloned()
            .collect(),
    )
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_document_library_agents_uses_live_acl_and_current_documents_only() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let mut tx = pool.begin().await.unwrap();
    let (reader, reader_token) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let (other, global_token) = user(&mut tx, &["DOCUMENT_ACCESS", "AGENT_MANAGE_ALL"]).await;
    let (_, unlicensed) = user(&mut tx, &["AGENT_MANAGE_ALL"]).await;
    let own = agent(&mut tx, reader, "alpha", false).await;
    let external = agent(&mut tx, other, "Beta", true).await;
    let archived = agent(&mut tx, other, "Archived name outside the catalogue", true).await;
    let (_, direct_share) =
        document(&mut tx, None, Some(external), "data", &["zèbre", "Test"]).await;
    let (_, team_share) = document(&mut tx, None, Some(external), "text", &["Arc", "Test"]).await;
    document(&mut tx, None, Some(external), "html", &["hidden"]).await;
    document(&mut tx, None, Some(own), "text", &[]).await;
    document(&mut tx, None, Some(own), "process", &["not a Document"]).await;
    document(&mut tx, None, Some(own), "dataset", &["legacy mirror"]).await;
    document(
        &mut tx,
        None,
        Some(archived),
        "data",
        &["historical catalogue"],
    )
    .await;
    document(&mut tx, Some(reader), None, "html", &["no Agent owner"]).await;
    let future = document(&mut tx, None, Some(own), "data", &["future"])
        .await
        .0;
    let expired = document(&mut tx, None, Some(own), "text", &["expired"])
        .await
        .0;
    let deleted = document(&mut tx, None, Some(own), "text", &["deleted"])
        .await
        .0;
    let deleted_policy = document(&mut tx, None, Some(own), "text", &["deleted policy"])
        .await
        .1;
    for (column, identity, instant) in [
        ("valid_from", future, "now()+interval '1 day'"),
        ("valid_until", expired, "now()-interval '1 day'"),
        ("deleted_at", deleted, "now()"),
    ] {
        sqlx::query(&format!(
            "UPDATE public.documents SET {column}={instant} WHERE id=$1"
        ))
        .bind(identity)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE public.share_configs SET deleted_at=now() WHERE id=$1")
        .bind(deleted_policy)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE public.agents SET deleted_at=now() WHERE id=$1")
        .bind(archived)
        .execute(&mut *tx)
        .await
        .unwrap();
    let team: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_groups(name) VALUES('Synthetic Document library team') RETURNING id",
    ).fetch_one(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO public.agent_teams(agent_id,team_id) VALUES($1,$2)")
        .bind(own)
        .bind(team)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,user_id,can_write)
         VALUES(gen_random_uuid(),$1,$2,false)",
    )
    .bind(direct_share)
    .bind(reader)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,team_id,can_write)
         VALUES(gen_random_uuid(),$1,$2,true)",
    )
    .bind(team_share)
    .bind(team)
    .execute(&mut *tx)
    .await
    .unwrap();
    // Both rows remain materialized after the later revocations.
    sqlx::query(
        "INSERT INTO public.share_effective_access(share_id,agent_id,user_id,can_write)
         VALUES($1,$3,NULL,true),($2,NULL,$4,false)",
    )
    .bind(team_share)
    .bind(direct_share)
    .bind(own)
    .bind(reader)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/documents/library/agents",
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
    #[allow(deprecated)] // Local test HTTP only.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let request = |token: &str| client.get(&url).bearer_auth(token);
    branches(client.get(&url), StatusCode::UNAUTHORIZED).await;
    branches(request(&unlicensed), StatusCode::FORBIDDEN).await;
    let group = |body| fixture_branches(body, &[own, external, archived]);
    let own_branch = json!({"id":own,"title":"alpha","has_avatar":false,"keywords":[],
        "document_count":1,"without_keywords_count":1});
    assert_eq!(
        group(branches(request(&reader_token), StatusCode::OK).await),
        json!([
            own_branch,
            {"id":external,"title":"Beta","has_avatar":true,"keywords":["Arc","Test","zèbre"],
              "document_count":2,"without_keywords_count":0}
        ])
    );
    assert_eq!(
        group(branches(request(&global_token), StatusCode::OK).await),
        json!([
            {"id":archived,"title":"","has_avatar":false,"keywords":["historical catalogue"],
              "document_count":1,"without_keywords_count":0},
            own_branch,
            {"id":external,"title":"Beta","has_avatar":true,"keywords":["Arc","hidden","Test","zèbre"],
              "document_count":3,"without_keywords_count":0}
        ])
    );

    sqlx::query("DELETE FROM public.agent_teams WHERE agent_id=$1 AND team_id=$2")
        .bind(own)
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        group(branches(request(&reader_token), StatusCode::OK).await),
        json!([
            own_branch,
            {"id":external,"title":"Beta","has_avatar":true,"keywords":["Test","zèbre"],
              "document_count":1,"without_keywords_count":0}
        ])
    );
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1 AND user_id=$2")
        .bind(direct_share)
        .bind(reader)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        group(branches(request(&reader_token), StatusCode::OK).await),
        json!([own_branch])
    );
    server.abort();
}
