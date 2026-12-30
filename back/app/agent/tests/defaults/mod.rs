use std::sync::atomic::{AtomicI32, Ordering};

use futures_util::future::BoxFuture;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::*;
use crate::app::{document, services, skill};

static REJECTED_ID: AtomicI32 = AtomicI32::new(0);

fn unavailable(_: &mut PgConnection, _: i32) -> BoxFuture<'_, Result<(), DbAdminError>> {
    Box::pin(async {
        Err(DbAdminError::Message(
            "synthetic unavailable administrative capability",
        ))
    })
}

fn test_baseline_services(
    db: &mut PgConnection,
    agent: i32,
) -> BoxFuture<'_, Result<(), DbAdminError>> {
    // Test the transaction with real account writes. These eight baseline
    // accounts are NOT the administrative port and are never wired as such.
    Box::pin(services::ensure_mandatory_connections(db, agent))
}

fn failed_projection(db: &mut PgConnection, agent: i32) -> BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        document::initialize_agent_document_access(db, agent).await?;
        REJECTED_ID.store(agent, Ordering::SeqCst);
        Err(sqlx::Error::Protocol(
            "synthetic failed assistant projection".into(),
        ))
    })
}

fn test_effects() -> Effects {
    Effects {
        administrative_services: test_baseline_services,
        initial_skills: |db, agent| Box::pin(skill::initialize_galaris_agent_skills(db, agent)),
        document: document::initialize_agent_document_access,
    }
}

#[test]
fn bundled_assistant_portrait_is_normalized_to_a_bounded_jpeg() {
    let bytes = bundled_avatar().unwrap();
    assert!(bytes.starts_with(b"\xff\xd8\xff"));
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).unwrap();
    assert_eq!((image.width(), image.height()), (500, 500));
}

