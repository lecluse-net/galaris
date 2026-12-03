use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use galaris_database::{Settings, query_scalar, raw_sql};

use super::*;
use crate::invitation;

const DATABASE: &str = "native_invitation_issuance_probe";
const APP: &str = "native-invitation-issuance-probe";
const ACTOR: i32 = 4101;
const PENDING: i32 = 4102;
const ACTIVE: i32 = 4103;
const PASSWORD: &str = "Rain through the clover meadow";

fn authority<'a>(
    tx: &'a mut Transaction<'static, Postgres>,
    actor: i32,
) -> Authorization<'a, &'static str> {
    Box::pin(async move {
        let grant = query_scalar::<_, i32>(
            "SELECT assignment.id FROM public.assignments assignment
             JOIN public.users actor ON actor.id=assignment.user_id
             JOIN public.role_privileges role_grant ON role_grant.role_id=assignment.role_id
             JOIN public.privileges privilege ON privilege.id=role_grant.privilege_id
             WHERE actor.id=$1 AND actor.is_active AND assignment.deleted_at IS NULL
               AND privilege.code='UPDATE_USER'
             FOR SHARE OF assignment, role_grant, privilege",
        )
        .bind(actor)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(grant.map(|_| ()).ok_or("revoked"))
    })
}

async fn digest(pool: &PgPool) -> Option<String> {
    query_scalar("SELECT invitation_digest FROM public.users WHERE id=$1")
        .bind(PENDING)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn no_delivery(_: CommittedInvitation) -> Result<(), DeliveryNotConfirmed> {
    panic!("no invitation may be handed off on a rejected write");
}

fn no_projection(
    _: &mut galaris_database::PgConnection,
    _: i32,
) -> crate::registration::TransactionFuture<'_, ()> {
    Box::pin(async { Ok(()) })
}

