use super::*;
use uuid::uuid;

const LEGACY_SESSION: Uuid = uuid!("00112233-4455-6677-8899-aabbccddeeff");
const LEGACY_KEY: i64 = -8_345_386_902_771_100_211;

#[test]
fn blake2b_8_matches_python_big_endian_signed_keys() {
    // Independent Python 3.14 hashlib.blake2b(..., digest_size=8) vectors.
    for (session, expected) in [
        (Uuid::nil(), 6_503_304_623_339_980_517),
        (LEGACY_SESSION, LEGACY_KEY),
        (Uuid::max(), 512_346_882_026_440_237),
        (
            uuid!("139c9670-bbf1-4ad8-b538-ef10ef2bf8bc"),
            -6_733_881_017_470_771_853,
        ),
    ] {
        assert_eq!(lock_key(session), expected);
    }
}

#[tokio::test]
#[ignore = "requires PostgreSQL rust_test initialized by Native DbAdmin"]
async fn postgres_voice_ownership_survives_revocation_until_all_finalizers_exit() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let code = format!("voice-owner-{}", Uuid::new_v4().simple());
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("{code}@example.invalid"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic owner','X') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
         VALUES($1,$2,$3,'Synthetic','Voice Owner') RETURNING id",
    )
    .bind(user)
    .bind(title)
    .bind(&code)
    .fetch_one(&pool)
    .await
    .unwrap();
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES($1,'Synthetic Voice ownership','','{}') RETURNING id",
    )
    .bind(&code)
    .fetch_one(&pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,true) RETURNING id",
    ).bind(service).bind(agent).fetch_one(&pool).await.unwrap();
    let room = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
         VALUES($1,$2,'synthetic-owner','Synthetic ownership','direct','audio')",
    ).bind(room).bind(connection).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.voice_sessions(id,messenger_room_id,started_at) VALUES($1,$2,now())",
    )
    .bind(LEGACY_SESSION)
    .bind(room)
    .execute(&pool)
    .await
    .unwrap();

    assert!(
        !audio_stopped(&pool, LEGACY_SESSION).await.unwrap(),
        "an ACTIVE session is not stopped"
    );
    assert!(!audio_stopped(&pool, Uuid::new_v4()).await.unwrap());
    let (a, b) = tokio::join!(
        Ownership::acquire(&pool, LEGACY_SESSION),
        Ownership::acquire(&pool, LEGACY_SESSION),
    );
    let mut a = a.unwrap().unwrap();
    let mut b = b.unwrap().unwrap();
    // A stalled recheck must end the stream even if the session still exists.
    let mut stalled = Ownership::acquire(&pool, LEGACY_SESSION).await.unwrap().unwrap();
    let mut blocked = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE public.voice_sessions IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocked).await.unwrap();
    timeout(DATABASE_TIMEOUT + Duration::from_secs(2), stalled.revoked()).await.unwrap();
    drop(stalled);
    blocked.rollback().await.unwrap();
    let mut legacy_owner = PgConnection::connect_with(&pool.connect_options())
        .await
        .unwrap();
    sqlx::query("SELECT pg_advisory_lock_shared($1)")
        .bind(LEGACY_KEY)
        .execute(&mut legacy_owner)
        .await
        .unwrap();

    // Abandon an uncommitted close. Neither live owner may mistake it for a fence.
    let mut transaction = pool.begin().await.unwrap();
    sqlx::query("UPDATE public.voice_sessions SET status='CANCELLED' WHERE id=$1")
        .bind(LEGACY_SESSION)
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(330), a.revoked())
            .await
            .is_err()
    );
    transaction.rollback().await.unwrap();
    assert!(
        Ownership::acquire(&pool, LEGACY_SESSION)
            .await
            .unwrap()
            .is_some()
    );

    sqlx::query(
        "UPDATE public.voice_sessions SET status='CANCELLED',finished_at=now() WHERE id=$1",
    )
    .bind(LEGACY_SESSION)
    .execute(&pool)
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(a.revoked(), b.revoked());
    })
    .await
    .unwrap();
    assert!(
        Ownership::acquire(&pool, LEGACY_SESSION)
            .await
            .unwrap()
            .is_none()
    );
    drop(a);
    assert!(!audio_stopped(&pool, LEGACY_SESSION).await.unwrap());
    drop(b);
    // Simulates living Python transport finalizers after both native owners exited.
    let (first, replay) = tokio::join!(
        audio_stopped(&pool, LEGACY_SESSION),
        audio_stopped(&pool, LEGACY_SESSION)
    );
    assert!(!first.unwrap() && !replay.unwrap());
    sqlx::query(
        "UPDATE public.voice_sessions SET teardown_error='Synthetic teardown failure' WHERE id=$1",
    )
    .bind(LEGACY_SESSION)
    .execute(&pool)
    .await
    .unwrap();
    legacy_owner.close().await.unwrap();
    assert!(!audio_stopped(&pool, LEGACY_SESSION).await.unwrap());

    sqlx::query("UPDATE public.voice_sessions SET teardown_error=NULL WHERE id=$1")
        .bind(LEGACY_SESSION)
        .execute(&pool)
        .await
        .unwrap();
    assert!(audio_stopped(&pool, LEGACY_SESSION).await.unwrap());
    assert!(audio_stopped(&pool, LEGACY_SESSION).await.unwrap());
    sqlx::query("DELETE FROM public.voice_sessions WHERE id=$1")
        .bind(LEGACY_SESSION)
        .execute(&pool)
        .await
        .unwrap();
}
