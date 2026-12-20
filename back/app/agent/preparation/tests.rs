use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::app::harnesses::driver_catalogue;

async fn user(
    db: &mut PgConnection,
    tag: &str,
    privileges: &[&str],
    active: bool,
) -> Result<(i32, String), sqlx::Error> {
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,display_name,hashed_password,is_active)
         VALUES($1,'Synthetic manager','synthetic',$2) RETURNING id",
    )
    .bind(format!("agent-prep-{tag}@example.invalid"))
    .bind(active)
    .fetch_one(&mut *db)
    .await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("agent-prep-{tag}"))
        .fetch_one(&mut *db)
        .await?;
    let added = sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(privileges)
    .execute(&mut *db)
    .await?;
    assert_eq!(added.rows_affected(), privileges.len() as u64);
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(id)
        .bind(role)
        .execute(&mut *db)
        .await?;
    let token = format!("ut_agent_preparation_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO user_tokens(user_id,label,token_encrypted,token_hash,enabled)
        VALUES($1,'Synthetic Agent preparation','synthetic',$2,true)",
    )
    .bind(id)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(db)
    .await?;
    Ok((id, token))
}

async fn expect(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_agent_preparation_http_limits_catalogues_and_manager_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let tag = Uuid::new_v4().simple().to_string();
    let mut tx = pool.begin().await?;
    let (reader_id, reader) =
        user(&mut tx, &format!("reader-{tag}"), &["AGENT_ACCESS"], true).await?;
    let (editor_id, editor) = user(&mut tx, &format!("editor-{tag}"), EDIT, true).await?;
    let (manager_id, manager) = user(
        &mut tx,
        &format!("manager-{tag}"),
        &["AGENT_EDIT", "AGENT_MANAGE_ALL", "TEAM_EDIT", "TEAM_ACCESS"],
        true,
    )
    .await?;
    let (_, team_only) = user(&mut tx, &format!("team-{tag}"), &["TEAM_ACCESS"], true).await?;
    let (inactive, _) = user(&mut tx, &format!("inactive-{tag}"), &[], false).await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO titles(label,gender) VALUES('Synthetic title','F') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    let team_names = [
        format!("A-Synthetic-{tag}"),
        format!("B-Synthetic-{tag}"),
        format!("Z-Archived-{tag}"),
    ];
    let groups: Vec<i32> = sqlx::query_scalar(
        r#"INSERT INTO agent_groups(name,"order",deleted_at)
           VALUES($2,-1000,NULL),($1,-1000,NULL),($3,-1000,now()) RETURNING id"#,
    )
    .bind(&team_names[0])
    .bind(&team_names[1])
    .bind(&team_names[2])
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    // Count physical catalogue reads independently of HTTP authentication.
    // The test pool is the only observer in this disposable process.
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
    let reads = Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let meter = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .before_acquire(move |_, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(true) })
        })
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let crate::core::websocket::Wakeup::Observer(_, connected) = crate::core::store::wakeup()
        else { unreachable!() };
    connected(&meter, true);
    for result in futures_util::future::join_all((0..32).map(|_| titles::get(&meter, title))).await {
        assert_eq!(result?.unwrap().label, "Synthetic title");
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    let warm = titles::page(&meter, Page { skip: 0, limit: 500 }).await?;
    assert!(warm.iter().any(|row| row.id == title));
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    crate::core::store::invalidate(&meter, &["titles"]);
    assert!(titles::get(&meter, title).await?.is_some());
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    connected(&meter, false);
    meter.close().await;
    crate::app::signals::test_catalogues(&pool).await;

    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}/api/agents", listener.local_addr()?);
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            routes(driver_catalogue)
                .merge(super::super::management_read::routes())
                .with_state(state),
        )
        .await
    });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let get = |path: &str, token: &str| client.get(format!("{origin}/{path}")).bearer_auth(token);
    for path in ["drivers", "groups", "titles", "managers"] {
        expect(
            client.get(format!("{origin}/{path}")),
            StatusCode::UNAUTHORIZED,
        )
        .await;
        expect(get(path, &team_only), StatusCode::FORBIDDEN).await;
    }

    let drivers = expect(get("drivers", &reader), StatusCode::OK).await;
    assert_eq!(drivers[0]["name"], "internal");
    assert_eq!(drivers[0]["transport"], "embedded");
    assert_eq!(drivers[0]["available"], true);
    let codes: Vec<_> = drivers
        .as_array()
        .unwrap()
        .iter()
        .map(|driver| driver["name"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["internal", "claude_embedded", "openai_messages"]);
    assert_eq!(drivers[0]["default_for_creation"], true);
    assert_eq!(drivers[1]["default_for_creation"], false);
    assert_eq!(drivers[1]["available"], false);
    assert!(drivers[1]["reason"].is_string());
    assert_eq!(drivers[2]["available"], true);
    assert_eq!(drivers[2]["supports_streaming"], true);
    assert_eq!(drivers[2]["supports_cancellation"], true);
    assert_eq!(drivers[2]["uses_llm_calls"], false);
    let titles = expect(get("titles?limit=500", &reader), StatusCode::OK).await;
    let position = titles
        .as_array()
        .unwrap()
        .iter()
        .position(|row| row["id"] == title)
        .unwrap();
    let projected_title =
        json!({"id":title,"label":"Synthetic title","gender":"F","agent_id":null});
    assert_eq!(
        expect(get(&format!("titles/{title}"), &editor), StatusCode::OK).await,
        projected_title
    );
    assert_eq!(
        expect(
            get(&format!("titles?skip={position}&limit=1"), &editor),
            StatusCode::OK
        )
        .await,
        json!([projected_title])
    );
    expect(
        get("titles?limit=501", &editor),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    expect(get("titles/-1", &editor), StatusCode::NOT_FOUND).await;
    let listing = expect(get("groups?limit=500", &reader), StatusCode::OK).await;
    let synthetic: Vec<_> = listing
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["name"].as_str().unwrap().ends_with(&tag))
        .collect();
    assert_eq!(
        synthetic,
        [
            &json!({"id":groups[1],"name":team_names[0],"order":-1000,"agent_id":null}),
            &json!({"id":groups[0],"name":team_names[1],"order":-1000,"agent_id":null})
        ]
    );
    assert_eq!(
        expect(
            get(&format!("groups/{}", groups[0]), &editor),
            StatusCode::OK
        )
        .await,
        *synthetic[1]
    );
    expect(
        get(&format!("groups/{}", groups[2]), &editor),
        StatusCode::NOT_FOUND,
    )
    .await;
    expect(
        get("groups?skip=-1", &editor),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    expect(get("managers", &reader), StatusCode::FORBIDDEN).await;
    let own = expect(get("managers", &editor), StatusCode::OK).await;
    assert_eq!(
        own,
        json!([{"id":editor_id,"email":format!("agent-prep-editor-{tag}@example.invalid"),
        "display_name":"Synthetic manager","is_current_user":true,"agent_id":null}])
    );
    let all = expect(get("managers", &manager), StatusCode::OK).await;
    let ids: Vec<_> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_i64().unwrap() as i32)
        .collect();
    assert!(ids.contains(&editor_id) && ids.contains(&reader_id) && ids.contains(&manager_id));
    assert!(!ids.contains(&inactive));
    assert!(
        all.as_array()
            .unwrap()
            .iter()
            .all(|row| row["is_current_user"] == (row["id"] == manager_id))
    );
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents(title_id,user_id,first_name,last_name,code)
         VALUES($1,$2,'Synthetic','Catalogue',$3) RETURNING id",
    )
    .bind(title)
    .bind(manager_id)
    .bind(format!("agent-{tag}"))
    .fetch_one(&pool)
    .await?;
    sqlx::query("INSERT INTO agent_teams(agent_id,team_id) VALUES($1,$2)")
        .bind(agent)
        .bind(groups[0])
        .execute(&pool)
        .await?;
    let change = |token: &str| {
        client
            .put(format!("{origin}/titles/{title}"))
            .bearer_auth(token)
            .header("Content-Type", "application/json")
            .body(r#"{"label":"Changed"}"#)
    };
    expect(change(&editor), StatusCode::FORBIDDEN).await;
    assert_eq!(
        expect(change(&manager), StatusCode::OK).await["gender"],
        "F"
    );
    let current_title = get(&format!("titles/{title}"), &reader);
    assert_eq!(expect(current_title, StatusCode::OK).await["label"], "Changed");
    let version = || sqlx::query_scalar::<_, String>("SELECT xmin::text FROM titles WHERE id=$1")
        .bind(title)
        .fetch_one(&pool);
    let saved = version().await?;
    expect(change(&manager), StatusCode::OK).await;
    assert_eq!(version().await?, saved);
    let remove = |path: String| {
        client
            .delete(format!("{origin}/{path}"))
            .bearer_auth(&manager)
    };
    expect(remove(format!("titles/{title}")), StatusCode::CONFLICT).await;
    assert_eq!(
        remove(format!("groups/{}", groups[0]))
            .send()
            .await?
            .status(),
        StatusCode::NO_CONTENT
    );
    let detached: bool =
        sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM agent_teams WHERE agent_id=$1)")
            .bind(agent)
            .fetch_one(&pool)
            .await?;
    assert!(detached);
    expect(get(&format!("groups/{}", groups[0]), &reader), StatusCode::NOT_FOUND).await;
    let projections:i64=sqlx::query_scalar("SELECT count(*) FROM memory_automation_jobs
        WHERE kind='source_projection' AND payload->>'source_kind'='agent' AND payload->>'source_id'=$1")
        .bind(agent.to_string()).fetch_one(&pool).await?;
    assert_eq!(projections, 2);

    // Both oversize cases must preserve existing titles and arbitrary pages.
    let large: i32 = sqlx::query_scalar(
        "INSERT INTO titles(label,gender) VALUES(repeat('X',140000),'F') RETURNING id",
    )
    .fetch_one(&pool)
    .await?;
    crate::core::store::invalidate(&pool, &["titles"]);
    assert_eq!(
        expect(get(&format!("titles/{large}"), &reader), StatusCode::OK).await["label"]
            .as_str().unwrap().len(),
        140000
    );
    assert_eq!(
        remove(format!("titles/{large}")).send().await?.status(),
        StatusCode::NO_CONTENT
    );
    expect(get(&format!("titles/{large}"), &reader), StatusCode::NOT_FOUND).await;
    sqlx::query(
        "INSERT INTO titles(label,gender)
         SELECT 'Synthetic title ' || i,'M' FROM generate_series(1,501) AS series(i)",
    )
    .execute(&pool)
    .await?;
    crate::core::store::invalidate(&pool, &["titles"]);
    let skip = titles.as_array().unwrap().len() + 500;
    let tail = expect(get(&format!("titles?skip={skip}&limit=1"), &reader), StatusCode::OK).await;
    assert_eq!(tail[0]["label"], "Synthetic title 501");
    let last = tail[0]["id"].as_i64().unwrap();
    assert_eq!(expect(get(&format!("titles/{last}"), &editor), StatusCode::OK).await, tail[0]);

    sqlx::query("DELETE FROM role_privileges WHERE role_id=(SELECT role_id FROM assignments WHERE user_id=$1)
                 AND privilege_id=(SELECT id FROM privileges WHERE code='AGENT_MANAGE_ALL')")
        .bind(manager_id).execute(&pool).await?;
    let own_now = expect(get("managers", &manager), StatusCode::OK).await;
    assert_eq!(own_now.as_array().unwrap().len(), 1);
    assert_eq!(own_now[0]["id"], manager_id);
    expect(change(&manager), StatusCode::FORBIDDEN).await;
    expect(
        remove(format!("groups/{}", groups[1])),
        StatusCode::FORBIDDEN,
    )
    .await;
    sqlx::query("DELETE FROM role_privileges WHERE role_id=(SELECT role_id FROM assignments WHERE user_id=$1)")
        .bind(reader_id)
        .execute(&pool)
        .await?;
    expect(get("titles", &reader), StatusCode::FORBIDDEN).await;
    expect(get("groups", &reader), StatusCode::FORBIDDEN).await;
    connected(&pool, false);
    server.abort();
    Ok(())
}