async fn user(
    db: &mut PgConnection,
    tag: &str,
    active: bool,
    pending: bool,
) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active,invitation_pending)
         VALUES($1,'synthetic',$2,$3) RETURNING id",
    )
    .bind(format!("assistant-bootstrap-{tag}@example.invalid"))
    .bind(active)
    .bind(pending)
    .fetch_one(db)
    .await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_galaris_proposal_is_atomic_and_never_recreated()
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
    let initial_marker =
        sqlx::query_scalar::<_, Option<String>>("SELECT value FROM params WHERE name=$1")
            .bind(PARAMETER)
            .fetch_optional(&mut *db)
            .await?;
    assert!(
        initial_marker
            .as_ref()
            .is_none_or(|value| value.as_ref().is_none_or(String::is_empty))
    );
    let inactive = user(&mut db, &format!("inactive-{tag}"), false, false).await?;
    let pending = user(&mut db, &format!("pending-{tag}"), true, true).await?;
    let without_role = user(&mut db, &format!("no-role-{tag}"), true, false).await?;
    let manager = user(&mut db, &format!("manager-{tag}"), true, false).await?;
    let later = user(&mut db, &format!("later-{tag}"), true, false).await?;
    let users = [inactive, pending, without_role, manager, later];
    let assign_admin = "INSERT INTO assignments(user_id,role_id,is_default)
        SELECT owner.user_id,r.id,true FROM unnest($1::integer[]) owner(user_id)
        CROSS JOIN roles r WHERE r.code='admin'";
    let roles = sqlx::query(assign_admin)
        .bind(&users[..2])
        .execute(&mut *db)
        .await?;
    assert_eq!(roles.rows_affected(), 2);
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO titles(label,gender) VALUES('Synthetic bootstrap','M') RETURNING id",
    )
    .fetch_one(&mut *db)
    .await?;
    let selected_title: i32 = sqlx::query_scalar("SELECT id FROM titles ORDER BY id LIMIT 1")
        .fetch_one(&mut *db)
        .await?;
    let occupied: Vec<i32> = sqlx::query_scalar("INSERT INTO agents(user_id,title_id,code,first_name,last_name,deleted_at)
        VALUES($1,$2,'galaris','Historical code','',now()),($1,$2,'galaris-2','Human code','',NULL) RETURNING id")
        .bind(without_role).bind(title).fetch_all(&mut *db).await?;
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
        .bind(doc).bind(share).bind(without_role).bind(doc.to_string()).bind(hex::encode(Sha256::digest([])))
        .execute(&mut *db).await?;
    db.commit().await?;

    let crate::core::websocket::Wakeup::Observer(_, connected) = crate::core::store::wakeup()
        else { unreachable!() };
    connected(&pool, true);
    assert!(!already_proposed(&pool).await?);
    assert_eq!(
        reconcile(&pool, test_effects()).await?,
        Outcome::NoEligibleManager
    );
    let granted = sqlx::query(assign_admin)
        .bind(&users[3..])
        .execute(&pool)
        .await?;
    assert_eq!(granted.rows_affected(), 2);
    let read_marker = || {
        sqlx::query_scalar::<_, Option<String>>("SELECT value FROM params WHERE name=$1")
            .bind(PARAMETER)
            .fetch_optional(&pool)
    };
    let proposals = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM agents WHERE code='galaris-3'")
            .fetch_one(&pool)
    };
    assert!(matches!(
        reconcile(
            &pool,
            Effects {
                administrative_services: unavailable,
                ..test_effects()
            }
        )
        .await,
        Err(DbAdminError::Message(
            "synthetic unavailable administrative capability"
        ))
    ));
    assert_eq!(read_marker().await?, initial_marker);
    assert_eq!(proposals().await?, 0);

    let bad = reconcile(
        &pool,
        Effects {
            document: failed_projection,
            ..test_effects()
        },
    )
    .await;
    assert!(matches!(
        bad,
        Err(DbAdminError::Database(sqlx::Error::Protocol(_)))
    ));
    assert_eq!(read_marker().await?, initial_marker);
    let rejected = REJECTED_ID.load(Ordering::SeqCst);
    assert!(rejected > 0);
    let residue: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT
        (SELECT count(*) FROM agents WHERE id=$1),
        (SELECT count(*) FROM connections WHERE agent_id=$1),
        (SELECT count(*) FROM agent_skills WHERE agent_id=$1),
        (SELECT count(*) FROM share_effective_access WHERE agent_id=$1)",
    )
    .bind(rejected)
    .fetch_one(&pool)
    .await?;
    assert_eq!(residue, (0, 0, 0, 0));
    assert!(!already_proposed(&pool).await?);

    let (a, b) = tokio::join!(
        reconcile(&pool, test_effects()),
        reconcile(&pool, test_effects())
    );
    let id = match (a?, b?) {
        (Outcome::Proposed(id), Outcome::AlreadyProposed)
        | (Outcome::AlreadyProposed, Outcome::Proposed(id)) => id,
        other => panic!("a single assistant should commit: {other:?}"),
    };
    assert_eq!(read_marker().await?, Some(Some(id.to_string())));
    assert_eq!(proposals().await?, 1);
    assert!(already_proposed(&pool).await?);
    let persisted: (String, i32, i32, String, bool) = sqlx::query_as(
        "SELECT code,user_id,title_id,agent_driver,octet_length(avatar)>0 FROM agents WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        persisted,
        (
            "galaris-3".into(),
            manager,
            selected_title,
            "internal".into(),
            true
        )
    );
    let enabled: Vec<String> = sqlx::query_scalar(
        "SELECT s.code FROM agent_skills a JOIN skills s ON s.id=a.skill_id
        WHERE a.agent_id=$1 AND a.active ORDER BY s.code",
    )
    .bind(id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        enabled,
        [
            "galaris-knowledge",
            "galaris-lab",
            "galaris-plugin-development"
        ]
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT can_write FROM share_effective_access WHERE share_id=$1 AND agent_id=$2"
        )
        .bind(share)
        .bind(id)
        .fetch_one(&pool)
        .await?
    );
    sqlx::query("UPDATE agents SET code=$2,deleted_at=now() WHERE id=$1")
        .bind(id)
        .bind(format!("renamed-{tag}"))
        .execute(&pool)
        .await?;
    assert_eq!(
        reconcile(&pool, test_effects()).await?,
        Outcome::AlreadyProposed
    );
    assert_eq!(read_marker().await?, Some(Some(id.to_string())));
    assert_eq!(proposals().await?, 0);
    assert!(already_proposed(&pool).await?);
    connected(&pool, false);

    let mut db = pool.begin().await?;
    if let Some(value) = initial_marker {
        sqlx::query("UPDATE params SET value=$2 WHERE name=$1")
            .bind(PARAMETER)
            .bind(value)
            .execute(&mut *db)
            .await?;
    } else {
        sqlx::query("DELETE FROM params WHERE name=$1")
            .bind(PARAMETER)
            .execute(&mut *db)
            .await?;
    }
    sqlx::query("DELETE FROM share_effective_access WHERE share_id=$1 OR agent_id=$2")
        .bind(share)
        .bind(id)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM documents WHERE id=$1")
        .bind(doc)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM share_configs WHERE id=$1")
        .bind(share)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM connections WHERE agent_id=$1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM agent_skills WHERE agent_id=$1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    let mut seeded_agents = occupied;
    seeded_agents.push(id);
    sqlx::query("DELETE FROM agents WHERE id=ANY($1)")
        .bind(&seeded_agents)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM titles WHERE id=$1")
        .bind(title)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM assignments WHERE user_id=ANY($1)")
        .bind(users.as_slice())
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM users WHERE id=ANY($1)")
        .bind(users.as_slice())
        .execute(&mut *db)
        .await?;
    db.commit().await?;
    Ok(())
}
