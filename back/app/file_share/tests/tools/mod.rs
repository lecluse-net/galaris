use super::*;
use crate::app::file_share::test_support;
use crate::app::file_share::locator::Entry;
use axum::{
    Router,
    http::{Method, Uri},
    response::{IntoResponse, Response},
};

async fn dav(
    axum::extract::State(version): axum::extract::State<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
    method: Method,
    uri: Uri,
    headers: axum::http::HeaderMap,
    content: axum::body::Bytes,
) -> Response {
    let path = uri.path();
    if method == Method::PUT {
        assert_eq!(headers["if-match"], "\"v1\"");
        if path.ends_with("/Archive/Notes%20A.txt") {
            assert_eq!(content, "Flint and stone");
        } else {
            assert!(path.ends_with("/Archive/Copy.txt"), "{path}");
            assert_eq!(content, "Flint");
        }
        return ([("etag", "\"v2\"")], "").into_response();
    }
    if method == Method::GET {
        assert!(path.ends_with("/Archive/Notes%20A.txt"));
        return ([("etag", "\"v1\"")], "Flint").into_response();
    }
    assert_eq!(method.as_str(), "PROPFIND");
    let current = if path.ends_with("/Archive/Copy.txt") {
        version.load(std::sync::atomic::Ordering::SeqCst)
    } else { 1 };
    if current == 0 {
        return axum::http::StatusCode::NOT_FOUND.into_response();
    }
    let row = |path: &str, directory| {
        let collection = if directory { "<collection/>" } else { "" };
        format!(
            "<response><href>{path}</href><propstat><prop><resourcetype>{collection}</resourcetype><getetag>&quot;v{current}&quot;</getetag></prop><status>HTTP/1.1 200 OK</status></propstat></response>"
        )
    };
    let mut items = row(path, !path.ends_with(".txt"));
    if headers["depth"] == "1" && path.ends_with("/fixture") {
        items.push_str(&row(&format!("{path}/Archive"), true));
    } else if headers["depth"] == "1" && path.ends_with("/Archive") {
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
    let (owner, _) = test_support::user(&pool, &["FILE_ACCESS", "PERMISSION_DECIDE"]).await;
    let (other, _) = test_support::user(&pool, &["FILE_ACCESS"]).await;
    let agent = test_support::agent(&pool, owner).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let version = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(1));
    let remote_version = version.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(dav).with_state(remote_version))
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
        .bind(json!({"service":option_env!("WEB_DAV_PROTOCOL").expect("WebDAV fixture"),"base_url":base,"param_map":{"login":"login","password":"password"}}))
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
    let text_args = json!({"uri":uri,"mode":"text","query":"FLINT","max_results":501});
    let mut tx = pool.begin().await?;
    let text = Plan::prepare(
        &mut tx,
        agent,
        owner,
        native,
        "file_search",
        text_args.as_object().unwrap(),
        &key,
    )
    .await?
    .unwrap();
    tx.commit().await?;
    let found = text.execute().await?;
    assert_eq!(found["mode"], "text");
    assert_eq!(found["hits"][0]["excerpt"], "Flint");
    assert_eq!(
        found["hits"][0]["resource"]["uri"],
        "test-dav://Archive/Notes%20A.txt"
    );
    let args = json!({"uri":uri,"recursive":true,"max_entries":700});
    let mut tx = pool.begin().await?;
    let list = Plan::prepare(
        &mut tx,
        agent,
        owner,
        native,
        "file_list",
        args.as_object().unwrap(),
        &key,
    )
    .await?
    .unwrap();
    tx.commit().await?;
    assert_eq!(
        list.execute().await?["entries"][1]["uri"],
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
            assert_eq!(page["etag"], "\"v1\"");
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
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
        SELECT a.role_id,p.id FROM assignments a CROSS JOIN privileges p WHERE a.user_id=$1 AND p.code='FILE_EDIT'")
        .bind(owner).execute(&pool).await?;
    let append = json!({"uri":"test-dav://Archive/Notes%20A.txt","content":" and stone"});
    assert!(connected_change(&append));
    for op in [caps::FileChange::Write, caps::FileChange::Edit] {
        let mut args = append.clone();
        if op == caps::FileChange::Edit {
            args["start_line"] = json!(1);
            args["end_line"] = json!(1);
        }
        let mut tx = pool.begin().await?;
        assert!(matches!(
            Change::prepare(&mut tx, agent, owner, Some(op), &args, &key).await,
            Err(InferenceError::InvalidRequest(_))
        ));
        for tag in ["\"old\"", "\"v1\""] {
            args["expected_etag"] = json!(tag);
            let change = Change::prepare(&mut tx, agent, owner, Some(op), &args, &key).await?;
            assert_eq!(change.proof()["etag"], tag);
            assert_eq!(change.stage().await.is_ok(), tag == "\"v1\"");
        }
    }
    for stale in [true, false] {
        let mut args = append.clone();
        if stale {
            args["expected_etag"] = json!("\"old\"");
        }
        let mut tx = pool.begin().await?;
        let change = Change::prepare(
            &mut tx,
            agent,
            owner,
            Some(caps::FileChange::Append),
            &args,
            &key,
        )
        .await?;
        tx.commit().await?;
        let ready = change.stage().await;
        if stale {
            assert!(ready.is_err());
        } else {
            let mut started = false;
            let result = ready?.execute(&mut started).await?;
            assert!(started);
            assert_eq!(result["etag"], "\"v2\"");
        }
    }
    let second: i32 = sqlx::query_scalar("WITH target AS (
        INSERT INTO services(code,label,description,connection_schema,file_share_config)
        SELECT 'other-dav','Other','',connection_schema,file_share_config FROM services WHERE id=$1 RETURNING id)
        INSERT INTO connections(service_id,agent_id,active) SELECT id,$2,true FROM target RETURNING id")
        .bind(service).bind(agent).fetch_one(&pool).await?;
    sqlx::query(
        "INSERT INTO connection_params(connection_id,param_name,param_value)
        SELECT $1,param_name,param_value FROM connection_params WHERE connection_id=$2",
    )
    .bind(second)
    .bind(account)
    .execute(&pool)
    .await?;
    let args = json!({"source":append["uri"],"destination":"other-dav://Archive/Copy.txt","overwrite":true});
    let mut tx = pool.begin().await?;
    // Reconstruct the proposal from the caller's original arguments after
    // reservation. Only the encrypted authorization knows the prior version.
    use crate::app::services::{service_change, team_directory::approval};
    sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
         VALUES($1,'file_copy',true,'enabled')")
        .bind(native.1).execute(&mut *tx).await?;
    let op = caps::ServiceChange::File(caps::FileChange::Copy);
    let permit = service_change::grant(&mut tx, agent, op).await?;
    let operation = uuid::Uuid::new_v4();
    let original = approval::DirectoryApprovalProposal {
        agent_id: agent,
        scope: permit.scope,
        operation_id: operation,
        context: approval::DeepContext {
            session_id: uuid::Uuid::new_v4(),
            submission_id: uuid::Uuid::new_v4(),
            room_id: uuid::Uuid::new_v4(),
            requester_user_id: owner,
        }.into(),
        arguments: approval::DirectoryApprovalInput::Service(
            service_change::Request::new(op, args.clone(), permit.hash, operation)?,
        ),
    };
    let plan = Box::pin(original.copy_plan(&mut tx, &key)).await?;
    tx.commit().await?;
    let mut proposed = original.clone();
    proposed.bind_copy(plan.observe_copy().await?)?;
    let mut tx = pool.begin().await?;
    let ticket = Box::pin(approval::reserve(&mut tx, &key, &proposed)).await?;
    assert_eq!(ticket.status, approval::ApprovalStatus::Approved);
    tx.commit().await?;
    version.store(2, std::sync::atomic::Ordering::SeqCst);
    let mut tx = pool.begin().await?;
    assert_eq!(Box::pin(approval::reserve(&mut tx, &key, &original)).await?, ticket);
    let job = Box::pin(approval::dispatch::start(&mut tx, &key, original, ticket.id)).await?;
    tx.commit().await?;
    let stopped = Box::pin(job.execute(&pool, &key, tokio_util::sync::CancellationToken::new())).await;
    assert!(matches!(stopped, Err(InferenceError::InvalidRequest(_))));
    let mut tx = pool.begin().await?;
    let mut change = Change::prepare(
        &mut tx,
        agent,
        owner,
        Some(caps::FileChange::Copy),
        &args,
        &key,
    )
    .await?;
    assert_eq!(change.proof()["destination"]["connection"], second);
    tx.commit().await?;
    for previous in [0, 1] {
        let mut tx = pool.begin().await?;
        let mut stale = Change::prepare(
            &mut tx, agent, owner, Some(caps::FileChange::Copy), &args, &key,
        ).await?;
        tx.commit().await?;
        version.store(previous, std::sync::atomic::Ordering::SeqCst);
        let observed = stale.observe_copy().await?;
        version.store(2, std::sync::atomic::Ordering::SeqCst);
        stale.bind_copy(observed)?;
        assert!(matches!(stale.stage().await, Err(InferenceError::InvalidRequest(_))));
    }
    version.store(1, std::sync::atomic::Ordering::SeqCst);
    let observed = change.observe_copy().await?;
    change.bind_copy(observed)?;
    let mut started = false;
    assert_eq!(
        change.stage().await?.execute(&mut started).await?["uri"],
        args["destination"]
    );
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(second)
        .execute(&pool)
        .await?;
    assert!(
        Change::prepare(
            &mut pool.begin().await?,
            agent,
            owner,
            Some(caps::FileChange::Copy),
            &args,
            &key
        )
        .await
        .is_err()
    );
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

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_connected_blob_mutations_use_issued_keys_and_keep_account_checks()
-> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    crate::core::tls::install_default();
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let (owner, _) = test_support::user(&pool, &["FILE_ACCESS", "FILE_EDIT"]).await;
    let (other, _) = test_support::user(&pool, &["FILE_ACCESS", "FILE_EDIT"]).await;
    let agent = test_support::agent(&pool, owner).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let writes = Arc::new(AtomicUsize::new(0));
    let calls = writes.clone();
    let peer = Router::new().fallback(
        move |method: Method, uri: Uri, headers: axum::http::HeaderMap, body: axum::body::Bytes| {
            let calls = calls.clone();
            async move {
                if uri.path() == "/api/auth/sign-in" {
                    assert_eq!(method, Method::POST);
                    return ([("set-cookie", "session=fixture; Path=/")], "").into_response();
                }
                assert_eq!(headers["cookie"], "session=fixture");
                if uri.path() == "/graphql" {
                    assert_eq!(method, Method::POST);
                    let body = std::str::from_utf8(&body).unwrap();
                    assert!(body.contains("setBlob(workspaceId: \\\"team\\\""));
                    assert!(body.contains("variables.blob"));
                    assert!(body.contains("Synthetic blob body"));
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    return axum::Json(json!({"data":{"setBlob":format!("key?#{n}")}}))
                        .into_response();
                }
                assert_eq!(method, Method::GET);
                assert_eq!(uri.path(), "/api/workspaces/team/blobs/key%3F%230");
                ([("content-type", "text/plain")], "Synthetic blob body").into_response()
            }
        },
    );
    let server = tokio::spawn(async move { axum::serve(listener, peer).await.unwrap() });
    let key = Encryption::from_master_key(
        Some("synthetic cloud testing key for local fixtures"),
        false,
    )?;
    let account: i32 = sqlx::query_scalar(
        "WITH service AS (INSERT INTO services(code,label,description,connection_schema,file_share_config)
            VALUES('test-blob','Blob','','{\"params\":{\"email\":{\"type\":\"string\"},\"password\":{\"type\":\"password\"}}}',$1) RETURNING id)
         INSERT INTO connections(service_id,agent_id,active) SELECT id,$2,true FROM service RETURNING id")
        .bind(json!({"service":"affine","base_url":base,"param_map":{"email":"email","password":"password"}}))
        .bind(agent).fetch_one(&pool).await?;
    sqlx::query(
        "INSERT INTO connection_params(connection_id,param_name,param_value) VALUES
        ($1,'email','fixture@example.test'),($1,'password',$2)",
    )
    .bind(account)
    .bind(key.encrypt("synthetic"))
    .execute(&pool)
    .await?;
    let create =
        json!({"path":"test-blob://team/","name":"notes.txt","content":"Synthetic blob body"});
    assert!(matches!(
        Change::prepare(&mut pool.begin().await?, agent, other, None, &create, &key).await,
        Err(DENIED)
    ));
    let uri = "test-blob://team/key%3F%230";
    let stale = json!({"uri":uri,"expected_etag":"stale","content":"Synthetic blob body"});
    for (n, (operation, args)) in [
        (None, create.clone()),
        (
            Some(caps::FileChange::Write),
            json!({"uri":uri,"content":"Synthetic blob body"}),
        ),
        (
            Some(caps::FileChange::Write),
            json!({
                "uri":format!("test-blob://{base}/api/workspaces/team/blobs/key%3F%230"),
                "content":"Synthetic blob body"
            }),
        ),
        (
            Some(caps::FileChange::Copy),
            json!({"source":uri,"destination":"test-blob://team","name":"copy.txt"}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut tx = pool.begin().await?;
        let change = Change::prepare(&mut tx, agent, owner, operation, &args, &key).await?;
        assert_eq!(change.proof()["connection"], account);
        tx.commit().await?;
        let mut started = false;
        let result = change.stage().await?.execute(&mut started).await?;
        assert!(started);
        assert_eq!(result["uri"], format!("test-blob://team/key%3F%23{n}"));
        assert_eq!(result["size"], "Synthetic blob body".len());
    }
    let change = Change::prepare(
        &mut pool.begin().await?,
        agent,
        owner,
        Some(caps::FileChange::Write),
        &stale,
        &key,
    )
    .await?;
    assert!(matches!(change.stage().await, Err(INVALID)));
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(&pool)
        .await?;
    assert!(
        Change::prepare(&mut pool.begin().await?, agent, owner, None, &create, &key)
            .await
            .is_err()
    );
    assert_eq!(writes.load(Ordering::SeqCst), 4);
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
