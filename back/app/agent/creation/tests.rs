use std::{
    sync::{
        Arc,
        atomic::{AtomicI32, Ordering},
    },
    time::Duration,
};

use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::{document, goal, services, skill};
use crate::core::params::{self, crypto::Encryption};

static REJECTED_ID: AtomicI32 = AtomicI32::new(0);

fn services_or_failure(db: &mut PgConnection, id: i32) -> BoxFuture<'_, Result<(), DbAdminError>> {
    Box::pin(async move {
        services::initialize_agent_connections(db, id).await?;
        let fail: bool =
            sqlx::query_scalar("SELECT first_name='Synthetic failure' FROM agents WHERE id=$1")
                .bind(id)
                .fetch_one(db)
                .await?;
        if fail {
            REJECTED_ID.store(id, Ordering::SeqCst);
            return Err(DbAdminError::Message("synthetic post-provisioning failure"));
        }
        Ok(())
    })
}

async fn principal(
    db: &mut PgConnection,
    tag: &str,
    privileges: &[&str],
) -> Result<(i32, String), sqlx::Error> {
    let user = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("agent-create-{tag}@example.invalid"))
    .fetch_one(&mut *db)
    .await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("agent-create-{tag}"))
        .fetch_one(&mut *db)
        .await?;
    let grants = sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(privileges)
    .execute(&mut *db)
    .await?;
    assert_eq!(grants.rows_affected(), privileges.len() as u64);
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(&mut *db)
        .await?;
    let token = format!("ut_agent_create_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO user_tokens(user_id,label,token_encrypted,token_hash,enabled)
        VALUES($1,'Synthetic agent create','synthetic',$2,true)",
    )
    .bind(user)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(db)
    .await?;
    Ok((user, token))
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
async fn postgres_agent_creation_http_is_scoped_and_atomic()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let tag = Uuid::new_v4().simple().to_string();
    let mut db = pool.begin().await?;
    let (owner, editor) = principal(&mut db, &format!("owner-{tag}"), EDIT).await?;
    let (other, reader) = principal(&mut db, &format!("reader-{tag}"), &["AGENT_ACCESS"]).await?;
    let (administrator, global) = principal(
        &mut db,
        &format!("global-{tag}"),
        &[
            "AGENT_EDIT",
            "AGENT_MANAGE_ALL",
            "TEAM_ACCESS",
            "TEAM_MEMBERS_EDIT",
        ],
    )
    .await?;
    let restricted_role: i32 =
        sqlx::query_scalar("SELECT role_id FROM assignments WHERE user_id=$1")
            .bind(owner)
            .fetch_one(&mut *db)
            .await?;
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,false)")
        .bind(administrator)
        .bind(restricted_role)
        .execute(&mut *db)
        .await?;
    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id")
            .fetch_one(&mut *db)
            .await?;
    let team: i32 = sqlx::query_scalar("INSERT INTO agent_groups(name) VALUES($1) RETURNING id")
        .bind(format!("Synthetic Agent creation {tag}"))
        .fetch_one(&mut *db)
        .await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at)
        VALUES($1,'Synthetic inference profile',now(),now()) RETURNING id",
    )
    .bind(format!("agent-create-{tag}"))
    .fetch_one(&mut *db)
    .await?;
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url)
        VALUES($1,'https://example.invalid/') RETURNING id",
    )
    .bind(format!("agent-create-{tag}"))
    .fetch_one(&mut *db)
    .await?;
    let voice: i32 = sqlx::query_scalar("INSERT INTO llms(llm_provider_id,code,llm_name,label,
        primary_capability,service_capabilities)
        VALUES($1,'synthetic','synthetic','Synthetic voice','speech','[\"speech\",\"realtime_conversation\"]') RETURNING id")
        .bind(provider).fetch_one(&mut *db).await?;
    let skill_id: i32 = sqlx::query_scalar(
        "INSERT INTO skills(code,label) VALUES($1,'Synthetic skill') RETURNING id",
    )
    .bind(format!("agent-create-{tag}"))
    .fetch_one(&mut *db)
    .await?;
    let share = Uuid::new_v4();
    let doc = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO share_configs(id,resource_kind,global_access) VALUES($1,'document',2)",
    )
    .bind(share)
    .execute(&mut *db)
    .await?;
    sqlx::query("INSERT INTO documents(id,share_id,share_kind,title,owner_user_id,provider_code,resource_id,content_hash)
        VALUES($1,$2,'document','Synthetic shared note',$3,'native',$4,$5)")
        .bind(doc).bind(share).bind(owner).bind(doc.to_string()).bind(hex::encode(Sha256::digest([])))
        .execute(&mut *db).await?;
    let reused_code = format!("reused-{tag}");
    let archived: i32 = sqlx::query_scalar(
        "INSERT INTO agents(user_id,title_id,code,first_name,last_name,deleted_at)
        VALUES($1,$2,$3,'Synthetic archive','',now()) RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(&reused_code)
    .fetch_one(&mut *db)
    .await?;
    db.commit().await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic agent creation passphrase for integration tests".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false)?);
    let signing_key = params::auth_key(&pool, &encryption).await?;
    let restricted = encode(
        &Header::default(),
        &json!({
            "sub":format!("agent-create-global-{tag}@example.invalid"),
            "user_id":administrator, "role_id":restricted_role,
            "exp":chrono::Utc::now().timestamp()+120,
        }),
        &EncodingKey::from_secret(signing_key.as_bytes()).expect("valid test signing key"),
    )?;
    let initializers = Initializers {
        skills: |db, id| {
            Box::pin(async move {
                skill::initialize_agent_assignments(db, id)
                    .await
                    .map_err(Into::into)
            })
        },
        retrospective: |tx, actor, id, headers| {
            Box::pin(goal::ensure_weekly_retrospective(tx, actor, id, headers))
        },
        document: document::initialize_agent_document_access,
        services: services_or_failure,
        agent_team: document::project_agent_team_access,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}/api/agents", listener.local_addr()?);
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            super::routes(initializers)
                .merge(super::super::management_read::routes())
                .with_state(AppState {
                    pool,
                    secure_cookies: false,
                    encryption: Some(encryption),
                    shutdown: CancellationToken::new(),
                }),
        )
        .await
    });
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let add = |token: &str, body: Value| client.post(&origin).bearer_auth(token).json(&body);
    let code = format!("agent-{tag}");
    let body =
        json!({"title_id":title,"first_name":"Émile","code":format!(" {code} "),"last_name":null});
    expect(client.post(&origin).json(&body), StatusCode::UNAUTHORIZED).await;
    expect(add(&reader, body.clone()), StatusCode::FORBIDDEN).await;
    expect(
        add(
            &restricted,
            json!({"title_id":title,"first_name":"Synthetic","code":code,"user_id":other}),
        ),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect(
        add(
            &editor,
            json!({"title_id":title,"first_name":"Synthetic","code":code,"user_id":other}),
        ),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect(
        add(
            &editor,
            json!({"title_id":title,"first_name":"Synthetic","code":code,"team_ids":[team]}),
        ),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect(
        add(
            &global,
            json!({"title_id":title,"first_name":"Synthetic","code":code,"agent_driver":"hermes"}),
        ),
        StatusCode::BAD_REQUEST,
    )
    .await;
    expect(
        add(
            &editor,
            json!({"title_id":title,"first_name":"Synthetic","code":code,"fallback_profile_id":-1}),
        ),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let mut missing = body.clone();
    missing["work_harness_id"] = json!(uuid::Uuid::new_v4());
    expect(add(&editor, missing), StatusCode::NOT_FOUND).await;
    expect(add(&editor, json!({"title_id":title,"first_name":"Synthetic","code":code,"authorization_version":7})), StatusCode::UNPROCESSABLE_ENTITY).await;
    expect(
        add(
            &editor,
            json!({"title_id":title,"first_name":"Synthetic","code":code,"personality":null}),
        ),
        StatusCode::CONFLICT,
    )
    .await;

    let created = expect(add(&editor, body.clone()), StatusCode::CREATED).await;
    let id = created["id"].as_i64().unwrap() as i32;
    let jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM memory_automation_jobs
        WHERE kind='source_projection' AND payload->>'source_kind'='agent'
          AND payload->>'source_id'=$1 AND payload->>'action'='upsert'")
        .bind(id.to_string()).fetch_one(&pool).await?;
    assert_eq!(jobs, 1);
    assert_eq!(created["code"], code);
    assert_eq!(created["user_id"], owner);
    assert_eq!(created["is_owner"], true);
    assert_eq!(created["last_name"], "");
    assert_eq!(created["agent_driver"], "internal");
    assert_eq!(created.get("work_harness_id"), Some(&Value::Null));

    let endpoint = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO public.harnesses
        (id,name,provider_code,driver_code,enabled,model,base_url)
        VALUES ($1,$2,'openai_messages','openai_messages',true,'synthetic-model','https://example.invalid/v1')")
        .bind(endpoint).bind(format!("Synthetic {endpoint}")).execute(&pool).await?;
    let external = expect(add(&editor, json!({
        "title_id":title,"first_name":"Synthetic","code":format!("ext-{tag}"),"work_harness_id":endpoint
    })), StatusCode::CREATED).await;
    assert_eq!(external["agent_driver"], "openai_messages");
    assert_eq!(external["work_harness_id"], json!(endpoint));
    assert_eq!(created["profile_id"], Value::Null);
    assert_eq!(
        expect(
            client.get(format!("{origin}/{id}")).bearer_auth(&editor),
            StatusCode::OK
        )
        .await,
        created
    );
    expect(add(&editor, body), StatusCode::BAD_REQUEST).await;
    let assigned: Option<bool> =
        sqlx::query_scalar("SELECT active FROM agent_skills WHERE skill_id=$1 AND agent_id=$2")
            .bind(skill_id)
            .bind(id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(assigned, None);
    let global_access: bool = sqlx::query_scalar(
        "SELECT can_write FROM share_effective_access WHERE share_id=$1 AND agent_id=$2",
    )
    .bind(share)
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert!(global_access);
    let services: Vec<String> = sqlx::query_scalar(
        "SELECT s.code FROM services s JOIN connections c ON c.service_id=s.id
        WHERE c.agent_id=$1 AND c.singleton_key=0 AND c.active ORDER BY s.code",
    )
    .bind(id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        services,
        [
            "agent",
            "browser",
            "calendar",
            "chat",
            "contact",
            "document",
            "file_sharing",
            "galaris",
            "goal",
            "memory",
            "multimedia",
            "process",
            "project",
            "service",
            "skills",
            "work"
        ]
    );
    let inactive: Vec<String> = sqlx::query_scalar(
        "SELECT s.code FROM services s JOIN connections c ON c.service_id=s.id
         WHERE c.agent_id=$1 AND NOT c.active ORDER BY s.code",
    )
    .bind(id)
    .fetch_all(&pool)
    .await?;
    if std::env::var("SSH_EXECUTOR_ENABLED").as_deref() == Ok("false") {
        assert_eq!(inactive, ["lab"]);
    } else {
        assert_eq!(inactive, ["console", "lab"]);
    }
    let goal: (bool, bool, bool) = sqlx::query_as("SELECT g.status='ACTIVE', d.owner_agent_id=g.agent_id,
        p.next_at>now() AND p.valid_until IS NULL FROM goals g JOIN documents d ON d.id=g.tracking_document_id
        JOIN goal_calendar_plans p ON p.goal_id=g.id WHERE g.agent_id=$1 AND g.is_weekly_retrospective AND g.deleted_at IS NULL")
        .bind(id).fetch_one(&pool).await?;
    assert_eq!(goal, (true, true, true));

    let rich = json!({"title_id":title,"first_name":"Synthetic next","code":reused_code,"user_id":other,
        "team_ids":[team,team],"profile_id":profile,"agent_driver":" CLAUDE_Embedded ",
        "personality":"<p>Synthetic <strong>style</strong></p>",
        "voice":format!(" realtime:0{voice}:Quiet+Tone%2fV2 ")});
    let mut fault = rich.clone();
    fault["first_name"] = json!("Synthetic failure");
    expect(
        add(&global, fault).header("x-editorial-profile-version", "1"),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await;
    let rejected = REJECTED_ID.load(Ordering::SeqCst);
    assert!(
        rejected > 0,
        "the failure must occur after all required writes"
    );
    let durable: (i64, i64, i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT
        (SELECT count(*) FROM agents WHERE id=$1),
        (SELECT count(*) FROM connections WHERE agent_id=$1),
        (SELECT count(*) FROM agent_teams WHERE agent_id=$1),
        (SELECT count(*) FROM agent_skills WHERE agent_id=$1),
        (SELECT count(*) FROM share_effective_access WHERE agent_id=$1),
        (SELECT count(*) FROM goals WHERE agent_id=$1),
        (SELECT count(*) FROM documents WHERE owner_agent_id=$1)",
    )
    .bind(rejected)
    .fetch_one(&pool)
    .await?;
    assert_eq!(durable, (0, 0, 0, 0, 0, 0, 0));
    let archive_code = || {
        sqlx::query_scalar::<_, String>("SELECT code FROM agents WHERE id=$1")
            .bind(archived)
            .fetch_one(&pool)
    };
    assert_eq!(archive_code().await?, reused_code);
    let create = || {
        add(&global, rich.clone())
            .header("x-editorial-profile-version", "1")
            .send()
    };
    let (left, right) = tokio::join!(create(), create());
    let (left, right) = (left?, right?);
    let (winner, loser) = if left.status() == StatusCode::CREATED {
        (left, right)
    } else {
        (right, left)
    };
    assert_eq!(loser.status(), StatusCode::BAD_REQUEST);
    assert_eq!(winner.status(), StatusCode::CREATED);
    let transferred: Value = winner.json().await?;
    assert_eq!(transferred["is_owner"], false);
    assert_eq!(transferred["user_id"], other);
    assert_eq!(transferred["team_ids"], json!([team]));
    assert_eq!(transferred["profile"]["id"], profile);
    assert_eq!(
        transferred["voice"],
        format!("realtime:{voice}:Quiet%2BTone%2FV2")
    );
    assert_eq!(
        transferred["personality"],
        "<p>Synthetic <strong>style</strong></p>"
    );
    assert_eq!(transferred["agent_driver"], "claude_embedded");
    let new_id = transferred["id"].as_i64().unwrap() as i32;
    let creator: Option<i32> = sqlx::query_scalar("SELECT created_by FROM agents WHERE id=$1")
        .bind(new_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(creator, Some(administrator));
    assert_ne!(archive_code().await?, reused_code);
    server.abort();
    Ok(())
}
