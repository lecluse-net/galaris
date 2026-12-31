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
    let Wakeup::Observer(_, connected) = crate::core::websocket::store_wakeup() else { unreachable!() };
    connected(&pool, true);
    let peer = pool.clone();
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let (first, second) = tokio::join!(get(&pool, ids[0].0), get(&peer, ids[1].0));
    let first = first?.unwrap();
    assert_eq!(second?.unwrap().id, ids[1].0);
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
