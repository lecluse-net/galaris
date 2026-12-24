use super::*;
use crate::app::file_share::test_support;
use crate::bridge::file_locator::Entry;
use axum::{
    Router,
    http::{Method, Uri},
    response::{IntoResponse, Response},
};

async fn dav(method: Method, uri: Uri) -> Response {
    let path = uri.path();
    if method == Method::GET {
        assert!(path.ends_with("/Archive/Notes%20A.txt"));
        return ([("etag", "v1")], "Flint").into_response();
    }
    assert_eq!(method.as_str(), "PROPFIND");
    let row = |path: &str, directory| {
        let collection = if directory { "<collection/>" } else { "" };
        format!(
            "<response><href>{path}</href><propstat><prop><resourcetype>{collection}</resourcetype><getetag>v1</getetag></prop><status>HTTP/1.1 200 OK</status></propstat></response>"
        )
    };
    let mut items = row(path, !path.ends_with(".txt"));
    if path.ends_with("/fixture") {
        items.push_str(&row(&format!("{path}/Archive"), true));
    } else if path.ends_with("/Archive") {
        items.push_str(&row(&format!("{path}/Notes%20A.txt"), false));
    }
    (
        axum::http::StatusCode::MULTI_STATUS,
        format!(r#"<multistatus xmlns="DAV:">{items}</multistatus>"#),
    )
        .into_response()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_file_tools_rebind_exact_account() -> Result<(), Box<dyn std::error::Error>> {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let (owner, _) = test_support::user(&pool, &["FILE_ACCESS"]).await;
    let (other, _) = test_support::user(&pool, &["FILE_ACCESS"]).await;
    let agent = test_support::agent(&pool, owner).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(dav))
            .await
            .unwrap();
    });
    let key = Encryption::from_master_key(
        Some("synthetic cloud testing key for local fixtures"),
        false,
    )?;
    let native: (i32, i32) = sqlx::query_as(
        "INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='file_sharing' RETURNING service_id,id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await?;
    let (service,account):(i32,i32) = sqlx::query_as(
        "WITH service AS (INSERT INTO services(code,label,description,connection_schema,file_share_config)
            VALUES('test-dav','Archive','','{\"params\":{\"login\":{\"type\":\"string\"},\"password\":{\"type\":\"password\"}}}',$1) RETURNING id)
        INSERT INTO connections(service_id,agent_id,active) SELECT id,$2,true FROM service RETURNING service_id,id")
        .bind(json!({"service":"nextcloud","base_url":base,"param_map":{"login":"login","password":"password"}}))
        .bind(agent).fetch_one(&pool).await?;
    sqlx::query(
        "INSERT INTO connection_params(connection_id,param_name,param_value) VALUES
        ($1,'login','fixture'),($1,'password',$2)",
    )
    .bind(account)
    .bind(key.encrypt("synthetic"))
    .execute(&pool)
    .await?;
    let mut tx = pool.begin().await?;
    let ops = native;
    assert!(roots(&mut tx, agent, other, ops).await?.is_empty());
    let schemes = roots(&mut tx, agent, owner, ops).await?;
    let mut uri = schemes[0]["list_uri"].clone();
    assert_eq!(uri, "test-dav://");
    assert!(
        schemes[0]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("write"))
    );
    assert!(schemes[0].get("create_path").is_none());
    let create = json!({"path":uri,"name":"New.txt","content":"Denied"});
    assert!(matches!(
        Change::prepare(&mut tx, agent, owner, None, &create, &key).await,
        Err(DENIED)
    ));
    let args = json!({"uri":uri,"mode":"name","query":"notes"});
    let search = Plan::prepare(
        &mut tx,
        agent,
        owner,
        native,
        "file_search",
        args.as_object().unwrap(),
        &key,
    )
    .await?
    .unwrap();
    tx.commit().await?;
    let page = search.execute().await?;
    assert_eq!(
        page["hits"][0]["resource"]["uri"],
        "test-dav://Archive/Notes%20A.txt"
    );
    for name in ["Archive", "Notes A.txt", "Flint"] {
        let tool = if name == "Flint" {
            "file_read"
        } else {
            "file_list"
        };
        let args = json!({"uri":uri});
        let mut tx = pool.begin().await?;
        let plan = Plan::prepare(
            &mut tx,
            agent,
            owner,
            native,
            tool,
            args.as_object().unwrap(),
            &key,
        )
        .await?
        .unwrap();
        tx.commit().await?;
        let page = plan.execute().await?;
        if tool == "file_read" {
            assert_eq!(page["content"], name);
            assert_eq!(page["etag"], "v1");
            sqlx::query("UPDATE connection_params SET param_value=$1 WHERE connection_id=$2 AND param_name='password'")
                .bind(key.encrypt("replaced")).bind(account).execute(&pool).await?;
            let mut tx = pool.begin().await?;
            let rebound = Plan::prepare(
                &mut tx,
                agent,
                owner,
                native,
                tool,
                args.as_object().unwrap(),
                &key,
            )
            .await?
            .unwrap();
            assert_ne!(plan.signature, rebound.signature);
        } else {
            assert_eq!(page["entries"][0]["name"], name);
            uri = page["entries"][0]["uri"].clone();
        }
    }
    sqlx::query(
        "INSERT INTO connections(service_id,agent_id,active,singleton_key) VALUES($1,$2,true,NULL)",
    )
    .bind(service)
    .bind(agent)
    .execute(&pool)
    .await?;
    assert!(
        roots(&mut pool.begin().await?, agent, owner, ops)
            .await?
            .is_empty()
    );
    server.abort();
    Ok(())
}

#[test]
fn the_same_uri_follows_the_entry_capabilities_and_session_grants() {
    let mut entry = Entry {
        path: "Notes.txt".into(),
        directory: false,
        size: 12,
        etag: Some("\"one\"".into()),
        mime: "text/plain".into(),
        modified: None,
        capabilities: &["info", "read", "write"],
    };
    let tools = &["file_read", "file_write", "file_create"];
    let describe = |entry: &Entry| {
        project(
            crate::app::file_share::browser::connected_descriptor("shared", entry),
            tools,
        )
    };
    let writable = describe(&entry);
    assert_eq!(
        writable["available_tools"],
        json!(["file_read", "file_write"])
    );
    entry.capabilities = &["read"];
    let read = describe(&entry);
    assert_eq!(read["uri"], writable["uri"]);
    assert_eq!(read["available_tools"], json!(["file_read"]));
    assert_eq!(
        project(writable.clone(), &["file_read"])["capabilities"],
        writable["capabilities"]
    );
}

#[test]
fn creation_preserves_native_validation_and_resolves_custom_folders() {
    for folder in [
        "document://folders/invalid/",
        "document://",
        "data://",
        "file://",
        "galaris://skill/example/",
    ] {
        assert!(!connected_creation(&json!({"path":folder})));
    }
    for folder in ["shared://", "team-share://Archive/"] {
        assert!(connected_creation(&json!({"path":folder})));
    }
}
