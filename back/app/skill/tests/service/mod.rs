use super::*;
use sqlx::{Acquire, PgPool, postgres::PgPoolOptions};
use uuid::Uuid;

async fn pool() -> PgPool {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    pool
}

async fn user_and_title(db: &mut PgConnection, nonce: &str) -> (i32, i32) {
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
        VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("skill-assignment-{nonce}@example.invalid"))
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES($1,'N') RETURNING id",
    )
    .bind(format!("Skill assignment {nonce}"))
    .fetch_one(db)
    .await
    .unwrap();
    (user, title)
}

async fn agent(
    db: &mut PgConnection,
    user: i32,
    title: i32,
    nonce: &str,
    driver: &str,
    archived: bool,
) -> i32 {
    sqlx::query_scalar("INSERT INTO public.agents (user_id,title_id,first_name,last_name,code,agent_driver,deleted_at)
            VALUES ($1,$2,'Synthetic','Agent',$3,$4,CASE WHEN $5 THEN now() END) RETURNING id")
            .bind(user).bind(title).bind(nonce).bind(driver).bind(archived)
            .fetch_one(db).await.unwrap()
}

async fn skill(
    db: &mut PgConnection,
    code: String,
    owner: Option<i32>,
    archived: bool,
    enabled: bool,
) -> i32 {
    sqlx::query_scalar(
        "INSERT INTO public.skills(code,label,owner_agent_id,deleted_at,enabled)
        VALUES ($1,'Synthetic Skill',$2,CASE WHEN $3 THEN now() END,$4) RETURNING id",
    )
    .bind(code)
    .bind(owner)
    .bind(archived)
    .bind(enabled)
    .fetch_one(db)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL rust_test after DbAdmin"]
async fn postgres_agent_assignments_keep_override_and_roll_back_with_creation() {
    let pool = pool().await;
    let mut tx = pool.begin().await.unwrap();
    let nonce = Uuid::new_v4().simple().to_string();
    let (user, title) = user_and_title(&mut tx, &nonce).await;
    let new_agent = agent(
        &mut tx,
        user,
        title,
        &format!("live-{nonce}"),
        "claude_embedded",
        false,
    )
    .await;
    let other_owner = agent(
        &mut tx,
        user,
        title,
        &format!("other-{nonce}"),
        "internal",
        false,
    )
    .await;
    let incompatible = agent(
        &mut tx,
        user,
        title,
        &format!("old-{nonce}"),
        "unregistered-synthetic",
        false,
    )
    .await;
    let archived = agent(
        &mut tx,
        user,
        title,
        &format!("archived-{nonce}"),
        "internal",
        true,
    )
    .await;
    let inherited = skill(&mut tx, format!("inherited-{nonce}"), None, false, false).await;
    let overridden = skill(&mut tx, format!("overridden-{nonce}"), None, false, true).await;
    let private = skill(
        &mut tx,
        format!("private-{nonce}"),
        Some(other_owner),
        false,
        true,
    )
    .await;
    let archived_skill = skill(&mut tx, format!("archived-{nonce}"), None, true, true).await;
    sqlx::query(
        "INSERT INTO public.agent_skills(agent_id,skill_id,active) VALUES($1,$2,false)",
    )
    .bind(new_agent)
    .bind(overridden)
    .execute(&mut *tx)
    .await
    .unwrap();

    crate::app::skill::lock_agent_assignment_catalogue(&mut tx)
        .await
        .unwrap();
    let competing_lock: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
        .bind(CATALOGUE_LOCK)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!competing_lock);
    let locked: i32 =
        sqlx::query_scalar("SELECT id FROM public.agents WHERE id=$1 FOR NO KEY UPDATE")
            .bind(new_agent)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(locked, new_agent);
    crate::app::skill::initialize_agent_assignments(&mut tx, new_agent)
        .await
        .unwrap();
    crate::app::skill::initialize_agent_assignments(&mut tx, new_agent)
        .await
        .unwrap();
    crate::app::skill::initialize_agent_assignments(&mut tx, archived)
        .await
        .unwrap();
    crate::app::skill::initialize_agent_assignments(&mut tx, incompatible)
        .await
        .unwrap();
    let rows: Vec<(i32, i32, Option<bool>)> = sqlx::query_as(
        "SELECT agent_id,skill_id,active
        FROM public.agent_skills WHERE agent_id=ANY($1) AND skill_id=ANY($2) ORDER BY skill_id",
    )
    .bind([new_agent, other_owner, incompatible, archived].as_slice())
    .bind([inherited, overridden, private, archived_skill].as_slice())
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (new_agent, inherited, None),
            (new_agent, overridden, Some(false))
        ]
    );

    // A live catalogue change delays a concurrent reader. It must not
    // make the reader see an empty or forbidden catalogue.
    let mut reader = pool.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *reader)
        .await
        .unwrap();
    let wait_for_contention = async {
        loop {
            let blocked: bool =
                sqlx::query_scalar("SELECT pg_backend_pid()=ANY(pg_blocking_pids($1))")
                    .bind(pid)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            if blocked {
                break;
            }
            tokio::task::yield_now().await;
        }
    };
    let acquired = read_catalogue(&mut reader);
    tokio::pin!(acquired);
    tokio::select! {
        result = &mut acquired => panic!("read completed while writer held the catalogue: {result:?}"),
        () = wait_for_contention => (),
    }
    tx.rollback().await.unwrap();
    acquired.await.unwrap();
    let leaked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.agents WHERE id=$1)
        OR EXISTS(SELECT 1 FROM public.agent_skills WHERE agent_id=$1)",
    )
    .bind(new_agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!leaked, "Agent and initial Skills must roll back together");
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL rust_test after DbAdmin"]
async fn postgres_skill_agent_archival_disables_only_owned_assignments_and_keeps_history() {
    async fn archive(db: &mut PgConnection, owner: i32) {
        crate::app::skill::lock_agent_assignment_catalogue(db)
            .await
            .unwrap();
        sqlx::query("UPDATE public.agents SET deleted_at=now() WHERE id=$1")
            .bind(owner)
            .execute(&mut *db)
            .await
            .unwrap();
        crate::app::skill::deactivate_owned_assignments(db, owner)
            .await
            .unwrap();
    }

    let pool = pool().await;
    let mut tx = pool.begin().await.unwrap();
    let nonce = Uuid::new_v4().simple().to_string();
    let (user, title) = user_and_title(&mut tx, &nonce).await;
    let owner = agent(
        &mut tx,
        user,
        title,
        &format!("one-{nonce}"),
        "internal",
        false,
    )
    .await;
    let peer = agent(
        &mut tx,
        user,
        title,
        &format!("two-{nonce}"),
        "internal",
        false,
    )
    .await;
    let own = skill(&mut tx, format!("own-{nonce}"), Some(owner), false, true).await;
    let old = skill(&mut tx, format!("old-{nonce}"), Some(owner), true, true).await;
    let foreign = skill(&mut tx, format!("foreign-{nonce}"), Some(peer), false, true).await;
    let generic = skill(&mut tx, format!("common-{nonce}"), None, false, true).await;
    // A historical grant may name someone other than the package owner.
    let mut grants = sqlx::query_as::<_, (i32, i32, Option<bool>)>(
        "INSERT INTO public.agent_skills(agent_id,skill_id,active)
         VALUES ($1,$3,true),($2,$3,NULL),($1,$4,true),($1,$5,true),($1,$6,NULL)
         RETURNING id,skill_id,active",
    )
    .bind(owner)
    .bind(peer)
    .bind(own)
    .bind(old)
    .bind(foreign)
    .bind(generic)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    grants.sort_unstable_by_key(|(id, _, _)| *id);
    let ids = grants.iter().map(|(id, _, _)| *id).collect::<Vec<_>>();
    let expected = grants
        .iter()
        .map(|&(id, skill, active)| {
            (
                id,
                skill,
                if skill == own || skill == old {
                    Some(false)
                } else {
                    active
                },
            )
        })
        .collect::<Vec<_>>();
    let read =
        "SELECT id,skill_id,active FROM public.agent_skills WHERE id=ANY($1) ORDER BY id";

    let mut rejected = tx.begin().await.unwrap();
    archive(&mut rejected, owner).await;
    let disabled: Vec<(i32, i32, Option<bool>)> = sqlx::query_as(read)
        .bind(&ids)
        .fetch_all(&mut *rejected)
        .await
        .unwrap();
    assert_eq!(disabled, expected);
    rejected.rollback().await.unwrap();
    let after_rollback: Vec<(i32, i32, Option<bool>)> = sqlx::query_as(read)
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    assert_eq!(after_rollback, grants);

    archive(&mut tx, owner).await;
    crate::app::skill::deactivate_owned_assignments(&mut tx, owner)
        .await
        .unwrap();
    sqlx::query("UPDATE public.agents SET deleted_at=NULL WHERE id=$1")
        .bind(owner)
        .execute(&mut *tx)
        .await
        .unwrap();
    crate::app::skill::initialize_agent_assignments(&mut tx, owner)
        .await
        .unwrap();
    let restored: Vec<(i32, i32, Option<bool>)> = sqlx::query_as(read)
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    assert_eq!(restored, expected);
    let current: Vec<(i32, i32)> = sqlx::query_as(
        "SELECT id,owner_agent_id FROM public.skills WHERE id=ANY($1) ORDER BY id",
    )
    .bind([own, old].as_slice())
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(current, vec![(own, owner), (old, owner)]);
    tx.rollback().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL rust_test after DbAdmin"]
async fn postgres_galaris_bootstrap_grants_only_its_three_skills_and_preserves_later_policy() {
    async fn mark_galaris(db: &mut PgConnection, id: i32) {
        sqlx::query(
            "INSERT INTO public.params(name,value) VALUES('galaris.agent_id',$1)
             ON CONFLICT(name) DO UPDATE SET value=excluded.value",
        )
        .bind(id.to_string())
        .execute(db)
        .await
        .unwrap();
    }

    async fn assignments(
        db: &mut PgConnection,
        id: i32,
        codes: &[&str],
    ) -> Vec<(String, Option<bool>)> {
        sqlx::query_as(
            "SELECT s.code,a.active FROM public.skills s
             JOIN public.agent_skills a ON a.skill_id=s.id AND a.agent_id=$1
             WHERE s.owner_agent_id IS NULL AND s.code=ANY($2) ORDER BY s.code",
        )
        .bind(id)
        .bind(codes)
        .fetch_all(db)
        .await
        .unwrap()
    }

    let pool = pool().await;
    let mut tx = pool.begin().await.unwrap();
    let nonce = Uuid::new_v4().simple().to_string();
    let (user, title) = user_and_title(&mut tx, &nonce).await;
    let assistant = agent(
        &mut tx,
        user,
        title,
        &format!("assistant-{nonce}"),
        "internal",
        false,
    )
    .await;
    let peer = agent(
        &mut tx,
        user,
        title,
        &format!("peer-{nonce}"),
        "internal",
        false,
    )
    .await;
    let custom = format!("custom-{nonce}");
    skill(&mut tx, custom.clone(), None, false, true).await;
    let private = skill(&mut tx, "galaris-lab".into(), Some(peer), false, true).await;
    let codes = [
        "galaris",
        "galaris-knowledge",
        "galaris-lab",
        PLUGIN_DEVELOPMENT,
        &custom,
    ];
    let system_codes = &codes[..4];

    lock_catalogue(&mut tx).await.unwrap();
    sqlx::query("UPDATE public.skills SET code=$1 || code WHERE owner_agent_id IS NULL AND code=ANY($2)")
        .bind(format!("prior-{nonce}-")).bind(system_codes).execute(&mut *tx).await.unwrap();
    sqlx::query(
        "INSERT INTO public.params(name,value) VALUES('GALARIS_AGENT_ID',$1)
             ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .bind(peer.to_string())
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(matches!(
        crate::app::skill::initialize_galaris_agent_skills(&mut tx, peer).await,
        Err(sqlx::Error::RowNotFound)
    ));

    let mut attempt = tx.begin().await.unwrap();
    mark_galaris(&mut attempt, assistant).await;
    crate::app::skill::initialize_galaris_agent_skills(&mut attempt, assistant)
        .await
        .unwrap();
    let expected = vec![
        (custom.clone(), None),
        ("galaris".into(), None),
        ("galaris-knowledge".into(), Some(true)),
        ("galaris-lab".into(), Some(true)),
        (PLUGIN_DEVELOPMENT.into(), Some(true)),
    ];
    assert_eq!(assignments(&mut attempt, assistant, &codes).await, expected);
    assert!(assignments(&mut attempt, peer, &codes).await.is_empty());
    let private_granted: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.agent_skills WHERE skill_id=$1)",
    )
    .bind(private)
    .fetch_one(&mut *attempt)
    .await
    .unwrap();
    assert!(!private_granted);
    attempt.rollback().await.unwrap();
    assert!(assignments(&mut tx, assistant, &codes).await.is_empty());
    let recreated: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.skills WHERE owner_agent_id IS NULL AND code=ANY($1)",
    )
    .bind(system_codes)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(recreated, 0);

    mark_galaris(&mut tx, assistant).await;
    crate::app::skill::initialize_galaris_agent_skills(&mut tx, assistant)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.agent_skills a USING public.skills s
         WHERE a.agent_id=$1 AND a.skill_id=s.id AND s.owner_agent_id IS NULL AND s.code=ANY($2)")
        .bind(assistant).bind([PLUGIN_DEVELOPMENT, "galaris-lab"].as_slice()).execute(&mut *tx).await.unwrap();
    seed_assignments(&mut tx).await.unwrap();
    assert_eq!(
        assignments(&mut tx, assistant, GALARIS_SPECIALIST_SKILLS).await,
        vec![
            ("galaris-knowledge".into(), Some(true)),
            ("galaris-lab".into(), None),
            (PLUGIN_DEVELOPMENT.into(), Some(true))
        ]
    );
    assert_eq!(
        assignments(&mut tx, peer, GALARIS_SPECIALIST_SKILLS).await,
        vec![
            ("galaris-knowledge".into(), None),
            ("galaris-lab".into(), None),
            (PLUGIN_DEVELOPMENT.into(), None)
        ]
    );
    sqlx::query(
        "UPDATE public.agent_skills a SET active=false FROM public.skills s
         WHERE a.agent_id=$1 AND a.skill_id=s.id AND s.owner_agent_id IS NULL AND s.code=$2",
    )
    .bind(assistant)
    .bind(PLUGIN_DEVELOPMENT)
    .execute(&mut *tx)
    .await
    .unwrap();
    seed_assignments(&mut tx).await.unwrap();
    assert_eq!(
        assignments(&mut tx, assistant, &[PLUGIN_DEVELOPMENT]).await,
        vec![(PLUGIN_DEVELOPMENT.into(), Some(false))]
    );
    tx.rollback().await.unwrap();
}
