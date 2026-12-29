//! Shared agent identity and configuration. Authorization, personal prompts
//! and binary avatars remain with their transaction or dedicated reader.
use crate::core::store::Snapshot;
use sqlx::PgPool;
use std::{collections::HashMap, sync::Arc};
use uuid::Uuid;

#[derive(sqlx::FromRow)]
pub(crate) struct Agent {
    pub id: i32,
    pub code: String,
    pub user_id: i32,
    pub title_id: i32,
    pub first_name: String,
    pub last_name: String,
    pub job_title: Option<String>,
    pub agent_driver: String,
    pub profile_id: Option<i32>,
    pub fallback_profile_id: Option<i32>,
    pub work_harness_id: Option<Uuid>,
    pub voice: Option<String>,
}

static AGENTS: Snapshot<HashMap<i32, Arc<Agent>>> = Snapshot::new(
    &["agents", "llm_profiles", "llms", "harnesses"],
);

pub(crate) async fn get(pool: &PgPool, agent_id: i32) -> Result<Option<Arc<Agent>>, sqlx::Error> {
    let agents = AGENTS.get(pool, || async {
        let rows = sqlx::query_as::<_, Agent>(
            "SELECT id,code,user_id,title_id,first_name,last_name,job_title,agent_driver,
                    profile_id,fallback_profile_id,work_harness_id,voice
             FROM public.agents WHERE deleted_at IS NULL",
        ).fetch_all(pool).await?;
        Ok::<_, sqlx::Error>(rows.into_iter().map(|row| (row.id, Arc::new(row))).collect())
    }).await?;
    Ok(agents.get(&agent_id).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{store, user, websocket::Wakeup};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_instance_directories_load_once_and_refresh_after_commit()
    -> Result<(), sqlx::Error> {
        let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
        let writer = PgPool::connect(&url).await?;
        assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&writer).await?, "rust_test");
        let mut ids = Vec::new();
        for code in ["first", "second"] {
            let pair: (i32, i32) = sqlx::query_as(
                "WITH owner AS (
                    INSERT INTO users(email,hashed_password,is_active)
                    VALUES ($1,'synthetic',true) RETURNING id
                 ), title AS (
                    INSERT INTO titles(label,gender) VALUES ('Fixture','N') RETURNING id
                 )
                 INSERT INTO agents(user_id,title_id,code,first_name,last_name)
                 SELECT owner.id,title.id,$2,'Test','Agent' FROM owner,title
                 RETURNING id,user_id",
            ).bind(format!("directory-{code}@example.invalid")).bind(format!("directory-{code}"))
                .fetch_one(&writer).await?;
            ids.push(pair);
        }
        let count = Arc::new(AtomicUsize::new(0));
        let meter = count.clone();
        let pool = sqlx::postgres::PgPoolOptions::new().max_connections(1)
            .before_acquire(move |_, _| {
                meter.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(true) })
            }).connect(&url).await?;
        let Wakeup::Observer(_, connected) = store::wakeup() else { unreachable!() };
        connected(&pool, true);
        let peer = pool.clone();
        assert_eq!(count.load(Ordering::SeqCst), 0);
        let (first, second) = tokio::join!(get(&pool, ids[0].0), get(&peer, ids[1].0));
        let first = first?.unwrap();
        assert_eq!(second?.unwrap().user_id, ids[1].1);
        assert!(Arc::ptr_eq(&first, &get(&peer, ids[0].0).await?.unwrap()));
        assert!(get(&pool, -1).await?.is_none());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let owner = user::get_by_id(&pool, ids[0].1).await?.unwrap();
        assert!(user::get_by_id(&peer, ids[1].1).await?.is_some());
        assert!(Arc::ptr_eq(&owner, &user::get_by_id(&peer, ids[0].1).await?.unwrap()));
        assert_eq!(count.load(Ordering::SeqCst), 2);

        let mut tx = writer.begin().await?;
        sqlx::query("UPDATE agents SET agent_driver='claude_embedded' WHERE id=$1")
            .bind(first.id).execute(&mut *tx).await?;
        sqlx::query("UPDATE agents SET deleted_at=now() WHERE id=$1")
            .bind(ids[1].0).execute(&mut *tx).await?;
        sqlx::query("UPDATE users SET display_name='Changed' WHERE id=$1")
            .bind(owner.id).execute(&mut *tx).await?;
        assert_eq!(get(&peer, first.id).await?.unwrap().agent_driver, "internal");
        store::commit(tx, &pool, &["agents", "users"]).await?;
        assert_eq!(get(&pool, first.id).await?.unwrap().agent_driver, "claude_embedded");
        assert!(get(&peer, ids[1].0).await?.is_none());
        assert_eq!(user::get_by_id(&peer, owner.id).await?.unwrap().display_name.as_deref(), Some("Changed"));
        assert_eq!(count.load(Ordering::SeqCst), 4);
        connected(&pool, false);
        Ok(())
    }
}
