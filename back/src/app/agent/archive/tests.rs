use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::app::{document, skill};

static AFTER_DOCUMENT: AtomicBool = AtomicBool::new(false);

fn project_then_maybe_fail(
    db: &mut PgConnection,
    agent: i32,
) -> BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        document::project_agent_archive(db, agent).await?;
        let fail: bool =
            sqlx::query_scalar("SELECT first_name='Synthetic fail' FROM public.agents WHERE id=$1")
                .bind(agent)
                .fetch_one(db)
                .await?;
        if fail {
            AFTER_DOCUMENT.store(true, Ordering::SeqCst);
            return Err(sqlx::Error::Protocol("synthetic archive failure".into()));
        }
        Ok(())
    })
}

async fn principal(
    db: &mut PgConnection,
    tag: &str,
    privileges: &[&str],
) -> Result<(i32, String), sqlx::Error> {
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("agent-archive-{tag}@example.invalid"))
    .fetch_one(&mut *db)
    .await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("agent-archive-{tag}"))
        .fetch_one(&mut *db)
        .await?;
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(privileges)
    .execute(&mut *db)
    .await?;
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(id)
        .bind(role)
        .execute(&mut *db)
        .await?;
    let token = format!("ut_agent_archive_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO user_tokens(user_id,label,token_encrypted,token_hash,enabled)
        VALUES($1,'Synthetic Agent archive','synthetic',$2,true)",
    )
    .bind(id)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(db)
    .await?;
    Ok((id, token))
}

async fn seed_agent(
    db: &mut PgConnection,
    owner: i32,
    title: i32,
    label: &str,
    code: &str,
) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO agents(user_id,title_id,code,first_name,last_name,authorization_version)
        VALUES($1,$2,$3,$4,'Synthetic',22) RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(code)
    .bind(label)
    .fetch_one(db)
    .await
}

async fn expect(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&body).unwrap()
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_agent_archive_http_releases_code_and_revokes_derived_access_atomically()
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
    let (owner, editor) = principal(&mut tx, &format!("owner-{tag}"), &["AGENT_EDIT"]).await?;
    let (admin, global) = principal(
        &mut tx,
        &format!("root-{tag}"),
        &["AGENT_EDIT", "AGENT_MANAGE_ALL"],
    )
    .await?;
    let (_, unrelated) = principal(&mut tx, &format!("unrelated-{tag}"), &["AGENT_EDIT"]).await?;
    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id")
            .fetch_one(&mut *tx)
            .await?;
    let historical_code = format!("{}-{tag}", "é".repeat(12));
    let fail_code = format!("fail-archive-{tag}");
    let agent = seed_agent(&mut tx, owner, title, "Synthetic stable", &historical_code).await?;
    let failed = seed_agent(&mut tx, owner, title, "Synthetic fail", &fail_code).await?;
    let skill_id: i32 = sqlx::query_scalar(
        "INSERT INTO skills(code,label,owner_agent_id)
        VALUES($1,'Synthetic private',$2) RETURNING id",
    )
    .bind(format!("archive-{tag}"))
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    let failed_skill: i32 = sqlx::query_scalar(
        "INSERT INTO skills(code,label,owner_agent_id)
        VALUES($1,'Synthetic failure skill',$2) RETURNING id",
    )
    .bind(format!("failed-{tag}"))
    .bind(failed)
    .fetch_one(&mut *tx)
    .await?;
    let shared_skill: i32 = sqlx::query_scalar(
        "INSERT INTO skills(code,label)
        VALUES($1,'Synthetic shared') RETURNING id",
    )
    .bind(format!("shared-{tag}"))
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO agent_skills(agent_id,skill_id,active)
        VALUES($1,$3,true),($2,$3,true),($2,$4,true),($1,$5,true)",
    )
    .bind(agent)
    .bind(failed)
    .bind(skill_id)
    .bind(failed_skill)
    .bind(shared_skill)
    .execute(&mut *tx)
    .await?;
    let share = Uuid::new_v4();
    let doc = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO share_configs(id,resource_kind,global_access) VALUES($1,'document',2)",
    )
    .bind(share)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO documents(id,share_id,share_kind,title,owner_user_id,provider_code,resource_id,content_hash)
        VALUES($1,$2,'document','Synthetic shared note',$3,'native',$4,$5)")
        .bind(doc).bind(share).bind(admin).bind(doc.to_string()).bind(hex::encode(Sha256::digest([])))
        .execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO share_effective_access(share_id,agent_id,can_write)
        VALUES($1,$2,true),($1,$3,true)",
    )
    .bind(share)
    .bind(agent)
    .bind(failed)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let router = routes(Projections {
        lock_skills: |db| Box::pin(skill::lock_agent_assignment_catalogue(db)),
        deactivate_owned_skills: |db, id| Box::pin(skill::deactivate_owned_assignments(db, id)),
        document: project_then_maybe_fail,
    })
    .merge(super::super::management_read::routes())
    .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}/api/agents", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let delete = |id, token: &str| client.delete(format!("{origin}/{id}")).bearer_auth(token);
    let projection =
        |id| {
            sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM share_effective_access WHERE share_id=$1 AND agent_id=$2)",
    ).bind(share).bind(id).fetch_one(&pool)
        };
    let assignment = |id, skill| {
        sqlx::query_scalar::<_, bool>(
            "SELECT active FROM agent_skills WHERE agent_id=$1 AND skill_id=$2",
        )
        .bind(id)
        .bind(skill)
        .fetch_one(&pool)
    };
    let stored = |id| {
        sqlx::query_as::<_, (String, bool, Option<i32>, i32)>(
        "SELECT code,deleted_at IS NOT NULL,deleted_by,authorization_version FROM agents WHERE id=$1",
    ).bind(id).fetch_one(&pool)
    };
    expect(
        client.delete(format!("{origin}/{agent}")),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    expect(delete(agent, &unrelated), StatusCode::FORBIDDEN).await;
    expect(delete(failed, &global), StatusCode::INTERNAL_SERVER_ERROR).await;
    assert!(AFTER_DOCUMENT.load(Ordering::SeqCst));
    assert_eq!(stored(failed).await?, (fail_code, false, None, 22));
    assert!(projection(failed).await? && assignment(failed, failed_skill).await?);

    expect(delete(agent, &editor), StatusCode::NO_CONTENT).await;
    let jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM memory_automation_jobs
        WHERE kind='source_projection' AND payload->>'source_kind'='agent'
          AND payload->>'source_id'=$1 AND payload->>'action'='delete'")
        .bind(agent.to_string()).fetch_one(&pool).await?;
    assert_eq!(jobs, 1);
    let (released, archived, by, authorization_version) = stored(agent).await?;
    assert!(released.starts_with(&historical_code.chars().take(39).collect::<String>()));
    assert_ne!(released, historical_code);
    assert!(archived);
    assert_eq!(by, Some(owner));
    assert_eq!(authorization_version, 22);
    assert!(!projection(agent).await?);
    assert!(projection(failed).await?);
    assert!(!assignment(agent, skill_id).await? && !assignment(failed, skill_id).await?);
    assert!(assignment(agent, shared_skill).await?);
    expect(
        client.get(format!("{origin}/{agent}")).bearer_auth(&global),
        StatusCode::NOT_FOUND,
    )
    .await;
    expect(delete(agent, &global), StatusCode::NOT_FOUND).await;
    assert_eq!(stored(agent).await?, (released, true, Some(owner), 22));
    server.abort();
    Ok(())
}
