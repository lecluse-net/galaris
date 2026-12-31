use serde_json::Value;
use sqlx::{PgPool, postgres::PgPoolOptions};

use super::*;
use crate::core::user::{self, Actor};

#[test]
fn weekly_anchor_keeps_the_local_slot_and_excludes_the_current_instant() {
    let zone = chrono_tz::Europe::Paris;
    let before_dst = Utc.with_ymd_and_hms(2026, 3, 27, 21, 0, 0).unwrap();
    let monday = Utc.with_ymd_and_hms(2026, 3, 30, 7, 0, 0).unwrap();
    assert_eq!(weekly_anchor(before_dst, 35, zone), Some(monday));
    assert_eq!(
        weekly_anchor(monday, 35, zone),
        Some(Utc.with_ymd_and_hms(2026, 4, 6, 7, 0, 0).unwrap()),
    );
    assert_eq!(
        weekly_anchor(before_dst, 34, zone),
        Some(Utc.with_ymd_and_hms(2026, 4, 3, 13, 0, 0).unwrap()),
    );
}

async fn fixture() -> (PgPool, Actor, i32) {
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let user_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("retrospective-{}@example.invalid", Uuid::new_v4()))
    .fetch_one(&pool)
    .await
    .unwrap();
    let actor = Actor {
        user: user::profile(&pool, user_id).await.unwrap(),
        role_id: None,
        web_session: true,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    };
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label,gender) VALUES ('Test','N') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    (pool, actor, title)
}

