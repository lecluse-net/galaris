use super::*;
use crate::core::{database, settings::Settings};

#[test]
fn budget_pages_accept_positive_sizes_and_check_offsets() {
    let bounds = |page, size| Page {
        page: Some(page),
        page_size: Some(size),
        ..Default::default()
    }.bounds().ok();
    assert_eq!(Page::default().bounds().ok(), Some((50, 0)));
    assert_eq!(bounds(2, 7), Some((7, 7)));
    assert_eq!(bounds(3, 501), Some((501, 1002)));
    assert_eq!(bounds(1, i64::MAX), Some((i64::MAX, 0)));
    for (page, size) in [(0, 25), (1, 0), (-1, -1), (i64::MIN, 5), (i64::MAX, 2)] {
        assert_eq!(bounds(page, size), None);
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_budget_directory_keeps_all_requests_in_their_authorized_scope()
-> Result<(), sqlx::Error> {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let users: Vec<i32> = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
         SELECT gen_random_uuid()::text||'@example.invalid','synthetic',true
         FROM generate_series(1,3) RETURNING id",
    ).fetch_all(&mut *tx).await?;
    let (member, manager, admin) = (users[0], users[1], users[2]);
    sqlx::query(
        "WITH team AS (
            INSERT INTO agent_groups(name,manager_user_id) VALUES($1,$2) RETURNING id
         ) INSERT INTO team_users(team_id,user_id) SELECT id,$3 FROM team",
    ).bind(format!("Synthetic budget team {}", Uuid::new_v4()))
        .bind(manager).bind(member).execute(&mut *tx).await?;
    // Recent completed requests must not hide an older pending request.
    let pending = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO llm_credit_requests(id,user_id,period,amount,status,created_at)
         SELECT CASE WHEN n=25 THEN $1 ELSE gen_random_uuid() END,$2,'monthly',1,
                CASE WHEN n=25 THEN 'pending' ELSE 'rejected' END,now()-n*interval '1 second'
         FROM generate_series(0,25) n",
    ).bind(pending).bind(member).execute(&mut *tx).await?;
    for (actor, own, configure) in [(member, true, false), (manager, false, false), (admin, false, true)] {
        let (_, SqlJson(items)): (i64, SqlJson<Vec<Value>>) =
            sqlx::query_as(include_str!("../../budget_router/page.sql"))
                .bind(actor).bind(own).bind(configure).bind(i64::MAX).bind(0_i64)
                .fetch_one(&mut *tx).await?;
        let account = items.iter().find(|item| item["user_id"] == member).unwrap();
        let requests = account["requests"].as_array().unwrap();
        if configure {
            assert_eq!(account["can_manage_credits"], false);
            assert!(requests.is_empty());
        } else {
            assert_eq!(requests.len(), 26);
            assert_eq!(requests[25], json!({
                "id":pending,"period":"monthly","amount":"1.000000","status":"pending"
            }));
        }
    }
    tx.rollback().await
}