#[test]
#[ignore = "requires a disposable PostgreSQL database initialized with the native schema"]
fn rotates_before_delivery_and_rejects_replayed_links_without_leaking_credentials() {
    let password =
        std::env::var("GALARIS_INVITATION_PROBE_PASSWORD").expect("isolated probe credential");
    let settings = Settings::new(
        "127.0.0.1".into(),
        5432,
        DATABASE.into(),
        "testuser".into(),
        password,
        30_000,
        10_000,
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(probe(settings));
}

async fn probe(settings: Settings) {
    // The mail callback must be able to acquire the same sole SQLx slot.
    let pool = settings.write_pool(APP, 1, Duration::from_secs(2)).unwrap();
    let audit = settings
        .write_pool("native-invitation-observer", 2, Duration::from_secs(2))
        .unwrap();
    assert_eq!(
        query_scalar::<_, i64>("SELECT count(*) FROM public.users")
            .fetch_one(&audit)
            .await
            .unwrap(),
        0
    );
    raw_sql(SEED).execute(&audit).await.unwrap();

    assert_eq!(
        issue(
            &pool,
            ACTOR,
            4999,
            |_, _| Box::pin(async { Ok(Err("forbidden")) }),
            no_delivery,
        )
        .await
        .unwrap(),
        Outcome::Refused("forbidden")
    );
    assert_eq!(
        issue(&pool, ACTOR, 4999, authority, no_delivery)
            .await
            .unwrap(),
        Outcome::MissingAccount
    );
    assert_eq!(
        issue(&pool, ACTOR, ACTIVE, authority, no_delivery)
            .await
            .unwrap(),
        Outcome::NotPending
    );
    let ledger = Arc::new(Mutex::new(Vec::<String>::new()));
    let previous = digest(&audit).await.unwrap();

    let received = Arc::clone(&ledger);
    let receiver_db = pool.clone();
    let acknowledging = move |message: CommittedInvitation| async move {
        assert_eq!(message.recipient(), "invitee@example.com");
        assert_eq!(message.preferred_language(), Some("fr"));
        assert!(invitation::valid_token(message.fragment()));
        let persisted = digest(&receiver_db).await.unwrap();
        assert!(persisted == hash(message.fragment()) && persisted != previous);
        assert!(query_scalar::<_, bool>(
            "SELECT invitation_pending AND NOT is_active
                AND invitation_expires_at - now() BETWEEN interval '23 hours 59 minutes' AND interval '24 hours'
             FROM public.users WHERE id=$1 FOR UPDATE NOWAIT",
        ).bind(PENDING).fetch_one(&receiver_db).await.unwrap());
        received.lock().unwrap().push(message.fragment().to_owned());
        Ok(())
    };
    assert_eq!(
        issue(&pool, ACTOR, PENDING, authority, acknowledging)
            .await
            .unwrap(),
        Outcome::Delivered
    );
    let first = digest(&audit).await.unwrap();

    raw_sql(DEFERRED_FAILURE).execute(&audit).await.unwrap();
    let failure = issue(&pool, ACTOR, PENDING, authority, no_delivery)
        .await
        .unwrap_err();
    assert!(
        matches!(&failure, IssueError::Database { stage: "commit digest", sqlstate: Some(code) } if code == "P7602")
    );
    assert!(!format!("{failure:?}").contains("synthetic-confidential"));
    assert!(digest(&audit).await.as_ref() == Some(&first));
    raw_sql(
        "DROP TRIGGER synthetic_invitation_failure ON public.users;
        DROP FUNCTION public.synthetic_invitation_failure()",
    )
    .execute(&audit)
    .await
    .unwrap();

    // Revoke the grant after the real request starts waiting on the actor
    // lock. The transaction must not rely on an earlier access result.
    let mut blocker = audit.begin().await.unwrap();
    query("SELECT id FROM public.users WHERE id=$1 FOR NO KEY UPDATE")
        .bind(ACTOR)
        .execute(&mut *blocker)
        .await
        .unwrap();
    let blocked_pool = pool.clone();
    let pending =
        tokio::spawn(
            async move { issue(&blocked_pool, ACTOR, PENDING, authority, no_delivery).await },
        );
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let waiting = query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM pg_catalog.pg_stat_activity
                  WHERE application_name=$1 AND wait_event_type='Lock' AND cardinality(pg_blocking_pids(pid))>0)",
            ).bind(APP).fetch_one(&audit).await.unwrap();
            if waiting { break; }
            assert!(!pending.is_finished());
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }).await.unwrap();
    query("UPDATE public.assignments SET deleted_at=now() WHERE user_id=$1")
        .bind(ACTOR)
        .execute(&mut *blocker)
        .await
        .unwrap();
    blocker.commit().await.unwrap();
    assert_eq!(pending.await.unwrap().unwrap(), Outcome::Refused("revoked"));
    assert!(digest(&audit).await.as_ref() == Some(&first));

    query("UPDATE public.assignments SET deleted_at=NULL WHERE user_id=$1")
        .bind(ACTOR)
        .execute(&audit)
        .await
        .unwrap();
    let received = Arc::clone(&ledger);
    let receiver_db = pool.clone();
    let nominal_rejection = move |message: CommittedInvitation| async move {
        let persisted = digest(&receiver_db).await.unwrap();
        assert!(persisted == hash(message.fragment()) && persisted != first);
        received.lock().unwrap().push(message.fragment().to_owned());
        Err(DeliveryNotConfirmed)
    };
    assert_eq!(
        issue(&pool, ACTOR, PENDING, authority, nominal_rejection)
            .await
            .unwrap(),
        Outcome::DeliveryNotConfirmed
    );
    let tokens = Arc::try_unwrap(ledger)
        .unwrap_or_else(|_| panic!("delivery closed"))
        .into_inner()
        .unwrap();
    assert!(tokens.len() == 2 && tokens[0] != tokens[1]);
    let mut conn = settings
        .connect_for_write("native-invitation-redemption")
        .await
        .unwrap();
    assert_eq!(
        invitation::accept(&mut conn, &tokens[0], PASSWORD, no_projection)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        invitation::accept(&mut conn, &tokens[1], PASSWORD, no_projection)
            .await
            .unwrap(),
        Some(PENDING)
    );
    assert_eq!(
        invitation::accept(&mut conn, &tokens[1], PASSWORD, no_projection)
            .await
            .unwrap(),
        None
    );
    assert!(digest(&audit).await.is_none());
    assert_eq!(
        issue(&pool, ACTOR, PENDING, authority, no_delivery)
            .await
            .unwrap(),
        Outcome::NotPending
    );
}

const SEED: &str = "
INSERT INTO public.users (id, email, hashed_password, is_active, invitation_pending, invitation_digest, language)
VALUES (4101, 'issuer@example.com', 'synthetic', true, false, NULL, 'en'),
       (4102, 'invitee@example.com', 'synthetic', false, true, repeat('a',64), 'fr'),
       (4103, 'already-active@example.com', 'synthetic', true, false, NULL, NULL);
INSERT INTO public.roles(id, code) VALUES (4100,'synthetic-invitation-issuer');
INSERT INTO public.privileges(id, code) VALUES (4100,'UPDATE_USER');
INSERT INTO public.role_privileges (role_id, privilege_id) VALUES (4100,4100);
INSERT INTO public.assignments (user_id, role_id, is_default) VALUES (4101,4100,true);
";

const DEFERRED_FAILURE: &str = "
CREATE FUNCTION public.synthetic_invitation_failure() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE SQLSTATE 'P7602' USING MESSAGE='synthetic-confidential';
END;
$$;
CREATE CONSTRAINT TRIGGER synthetic_invitation_failure AFTER UPDATE ON public.users
DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
WHEN (NEW.id=4102 AND NEW.invitation_digest IS DISTINCT FROM OLD.invitation_digest)
EXECUTE FUNCTION public.synthetic_invitation_failure();
";