async fn insert_agent(tx: &mut Transaction<'_, Postgres>, actor: &Actor, title: i32) -> i32 {
    sqlx::query_scalar(
        "INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
         VALUES ($1,$2,'Synthetic','Retrospective',$3) RETURNING id",
    )
    .bind(actor.user.id)
    .bind(title)
    .bind(format!("retrospective-{}", Uuid::new_v4().simple()))
    .fetch_one(&mut **tx)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_goal_retrospective_rolls_back_agent_and_tracking_when_plan_fails() {
    let (pool, actor, title) = fixture().await;
    let mut tx = pool.begin().await.unwrap();
    let agent = insert_agent(&mut tx, &actor, title).await;
    // Inside this uncommitted transaction, fail only the plan INSERT. Doc and
    // Goal were staged earlier, but none may survive the creation rollback.
    sqlx::query(
        "ALTER TABLE public.goal_calendar_plans ADD CONSTRAINT synthetic_retrospective_failure
         CHECK (false) NOT VALID",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let headers = HeaderMap::new();
    assert!(
        initialize_retrospective(&mut tx, actor.user.id, agent, &headers)
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        sqlx::query_as::<_, (i64, i64, i64, i64)>(
            "SELECT (SELECT count(*) FROM public.agents WHERE id=$1),
                    (SELECT count(*) FROM public.goals WHERE agent_id=$1),
                    (SELECT count(*) FROM public.documents WHERE owner_agent_id=$1),
                    (SELECT count(*) FROM public.share_configs WHERE created_by=$2)",
        )
        .bind(agent)
        .bind(actor.user.id)
        .fetch_one(&pool)
        .await
        .unwrap(),
        (0, 0, 0, 0),
    );
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_goal_retrospective_provisions_once_and_keeps_an_edited_pause() {
    let (pool, actor, title) = fixture().await;
    let mut tx = pool.begin().await.unwrap();
    let agent = insert_agent(&mut tx, &actor, title).await;
    tx.commit().await.unwrap();
    let provision = || async {
        let mut tx = pool.begin().await.unwrap();
        let headers = HeaderMap::new();
        let id = initialize_retrospective(&mut tx, actor.user.id, agent, &headers)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        id
    };
    let (left, right) = tokio::join!(provision(), maintenance::repair(&pool, agent));
    let ids = [left, right.unwrap()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let [goal] = ids.as_slice() else {
        panic!("one initializer owns the Goal");
    };
    let snapshot: (Uuid, Uuid, Value, DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
        "SELECT g.tracking_document_id,p.id,g.recurrence,p.valid_from,p.next_at
         FROM public.goals g
         JOIN public.goal_calendar_plans p ON p.goal_id=g.id AND p.valid_until IS NULL
         JOIN public.documents d ON d.id=g.tracking_document_id AND d.owner_agent_id=g.agent_id
         JOIN public.document_revisions r ON r.document_id=d.id AND r.revision=1
         JOIN public.share_effective_access s ON s.share_id=d.share_id AND s.agent_id=g.agent_id AND s.can_write
         WHERE g.id=$1 AND g.agent_id=$2 AND g.status='ACTIVE' AND g.is_weekly_retrospective
           AND g.next_cycle_at IS NULL AND g.cycle_delay_seconds IS NULL AND g.referrer_max_reminders=0
           AND g.requester_user_id IS NULL AND g.referrer_type IS NULL AND p.config=g.recurrence AND p.title=g.title
           AND d.deletion_protected AND d.visibility='private' AND d.content=''
           AND d.metadata->>'goal_id'=g.id::text AND d.metadata->>'goal_document_kind'='tracking'
           AND NOT EXISTS (SELECT FROM public.goal_occurrences WHERE goal_id=g.id)",
    )
    .bind(*goal)
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(snapshot.2["frequency"], "WEEKLY");
    assert_eq!(snapshot.2["interval"], 1);
    assert_eq!(snapshot.2["max_lateness_minutes"], 1440);
    assert!(snapshot.4 > snapshot.3);
    let anchor = DateTime::parse_from_rfc3339(snapshot.2["start_at"].as_str().unwrap()).unwrap();
    assert_eq!(anchor.to_utc(), snapshot.4);

    // Provisioning after a replay must not reactivate the user's Goal, reopen
    // its stopped plan, rename tracking, or replace its recurrence.
    sqlx::query("UPDATE public.goals SET status='PAUSED',pause_reason='MANUAL',title='Edited self-learning',revision=revision+1 WHERE id=$1")
        .bind(*goal).execute(&pool).await.unwrap();
    sqlx::query("UPDATE public.goal_calendar_plans SET valid_until=now(),next_at=NULL WHERE id=$1")
        .bind(snapshot.1)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(provision().await, None);
    let after: (Uuid, Uuid, Value, String, String, i32, bool, i64) = sqlx::query_as(
        "SELECT g.tracking_document_id,p.id,g.recurrence,g.status::text,g.title,g.revision,
                p.valid_until IS NOT NULL AND p.next_at IS NULL,
                (SELECT count(*) FROM public.goals g2 WHERE g2.agent_id=g.agent_id AND g2.is_weekly_retrospective)
         FROM public.goals g JOIN public.goal_calendar_plans p ON p.goal_id=g.id WHERE g.id=$1",
    )
    .bind(*goal)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        after,
        (
            snapshot.0,
            snapshot.1,
            snapshot.2,
            "PAUSED".into(),
            "Edited self-learning".into(),
            2,
            true,
            1
        )
    );
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_goal_retrospective_repairs_legacy_labels_without_rewriting_history() {
    let (pool, actor, title) = fixture().await;
    let mut tx = pool.begin().await.unwrap();
    let agent = insert_agent(&mut tx, &actor, title).await;
    tx.commit().await.unwrap();
    let goal = maintenance::repair(&pool, agent).await.unwrap().unwrap();
    let (document, recurrence): (Uuid, Value) = sqlx::query_as(
        r#"UPDATE public.goals SET title='Rétrospective hebdomadaire',
            description='<p>Chaque semaine, examiner le travail récent et améliorer ses compétences personnelles à partir de preuves observables.</p>',
            status='PAUSED',pause_reason='MANUAL',recurrence=recurrence||'{"frequency":"MONTHLY","interval":2}'::jsonb
            WHERE id=$1 AND created_by IS NULL RETURNING tracking_document_id,recurrence"#,
    ).bind(goal).fetch_one(&pool).await.unwrap();
    sqlx::query(
        "UPDATE public.goal_calendar_plans SET valid_until=now(),next_at=NULL WHERE goal_id=$1",
    )
    .bind(goal)
    .execute(&pool)
    .await
    .unwrap();
    let cycle: Uuid = sqlx::query_scalar(
        "INSERT INTO public.goal_cycles(id,goal_id,sequence) VALUES(gen_random_uuid(),$1,1) RETURNING id",
    ).bind(goal).fetch_one(&pool).await.unwrap();
    assert_eq!(maintenance::repair(&pool, agent).await.unwrap(), None);

    // A missing tracking document must roll back the cycle snapshot too.
    sqlx::query("UPDATE public.documents SET title='Rétrospective hebdomadaire — Suivi',deleted_at=now() WHERE id=$1")
        .bind(document).execute(&pool).await.unwrap();
    assert!(maintenance::refresh(&pool, goal).await.is_err());
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.goal_occurrences WHERE cycle_id=$1)"
        )
        .bind(cycle)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    sqlx::query("UPDATE public.documents SET deleted_at=NULL WHERE id=$1")
        .bind(document)
        .execute(&pool)
        .await
        .unwrap();

    let mut busy = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM public.goals WHERE id=$1 FOR UPDATE")
        .bind(goal)
        .execute(&mut *busy)
        .await
        .unwrap();
    assert!(!maintenance::refresh(&pool, goal).await.unwrap());
    busy.rollback().await.unwrap();
    let (a, b) = tokio::join!(
        maintenance::refresh(&pool, goal),
        maintenance::refresh(&pool, goal)
    );
    assert_ne!(a.unwrap(), b.unwrap());
    let (updated, historical): (Value, String) = sqlx::query_as(
        "SELECT g.recurrence,o.title FROM public.goals g
         JOIN public.documents d ON d.id=g.tracking_document_id
         JOIN public.goal_occurrences o ON o.goal_id=g.id AND o.cycle_id=$3
         WHERE g.id=$1 AND d.id=$2 AND g.status='PAUSED' AND g.pause_reason='MANUAL'
           AND g.revision=2 AND g.title='Auto-apprentissage' AND g.description=$4
           AND d.title='Auto-apprentissage — Suivi' AND d.revision=1
           AND d.created_by IS NULL AND d.updated_by IS NULL AND g.updated_by IS NULL
           AND NOT EXISTS(SELECT FROM public.goal_calendar_plans WHERE goal_id=g.id AND valid_until IS NULL)",
    ).bind(goal).bind(document).bind(cycle).bind(DESCRIPTION_FR).fetch_one(&pool).await.unwrap();
    assert_eq!(updated, recurrence);
    assert_eq!(historical, "Rétrospective hebdomadaire");

    // A user-edited title survives a description-only refresh.
    sqlx::query("UPDATE public.goals SET title='Custom',description='<p>Review recent work and improve your personal skills from observable evidence every week.</p>' WHERE id=$1")
        .bind(goal).execute(&pool).await.unwrap();
    assert!(maintenance::refresh(&pool, goal).await.unwrap());
    assert!(!maintenance::refresh(&pool, goal).await.unwrap());
    let after: (String, String, i32) =
        sqlx::query_as("SELECT title,description,revision FROM public.goals WHERE id=$1")
            .bind(goal)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after, ("Custom".into(), DESCRIPTION_EN.into(), 3));
}
