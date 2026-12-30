use reqwest::{Client, Method};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::app::skill::storage::tests::Fixture;

async fn user(pool: &PgPool, privileges: &[&str]) -> (i32, String) {
    let uid = Uuid::new_v4();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password, is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("skill-{uid}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("skill-{uid}"))
        .fetch_one(pool)
        .await
        .unwrap();
    let expected_count = privileges.len();
    let privileges = sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(privileges)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(privileges.rows_affected() as usize, expected_count);
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let bearer = format!("ut_{}", Uuid::new_v4());
    sqlx::query("INSERT INTO public.user_tokens(user_id,token_encrypted,token_hash,enabled) VALUES($1,'synthetic',$2,true)")
        .bind(user).bind(hex::encode(Sha256::digest(bearer.as_bytes()))).execute(pool).await.unwrap();
    (user, bearer)
}

async fn agent(pool: &PgPool, user: i32) -> i32 {
    let title: i32 =
        sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES($1,'N') RETURNING id")
            .bind(format!("Skill ownership {}", Uuid::new_v4()))
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query_scalar(
        "INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
        VALUES ($1,$2,'Synthetic','Owner',$3) RETURNING id",
    )
    .bind(user)
    .bind(title)
    .bind(format!("a-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn call(
    client: &Client,
    method: Method,
    url: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = client.request(method, url);
    if let Some(bearer) = bearer {
        request = request.bearer_auth(bearer);
    }
    if let Some(body) = body {
        request = request
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string());
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::from(text)),
    )
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL rust_test after DbAdmin"]
async fn postgres_skill_shared_archive_and_lifecycle_enforce_privileges_and_keep_identity() {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let (_, viewer) = user(&pool, &["SKILL_ACCESS"]).await;
    let (_, scoped) = user(&pool, &["SKILL_EDIT"]).await;
    let (_, global) = user(&pool, &["SKILL_EDIT", "AGENT_MANAGE_ALL"]).await;
    let (_, none) = user(&pool, &[]).await;
    let fixture = Fixture::new();
    let app = with_library(fixture.library()).with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let prefix = format!("http://{}/api/skills", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        call(&client, Method::GET, &prefix, None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&client, Method::GET, &prefix, Some(&none), None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let code = format!("s-{}", Uuid::new_v4().simple());
    let payload = json!({"code": code, "label": "Synthetic Skills"});
    assert_eq!(
        call(
            &client,
            Method::POST,
            &prefix,
            Some(&scoped),
            Some(payload.clone())
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (status, created) = call(
        &client,
        Method::POST,
        &prefix,
        Some(&global),
        Some(payload.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_i64().unwrap();
    let uri = format!("{prefix}/{id}");
    assert_eq!(created["revision"], 1);
    assert_eq!(created["valid"], true);
    assert_eq!(
        call(
            &client,
            Method::POST,
            &prefix,
            Some(&global),
            Some(payload.clone())
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(&client, Method::GET, &uri, Some(&viewer), None)
            .await
            .1["id"],
        id
    );
    let (_, read) = call(
        &client,
        Method::GET,
        &format!("{uri}/content?path=SKILL.md"),
        Some(&viewer),
        None,
    )
    .await;
    assert!(
        read["content"]
            .as_str()
            .unwrap()
            .contains(&format!("name: {code}"))
    );
    assert_eq!(
        call(
            &client,
            Method::GET,
            &format!("{uri}/content?path=%2e%2e%2fother"),
            Some(&viewer),
            None
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let archive = client
        .get(format!("{uri}/download"))
        .bearer_auth(&viewer)
        .send()
        .await
        .unwrap();
    assert_eq!(archive.status(), StatusCode::OK);
    assert_eq!(archive.headers()[header::CONTENT_TYPE], "application/zip");
    let files =
        archives::read_upload("fixture.zip", archive.bytes().await.unwrap().to_vec()).unwrap();
    assert_eq!(
        std::str::from_utf8(&files["SKILL.md"]).unwrap(),
        read["content"].as_str().unwrap()
    );
    let download = client
        .get(format!("{uri}/file?path=SKILL.md"))
        .bearer_auth(&viewer)
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), StatusCode::OK);
    assert_eq!(download.headers()["x-content-type-options"], "nosniff");
    assert!(
        download.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    assert_eq!(download.bytes().await.unwrap().as_ref(), files["SKILL.md"]);
    let partial = client
        .get(format!("{uri}/file?path=SKILL.md"))
        .header(header::RANGE, "bytes=0-2")
        .bearer_auth(&viewer)
        .send()
        .await
        .unwrap();
    assert_eq!(partial.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(partial.bytes().await.unwrap().as_ref(), b"---");
    let changed = json!({"label":"Synthetic Skills renamed"});
    let (status, updated) = call(&client, Method::PUT, &uri, Some(&global), Some(changed)).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["revision"], 2);
    assert_eq!(updated["label"], "Synthetic Skills renamed");
    let (status, _) = call(&client, Method::DELETE, &uri, Some(&global), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        call(&client, Method::GET, &uri, Some(&viewer), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert!(!fixture.path().join(&code).exists());
    let (status, restored) =
        call(&client, Method::POST, &prefix, Some(&global), Some(payload)).await;
    assert_eq!(status, StatusCode::CREATED, "{restored}");
    assert_eq!(restored["id"], id);
    assert_eq!(restored["revision"], 3);
    let imported_code = format!("uploaded-{code}");
    let input = |overwrite| {
        format!(
            "--skill-fixture\r\nContent-Disposition: form-data; name=\"file\"; filename=\"SKILL.md\"\r\n\r\n---\nname: {imported_code}\ndescription: Synthetic upload\n---\n\r\n--skill-fixture\r\nContent-Disposition: form-data; name=\"overwrite\"\r\n\r\n{overwrite}\r\n--skill-fixture\r\nContent-Disposition: form-data; name=\"overwrite\"\r\n\r\n{overwrite}\r\n--skill-fixture\r\nContent-Disposition: form-data; name=\"notes\"\r\n\r\nextra\r\n--skill-fixture--\r\n"
        )
    };
    let import = |overwrite| {
        client
            .post(format!("{prefix}/import"))
            .bearer_auth(&global)
            .header(
                header::CONTENT_TYPE,
                "multipart/form-data; boundary=skill-fixture",
            )
            .body(input(overwrite))
            .send()
    };
    let response = import(false).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let imported: Value = response.json().await.unwrap();
    assert_eq!(imported["created"], true);
    assert_eq!(imported["skill"]["code"], imported_code);
    assert!(fixture.library().inspect(&imported_code, None).valid);
    assert_eq!(import(false).await.unwrap().status(), StatusCode::CONFLICT);
    let response = import(true).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let replacement: Value = response.json().await.unwrap();
    assert_eq!(replacement["created"], false);
    assert_eq!(replacement["skill"]["id"], imported["skill"]["id"]);
    assert_eq!(replacement["skill"]["revision"], 2);
    server.abort();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL rust_test after DbAdmin"]
async fn postgres_skill_ownership_replays_receipts_and_revokes_earlier_owners_and_grants() {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let (_, admin) = user(&pool, &["SKILL_EDIT", "AGENT_MANAGE_ALL"]).await;
    let (alice, editor) = user(&pool, &["SKILL_EDIT"]).await;
    let (bob, outsider) = user(&pool, &["SKILL_EDIT"]).await;
    let first = agent(&pool, alice).await;
    let second = agent(&pool, alice).await;
    let foreign = agent(&pool, bob).await;
    let fixture = Fixture::new();
    let app = with_library(fixture.library()).with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let prefix = format!("http://{}/api/skills", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let code = format!("s-{}", Uuid::new_v4().simple());
    let changed = format!("new-{code}");
    let (status, record) = call(
        &client,
        Method::POST,
        &prefix,
        Some(&admin),
        Some(json!({"code":code,"label":"Ownership fixture"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{record}");
    let id = record["id"].as_i64().unwrap() as i32;
    sqlx::query("UPDATE public.agent_skills SET active=true WHERE skill_id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    std::fs::write(
        fixture.path().join(&code).join("runtime.yaml"),
        "loading: eager\n",
    )
    .unwrap();
    let mut pg = pool.acquire().await.unwrap();
    let before =
        crate::app::skill::runtime::catalogue_in(&mut pg, foreign, false, fixture.library(), None)
            .await
            .unwrap()
            .into_iter()
            .find(|skill| skill.source.package_id == id)
            .unwrap();
    assert!(before.eager);
    let mut db = pool.begin().await.unwrap();
    assert!(
        crate::app::skill::runtime::read_text_in(
            &mut db,
            foreign,
            false,
            &before.source,
            "SKILL.md",
            fixture.library()
        )
        .await
        .unwrap()
        .is_some()
    );
    db.commit().await.unwrap();
    let generic = format!("{prefix}/{id}");
    let private = format!("{prefix}/personal/{id}");
    let assign_uri = format!("{generic}/assign-ownership");
    let assign = json!({"owner_agent_id":first,"operation_id":Uuid::new_v4(),"expected_revision":1,"new_code":changed});
    assert_eq!(
        call(
            &client,
            Method::POST,
            &assign_uri,
            Some(&editor),
            Some(assign.clone())
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (status, assigned) = call(
        &client,
        Method::POST,
        &assign_uri,
        Some(&admin),
        Some(assign.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{assigned}");
    assert_eq!(assigned["revision"], 2);
    assert_eq!(assigned["cleanup_pending"], false);
    assert_eq!(
        call(
            &client,
            Method::POST,
            &assign_uri,
            Some(&admin),
            Some(assign.clone())
        )
        .await
        .1,
        assigned
    );
    let mut replay = assign.clone();
    replay["owner_agent_id"] = json!(second);
    assert_eq!(
        call(
            &client,
            Method::POST,
            &assign_uri,
            Some(&admin),
            Some(replay)
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let all: Vec<(i32, bool)> =
        sqlx::query_as("SELECT agent_id,active FROM public.agent_skills WHERE skill_id=$1")
            .bind(id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(all, vec![(first, true)]);
    let mut db = pool.begin().await.unwrap();
    assert!(
        crate::app::skill::runtime::read_text_in(
            &mut db,
            foreign,
            false,
            &before.source,
            "SKILL.md",
            fixture.library()
        )
        .await
        .unwrap()
        .is_none()
    );
    db.commit().await.unwrap();
    let approved =
        crate::app::skill::runtime::catalogue_in(&mut pg, first, false, fixture.library(), None)
            .await
            .unwrap()
            .into_iter()
            .find(|skill| skill.source.package_id == id)
            .unwrap();
    assert_eq!(approved.source.source_code, changed);
    assert_eq!(approved.source.private_owner, Some(first));
    assert_eq!(approved.source.revision, 2);
    assert!(approved.eager);
    for (source, expected) in [(&before.source, vec![]), (&approved.source, vec![approved.clone()])] {
        let current = crate::app::skill::runtime::catalogue_in(
            &mut pg,
            first,
            false,
            fixture.library(),
            Some(source),
        ).await.unwrap();
        assert_eq!(current, expected);
    }
    assert_eq!(
        call(&client, Method::GET, &generic, Some(&admin), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(&client, Method::GET, &private, Some(&outsider), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(&client, Method::GET, &private, Some(&editor), None)
            .await
            .0,
        StatusCode::OK
    );
    let transfer_uri = format!("{private}/owner");
    let transfer =
        json!({"owner_agent_id":second,"operation_id":Uuid::new_v4(),"expected_revision":2});
    let mut denied = transfer.clone();
    denied["owner_agent_id"] = json!(foreign);
    assert_eq!(
        call(
            &client,
            Method::POST,
            &transfer_uri,
            Some(&editor),
            Some(denied)
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let (status, transferred) = call(
        &client,
        Method::POST,
        &transfer_uri,
        Some(&editor),
        Some(transfer.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{transferred}");
    assert_eq!(transferred["revision"], 3);
    assert_eq!(
        transferred["uri"],
        format!("galaris://skill/personnal/{second}/{changed}/")
    );
    assert_eq!(
        call(
            &client,
            Method::POST,
            &transfer_uri,
            Some(&editor),
            Some(transfer)
        )
        .await
        .1,
        transferred
    );
    assert!(!fixture.library().inspect(&changed, Some(first)).available);
    let release_uri = format!("{generic}/release-ownership");
    let (status, released) = call(
        &client,
        Method::POST,
        &release_uri,
        Some(&admin),
        Some(json!({"operation_id":Uuid::new_v4(),"expected_revision":3,"new_code":code})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{released}");
    assert_eq!(released["revision"], 4);
    assert_eq!(released["uri"], format!("galaris://skill/{code}/"));
    assert!(fixture.library().inspect(&code, None).valid);
    assert!(!fixture.library().inspect(&changed, Some(second)).available);
    assert!(fixture.library().pending_ownership().unwrap().is_empty());
    let grants: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.agent_skills WHERE skill_id=$1 AND active IS NOT NULL",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(grants, 0);
    server.abort();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL rust_test after DbAdmin"]
async fn postgres_skill_private_packages_preserve_scope_filter_and_revision_on_reopen() {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let (owner, editor) = user(&pool, &["SKILL_EDIT"]).await;
    let (_, outsider) = user(&pool, &["SKILL_EDIT"]).await;
    let title: i32 =
        sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES($1,'N') RETURNING id")
            .bind(format!("Skill {}", Uuid::new_v4()))
            .fetch_one(&pool)
            .await
            .unwrap();
    let code = format!("s-{}", Uuid::new_v4().simple());
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
        VALUES ($1,$2,'Synthetic','Owner',$3) RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(&code)
    .fetch_one(&pool)
    .await
    .unwrap();
    let skill: i32 = sqlx::query_scalar(
        "INSERT INTO public.skills (code,label,owner_agent_id)
        VALUES ($1,'% project notes',$2) RETURNING id",
    )
    .bind(&code)
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let fixture = Fixture::new();
    let package = fixture.package(&code, Some(agent));
    std::fs::write(
        package.join("SKILL.md"),
        format!("---\nname: {code}\ndescription: Notes\n---\n"),
    )
    .unwrap();
    std::fs::write(package.join("notes.txt"), "old private notes").unwrap();
    let app = with_library(fixture.library()).with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let prefix = format!("http://{}/api/skills", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let uri = format!("{prefix}/personal/{skill}");
    let content_uri = format!("{uri}/content");
    let args = json!({"expected_revision":1,"path":"notes.txt","content":"new private notes"});
    assert_eq!(
        call(
            &client,
            Method::GET,
            &format!("{prefix}/{skill}"),
            Some(&editor),
            None
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(&client, Method::GET, &uri, Some(&outsider), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(
            &client,
            Method::PUT,
            &content_uri,
            Some(&outsider),
            Some(args.clone())
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let (status, page) = call(
        &client,
        Method::GET,
        &format!("{prefix}/personal?owner_agent_id={agent}&search=%25&page_size=500"),
        Some(&editor),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["id"], skill);
    for (path, expected) in [
        ("absent.txt", StatusCode::NOT_FOUND),
        ("SKILL.md", StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let (status, data) = call(
            &client,
            Method::PUT,
            &content_uri,
            Some(&editor),
            Some(json!({"expected_revision":1,"path":path,"content":"invalid","label":"Rejected"})),
        )
        .await;
        assert_eq!(status, expected, "{data}");
    }
    assert!(!package.join("absent.txt").exists());
    let (_, unchanged) = call(&client, Method::GET, &uri, Some(&editor), None).await;
    assert_eq!(unchanged["skill"]["label"], "% project notes");
    assert_eq!(unchanged["skill"]["revision"], 1);
    let (status, revision) = call(
        &client,
        Method::PUT,
        &content_uri,
        Some(&editor),
        Some(args.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{revision}");
    assert_eq!(revision["revision"], 2);
    assert_eq!(
        call(
            &client,
            Method::PUT,
            &content_uri,
            Some(&editor),
            Some(args)
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let (status, read) = call(
        &client,
        Method::GET,
        &format!("{content_uri}?path=notes.txt"),
        Some(&editor),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read["revision"], 2);
    assert_eq!(read["content"], "new private notes");
    let (status, result) = call(
        &client,
        Method::PUT,
        &format!("{uri}/enabled"),
        Some(&editor),
        Some(json!({"expected_revision":2,"enabled":true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result["uri"],
        format!("galaris://skill/personnal/{agent}/{code}/")
    );
    let rename = json!({"expected_revision":3,"label":"New notes"});
    for (actor, expected) in [
        (&outsider, StatusCode::NOT_FOUND),
        (&editor, StatusCode::OK),
        (&editor, StatusCode::CONFLICT),
    ] {
        let (status, data) = call(
            &client,
            Method::PUT,
            &uri,
            Some(actor),
            Some(rename.clone()),
        )
        .await;
        assert_eq!(status, expected, "{data}");
    }
    let (_, info) = call(&client, Method::GET, &uri, Some(&editor), None).await;
    assert_eq!(info["skill"]["label"], "New notes");
    assert_eq!(info["skill"]["revision"], 4);
    assert_eq!(info["skill"]["enabled"], true);
    assert_eq!(info["files"].as_array().unwrap().len(), 2);
    assert_eq!(
        call(
            &client,
            Method::DELETE,
            &uri,
            Some(&editor),
            Some(json!({"expected_revision":4}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(&client, Method::GET, &uri, Some(&editor), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert!(!package.exists());
    server.abort();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL rust_test after DbAdmin"]
async fn postgres_skill_coexist_category_scope_and_restoration_do_not_restore_grants() {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let (owner, manager) = user(&pool, &["SKILL_ASSIGN", "SKILL_EDIT"]).await;
    let (other, admin) = user(&pool, &["SKILL_EDIT", "AGENT_MANAGE_ALL"]).await;
    let own = agent(&pool, owner).await;
    let foreign = agent(&pool, other).await;
    let fixture = Fixture::new();
    let app = with_library(fixture.library()).with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let prefix = format!("http://{}/api/skills", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let categories = format!("{prefix}/categories");
    let agents = format!("{prefix}/agents");
    let (status, visible) = call(&client, Method::GET, &agents, Some(&manager), None).await;
    assert_eq!(status, StatusCode::OK, "{visible}");
    assert_eq!(visible.as_array().unwrap().len(), 1);
    assert_eq!(visible[0]["id"], own);
    let label = format!("Skill category {}", Uuid::new_v4());
    let payload = json!({"label":label});
    for (actor, expected) in [
        (&manager, StatusCode::FORBIDDEN),
        (&admin, StatusCode::CREATED),
        (&admin, StatusCode::CONFLICT),
    ] {
        let (status, body) = call(
            &client,
            Method::POST,
            &categories,
            Some(actor),
            Some(payload.clone()),
        )
        .await;
        assert_eq!(status, expected, "{body}");
    }
    let (status, rows) = call(&client, Method::GET, &categories, Some(&manager), None).await;
    assert_eq!(status, StatusCode::OK, "{rows}");
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["label"] == label)
        .unwrap();
    assert_eq!(row["skill_count"], 0);
    let id = row["id"].as_i64().unwrap() as i32;
    let url = format!("{categories}/{id}");
    let renamed = json!({"label": format!("{label} renamed")});
    let (status, body) = call(
        &client,
        Method::PUT,
        &url,
        Some(&admin),
        Some(renamed.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["category"]["label"], renamed["label"]);
    // An existing installation can contain packages from Python before Rust
    // starts serving HTTP. Reconcile the original directory in place.
    let code = format!("imported-{}", Uuid::new_v4().simple());
    let package = fixture.package(&code, None);
    let markdown = format!("---\r\nname: {code}\r\ndescription: Imported notes\r\n---\r\n");
    std::fs::write(package.join("SKILL.md"), &markdown).unwrap();
    std::fs::write(package.join("notes.bin"), [0xff, 0x00]).unwrap();
    let rescan = format!("{prefix}/rescan");
    assert_eq!(
        call(&client, Method::POST, &rescan, Some(&manager), None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    for pass in 0..2 {
        let (status, report) = call(&client, Method::POST, &rescan, Some(&admin), None).await;
        assert_eq!(status, StatusCode::OK, "{report}");
        if pass == 1 {
            assert_eq!(report["created"], 0);
            assert_eq!(report["restored"], 0);
        }
    }
    let (status, rows) = call(&client, Method::GET, &prefix, Some(&manager), None).await;
    assert_eq!(status, StatusCode::OK, "{rows}");
    let skill = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["code"] == code)
        .unwrap();
    assert_eq!(skill["valid"], true);
    assert_eq!(skill["description"], "Imported notes");
    let skill_id = skill["id"].as_i64().unwrap();
    let uri = format!("{prefix}/{skill_id}");
    let (_, entries) = call(
        &client,
        Method::GET,
        &format!("{uri}/files"),
        Some(&manager),
        None,
    )
    .await;
    assert_eq!(entries[0]["path"], "SKILL.md");
    assert_eq!(entries[0]["size"], markdown.len());
    assert_eq!(entries[1]["text"], false);
    let (status, assignment) = call(
        &client,
        Method::PUT,
        &format!("{uri}/category"),
        Some(&admin),
        Some(json!({"category_id":id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{assignment}");
    assert_eq!(assignment["skill"]["category_id"], id);
    assert_eq!(assignment["skill"]["category_label"], renamed["label"]);
    let (status, rows) = call(&client, Method::GET, &categories, Some(&manager), None).await;
    assert_eq!(status, StatusCode::OK, "{rows}");
    let updated = rows.as_array().unwrap().iter().find(|row| row["id"] == id).unwrap();
    assert_eq!(updated["label"], renamed["label"]);
    assert_eq!(updated["skill_count"], 1);
    let (_, denied) = user(&pool, &["AGENT_MANAGE_ALL"]).await;
    assert_eq!(
        call(&client, Method::GET, &categories, Some(&denied), None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&client, Method::GET, &agents, Some(&denied), None).await.0,
        StatusCode::FORBIDDEN
    );
    for (actor, target, expected) in [
        (&admin, own, StatusCode::FORBIDDEN),
        (&manager, foreign, StatusCode::NOT_FOUND),
        (&manager, own, StatusCode::OK),
    ] {
        let (status, body) = call(
            &client,
            Method::PUT,
            &format!("{url}/authorization/agents/{target}"),
            Some(actor),
            Some(json!({"state":"enabled"})),
        )
        .await;
        assert_eq!(status, expected, "{body}");
    }
    async fn grants(pool: &PgPool, id: i32) -> Vec<i32> {
        sqlx::query_scalar(
            "SELECT agent_id FROM public.agent_skill_categories WHERE category_id=$1 AND active",
        )
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap()
    }
    assert_eq!(grants(&pool, id).await, vec![own]);
    let grant_version = || sqlx::query_scalar::<_, String>(
        "SELECT xmin::text FROM public.agent_skill_categories WHERE agent_id=$1 AND category_id=$2",
    )
    .bind(own)
    .bind(id)
    .fetch_one(&pool);
    let version = grant_version().await.unwrap();
    let (status, body) = call(
        &client,
        Method::PUT,
        &format!("{url}/authorization/agents/{own}"),
        Some(&manager),
        Some(json!({"state":"enabled"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(grant_version().await.unwrap(), version);
    let matrix = format!("{prefix}/authorizations?category_id={id}&skill_id={skill_id}");
    let (status, data) = call(&client, Method::GET, &matrix, Some(&manager), None).await;
    assert_eq!(status, StatusCode::OK, "{data}");
    let rows = data["authorizations"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["agent_id"], own);
    assert_eq!(rows[0]["category_state"], "enabled");
    assert_eq!(rows[0]["effective"], true);
    let (_, assigner) = user(&pool, &["AGENT_MANAGE_ALL", "SKILL_ASSIGN"]).await;
    let global = format!("{uri}/authorization/global?agent_id={own}");
    for (actor, expected) in [
        (&manager, StatusCode::FORBIDDEN),
        (&assigner, StatusCode::OK),
    ] {
        let (status, data) = call(
            &client,
            Method::PUT,
            &global,
            Some(actor),
            Some(json!({"state":"disabled"})),
        )
        .await;
        assert_eq!(status, expected, "{data}");
    }
    let (status, data) = call(
        &client,
        Method::PUT,
        &format!("{uri}/authorization/agents/{own}"),
        Some(&manager),
        Some(json!({"state":"enabled"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{data}");
    assert_eq!(data["agent_state"], "enabled");
    let (status, disabled) = call(
        &client,
        Method::PUT,
        &format!("{uri}/enabled"),
        Some(&admin),
        Some(json!({"enabled":false,"expected_revision":skill["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{disabled}");
    let (_, data) = call(&client, Method::GET, &matrix, Some(&manager), None).await;
    assert_eq!(data["authorizations"][0]["effective"], false);
    assert_eq!(
        std::fs::read_to_string(package.join("SKILL.md")).unwrap(),
        markdown
    );
    let (status, body) = call(&client, Method::DELETE, &url, Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["affected_skill_ids"], json!([skill_id]));
    assert_eq!(
        call(&client, Method::DELETE, &url, Some(&admin), None).await.0,
        StatusCode::NOT_FOUND
    );
    let (status, restored) = call(
        &client,
        Method::POST,
        &categories,
        Some(&admin),
        Some(renamed),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{restored}");
    assert_eq!(restored["category"]["id"], id);
    let (status, rows) = call(&client, Method::GET, &categories, Some(&manager), None).await;
    assert_eq!(status, StatusCode::OK, "{rows}");
    let row = rows.as_array().unwrap().iter().find(|row| row["id"] == id).unwrap();
    assert_eq!(row["skill_count"], 0);
    assert!(grants(&pool, id).await.is_empty());
    server.abort();
}
mod service_generation;
mod service_package;
