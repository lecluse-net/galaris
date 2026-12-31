use crate::app::work::lock_process_origin;
use super::{ProcessResult, resolve_process_await};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

async fn parent_work(tx: &mut PgConnection) -> Result<(Uuid, i32, i32), sqlx::Error> {
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await?,
        "rust_test"
    );
    let parent = Uuid::new_v4();
    let (agent, owner): (i32, i32) = sqlx::query_as(
        "WITH owner AS (
             INSERT INTO users(email,hashed_password,is_active,language)
             VALUES($1,'synthetic',true,'fr') RETURNING id
         ), title AS (
             INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id
         )
         INSERT INTO agents(code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Synthetic','Operator' FROM owner,title RETURNING id,user_id",
    )
    .bind(format!("{parent}@example.invalid"))
    .bind(format!("wait-{parent}"))
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO work(id,agent_id,label,status,ai,cost,paused,data)
         VALUES($1,$2,'Waiting','DISPATCH',true,0,true,$3)",
    )
    .bind(parent)
    .bind(agent)
    .bind(json!({"pause_reasons":["await"],"language":"fr"}))
    .execute(&mut *tx)
    .await?;
    Ok((parent, agent, owner))
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_process_origin_distinguishes_new_dispatch_from_read_only_replay()
-> Result<(), Box<dyn std::error::Error>> {
    let mut db =
        PgConnection::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let mut tx = db.begin().await?;
    let (parent, agent, owner) = parent_work(&mut tx).await?;
    let (foreign, other, _) = parent_work(&mut tx).await?;
    let mut roles = Vec::new();
    for privilege in ["WORK_ACCESS", "WORK_EDIT"] {
        let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
            .bind(format!("scope-{}", Uuid::new_v4()))
            .fetch_one(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,false)")
            .bind(owner)
            .bind(role)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO role_privileges(role_id,privilege_id)
             SELECT $1,id FROM privileges WHERE code=$2",
        )
        .bind(role)
        .bind(privilege)
        .execute(&mut *tx)
        .await?;
        roles.push(Some(role));
    }
    let reader = roles[0];
    let editor = roles[1];
    assert!(!lock_process_origin(&mut tx, owner, reader, parent, agent, false).await?);
    assert!(lock_process_origin(&mut tx, owner, editor, parent, agent, false).await?);
    assert!(!lock_process_origin(&mut tx, owner, editor, foreign, other, false).await?);
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
         SELECT $1,id FROM privileges WHERE code='AGENT_MANAGE_ALL'",
    )
    .bind(editor)
    .execute(&mut *tx)
    .await?;
    assert!(lock_process_origin(&mut tx, owner, editor, foreign, other, false).await?);
    assert!(!lock_process_origin(&mut tx, owner, editor, foreign, agent, false).await?);
    for change in [
        r#"data='{"pause_reasons":["await","user"]}'"#,
        r#"data='{"pause_reasons":["await"],"awaiting_reply":{"kind":"process"}}'"#,
        "data='{}',paused=false,cancel_requested=true",
        "cancel_requested=false,status='SUCCESS'",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE work SET {change} WHERE id=$1")))
            .bind(parent)
            .execute(&mut *tx)
            .await?;
        assert!(!lock_process_origin(&mut tx, owner, editor, parent, agent, false).await?);
        assert!(lock_process_origin(&mut tx, owner, reader, parent, agent, true).await?);
    }
    sqlx::query("UPDATE work SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(parent)
        .execute(&mut *tx)
        .await?;
    assert!(!lock_process_origin(&mut tx, owner, editor, parent, agent, true).await?);
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_process_await_consolidates_once_after_the_last_result()
-> Result<(), Box<dyn std::error::Error>> {
    let mut db =
        PgConnection::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let mut tx = db.begin().await?;
    let (parent, agent, _) = parent_work(&mut tx).await?;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let success = Uuid::new_v4();
    let cancelled = Uuid::new_v4();
    for (child, run) in [(first, success), (second, cancelled)] {
        sqlx::query(
            "INSERT INTO work(id,agent_id,label,status,ai,cost,paused,parent_id,source_work_id,data)
             VALUES($1,$2,'Await','DISPATCH',false,0,true,$3,$3,$4)",
        )
        .bind(child)
        .bind(agent)
        .bind(parent)
        .bind(json!({"language":"fr","pause_reasons":["await"],
            "awaiting_reply":{"kind":"process","run_id":run}}))
        .execute(&mut *tx)
        .await?;
    }
    let result = |child, run, status: &str| ProcessResult {
        run,
        child,
        label: "Mesure".into(),
        status: status.into(),
        output: Some(json!({"texte":"réussi"})),
        error: None,
    };
    resolve_process_await(&mut tx, result(first, cancelled, "error")).await?;
    resolve_process_await(&mut tx, result(first, success, "running")).await?;
    resolve_process_await(&mut tx, result(first, success, "success")).await?;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT paused FROM work WHERE id=$1")
            .bind(parent)
            .fetch_one(&mut *tx)
            .await?
    );
    resolve_process_await(&mut tx, result(second, cancelled, "cancelled")).await?;
    resolve_process_await(&mut tx, result(first, success, "error")).await?;
    for (child, run, phase) in [(first, success, "SUCCESS"), (second, cancelled, "ERROR")] {
        let (status, paused, data): (String, bool, Value) =
            sqlx::query_as("SELECT status::text,paused,data FROM work WHERE id=$1")
                .bind(child)
                .fetch_one(&mut *tx)
                .await?;
        assert_eq!(status, phase);
        assert!(!paused && data.get("pause_reasons").is_none());
        assert_eq!(data["resolved_by_work_id"], format!("process:{run}"));
        assert_eq!(data["fanned_in"], true);
    }
    let (paused, data): (bool, Value) = sqlx::query_as("SELECT paused,data FROM work WHERE id=$1")
        .bind(parent)
        .fetch_one(&mut *tx)
        .await?;
    assert!(!paused);
    assert_eq!(data["collab_rounds"], 1);
    let context = data["collab_context"].as_str().unwrap();
    assert_eq!(context.matches("réussi").count(), 1);
    assert!(context.contains("Erreur : cancelled"));
    tx.rollback().await?;
    Ok(())
}
