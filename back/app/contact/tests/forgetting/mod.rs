use std::time::Duration;

use chrono::Utc;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use super::*;
use crate::{
    app::contact::{acquisition::{self, Failure}, edits},
    core::{database, settings::Settings, user::Profile},
};

async fn role(
    db: &mut PgConnection,
    user: i32,
    codes: &[&str],
    default_role: bool,
) -> Result<i32, sqlx::Error> {
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("contact-fence-{}", Uuid::new_v4()))
        .fetch_one(&mut *db)
        .await?;
    let granted = sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(codes)
    .execute(&mut *db)
    .await?;
    assert_eq!(granted.rows_affected(), codes.len() as u64);
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,$3)")
        .bind(user)
        .bind(role)
        .bind(default_role)
        .execute(db)
        .await?;
    Ok(role)
}

async fn account(db: &mut PgConnection) -> Result<(i32, Actor), sqlx::Error> {
    let tag = Uuid::new_v4();
    let email = format!("contact-fence-{tag}@example.org");
    let (agent,user) = sqlx::query_as(
        "WITH owner AS (INSERT INTO public.users (email,hashed_password,is_active)
         VALUES ($1,'synthetic',true) RETURNING id), title AS (
         INSERT INTO public.titles (label,gender) VALUES ('Fixture Contact','N') RETURNING id)
         INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Synthetic','Contact' FROM owner CROSS JOIN title RETURNING id,user_id",
    ).bind(&email).bind(format!("contact-fence-{tag}")).fetch_one(&mut *db).await?;
    let role_id = role(db, user, &["CONTACT_EDIT", "MEMORY_EDIT"], true).await?;
    Ok((
        agent,
        Actor {
            user: Profile {
                id: user,
                email,
                display_name: None,
                language: None,
                document_open_mode: "inline".into(),
                document_library_mode: "default".into(),
                is_active: true,
                invitation_pending: false,
                avatar_url: None,
                created_at: Utc::now(),
            },
            role_id: Some(role_id),
            web_session: true,
            session_family: None,
            auth_version: 0,
            api_token_label: None,
            api_token_hash: None,
        },
    ))
}

fn phone(raw: &str, normalized: &str, country: Option<&str>) -> Value {
    json!({"type":"phone","value":raw,"normalized_value":normalized,"start":1,
           "end":1+raw.chars().count(),"country":country,"platform":null})
}

async fn job(
    db: &mut PgConnection,
    owner: i32,
    coordinate: Value,
    status: &str,
    lease: Option<Uuid>,
    seconds: i32,
) -> Result<Uuid, sqlx::Error> {
    // The global acquisition worker may be running in a sibling test. These
    // pending/retry observations exercise cancellation, never admission.
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.contact_discovery_jobs
             (id,agent_id,source_kind,source_ref,observation_key,coordinate,context,status,
              lease_token,lease_expires_at,prepared,available_at)
         VALUES ($1,$2,'synthetic','test',$3,$4,'{}'::jsonb,$5,$6,
                 CASE WHEN $6::uuid IS NULL THEN NULL ELSE clock_timestamp()+$7::int*interval '1 second' END,
                 '{\"action\":\"known\"}'::jsonb,clock_timestamp()+interval '1 day')",
    ).bind(id).bind(owner).bind(id.simple().to_string()).bind(coordinate).bind(status).bind(lease)
        .bind(seconds).execute(db).await?;
    Ok(id)
}

async fn claimed(
    db: &PgPool,
    id: Uuid,
    token: Uuid,
) -> Result<acquisition::Job, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,agent_id,source_kind,source_ref,coordinate,context,prepared,$2::uuid AS token
         FROM public.contact_discovery_jobs WHERE id=$1",
    ).bind(id).bind(token).fetch_one(db).await
}

async fn state(db: &PgPool, id: Uuid) -> Result<(String, Option<Uuid>, Option<Uuid>), sqlx::Error> {
    sqlx::query_as(
        "SELECT status,contact_item_id,lease_token FROM public.contact_discovery_jobs WHERE id=$1",
    )
    .bind(id)
    .fetch_one(db)
    .await
}

async fn retained_references(
    db: &mut PgConnection,
    agent: i32,
    contact: Uuid,
) -> Result<(Uuid, Uuid, Uuid, Uuid), sqlx::Error> {
    let link = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work (id,label,objective,ai,cost,agent_id,contact_memory_item_id)
                 VALUES ($1,'Synthetic contact task','Keep this task',false,0,$2,$3)",
    )
    .bind(link)
    .bind(agent)
    .bind(contact)
    .execute(&mut *db)
    .await?;
    let calendar_event = Uuid::new_v4();
    sqlx::query(
        "WITH service AS (INSERT INTO public.services (code,label,description,connection_schema)
            VALUES ($1,'Synthetic Contact event','','{}') RETURNING id),
         connection AS (INSERT INTO public.connections (service_id,agent_id,active)
            SELECT service.id,$2,true FROM service RETURNING id),
         feed AS (INSERT INTO public.calendar_feeds (connection_id,label,source_kind)
            SELECT connection.id,'Synthetic Contact feed','internal' FROM connection RETURNING id),
         event AS (INSERT INTO public.calendar_events (id,calendar_id,uid,contact_id,content_encrypted,
                                                      content_hash,start_at,end_at)
            SELECT $3,feed.id,$1,$4,'opaque event content',repeat('0',64),now(),now()+interval '1 hour' FROM feed RETURNING id)
         INSERT INTO public.calendar_event_revisions (id,event_id,contact_id,revision,content_encrypted,deleting)
            SELECT $5,event.id,$4,1,'opaque historical content',false FROM event",
    ).bind(format!("contact-calendar-{calendar_event}")).bind(agent).bind(calendar_event).bind(contact)
        .bind(Uuid::new_v4()).execute(&mut *db).await?;
    let (message, round) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        "WITH room AS (INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,kind,conversation_type)
             SELECT $1::uuid,feed.connection_id,($1::uuid)::text,'Synthetic Contact room','direct','text'
             FROM public.calendar_feeds feed JOIN public.calendar_events event ON event.calendar_id=feed.id
             WHERE event.id=$2 RETURNING id,connection_id),
         message AS (INSERT INTO public.messenger_messages
                 (id,connection_id,platform,remote_message_id,direction,messenger_room_id,contact_memory_item_id,text)
             SELECT $3::uuid,room.connection_id,'matrix',($3::uuid)::text,'inbound',room.id,$4,'Keep this message'
             FROM room RETURNING id)
         INSERT INTO public.conversation_rounds (id,room_id,contact_memory_item_id)
             SELECT $5,room.id,$4 FROM room CROSS JOIN message",
    ).bind(Uuid::new_v4()).bind(calendar_event).bind(message).bind(contact).bind(round).execute(db).await?;
    Ok((link, calendar_event, message, round))
}

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration PostgreSQL"]
async fn postgres_contact_forget_revokes_matching_phone_leases_and_fences_late_results()
-> Result<(), Box<dyn std::error::Error>> {
    let cfg = Settings::from_env()?;
    assert_eq!(cfg.app_env, "test");
    assert_eq!(cfg.database.name, "rust_test");
    let db = database::pool(&cfg.database);
    let mut setup = db.begin().await?;
    let (owner, mut editor) = account(&mut setup).await?;
    let (other, outsider) = account(&mut setup).await?;
    let right_role = editor.role_id.unwrap();
    let contact_only = role(&mut setup, editor.user.id, &["CONTACT_EDIT"], false).await?;
    let input = serde_json::from_value(
        json!({"agent_id":owner,"display_name":"Synthetic UK card",
        "coordinates":{"phone_numbers":[{"number":"020 7946 0958 ext. 004","country":"United Kingdom"}]}}),
    )?;
    let card = edits::create(&mut setup, None, input)
        .await
        .map_err(|_| "contact fixture creation failed")?;
    let contact = card.card.memory_item_id;
    let other_card_input = serde_json::from_value(
        json!({"agent_id":owner,"display_name":"Synthetic retained card",
        "email":"retained@example.org"}),
    )?;
    let retained = edits::create(&mut setup, None, other_card_input)
        .await
        .map_err(|_| "retained contact fixture creation failed")?
        .card.memory_item_id;
    let intl = phone("＋44 20 7946 0958 x004", "+442079460958;ext=004", None);
    let national = phone(
        "020 7946 0958 ext. 004",
        "020 7946 0958 ext. 004",
        Some("GB"),
    );
    let keep = phone("+44 20 7946 0958 ext. 4", "+442079460958;ext=4", None);
    let pending = job(&mut setup, owner, intl.clone(), "pending", None, 0).await?;
    let retry = job(&mut setup, owner, national, "retry", None, 0).await?;
    let token = Uuid::new_v4();
    let running = job(&mut setup, owner, intl.clone(), "running", Some(token), 120).await?;
    let old_token = Uuid::new_v4();
    let expired = job(
        &mut setup,
        owner,
        intl.clone(),
        "running",
        Some(old_token),
        -20,
    )
    .await?;
    let known_token = Uuid::new_v4();
    let linked = job(
        &mut setup,
        owner,
        intl.clone(),
        "running",
        Some(known_token),
        120,
    )
    .await?;
    let different_extension = job(&mut setup, owner, keep, "pending", None, 0).await?;
    let other_link = job(&mut setup, owner, intl.clone(), "retry", None, 0).await?;
    sqlx::query("UPDATE public.contact_discovery_jobs SET contact_item_id=$2 WHERE id=$1")
        .bind(other_link)
        .bind(retained)
        .execute(&mut *setup)
        .await?;
    let foreign = job(&mut setup, other, intl.clone(), "pending", None, 0).await?;
    let mut wrong_span = intl;
    wrong_span["end"] = json!(1);
    let malformed = job(&mut setup, owner, wrong_span, "retry", None, 0).await?;
    let (work, event, message, round) = retained_references(&mut setup, owner, contact).await?;
    setup.commit().await?;

    let stale = claimed(&db, expired, old_token).await?;
    let wrong = claimed(&db, running, Uuid::new_v4()).await?;
    let valid = claimed(&db, linked, known_token).await?;
    let late_job = claimed(&db, running, token).await?;
    let mut tx = db.begin().await?;
    assert_eq!(acquisition::apply_in(&mut tx, &stale).await, Err(Failure::LostLease));
    assert_eq!(acquisition::apply_in(&mut tx, &wrong).await, Err(Failure::LostLease));
    assert_eq!(acquisition::apply_in(&mut tx, &valid).await, Ok(Some(contact)));
    tx.commit().await?;
    assert_eq!(
        state(&db, linked).await?,
        ("success".to_owned(), Some(contact), None)
    );

    let mut tx = db.begin().await?;
    editor.role_id = Some(contact_only);
    assert!(matches!(
        forget_in(&mut tx, &editor, contact).await,
        Err(ContactForgetError::Forbidden)
    ));
    assert!(matches!(
        forget_in(&mut tx, &outsider, contact).await,
        Err(ContactForgetError::NotFound)
    ));
    editor.role_id = Some(right_role);
    assert!(matches!(
        forget_in(&mut tx, &editor, contact).await,
        Err(ContactForgetError::Database(sqlx::Error::Protocol(_)))
    ));
    // The failed savepoint did not cancel even a job whose key matched.
    tx.commit().await?;
    assert_eq!(
        state(&db, running).await?,
        ("running".to_owned(), None, Some(token))
    );
    assert_eq!(state(&db, linked).await?.1, Some(contact));
    sqlx::query("DELETE FROM public.contact_discovery_jobs WHERE id=$1")
        .bind(malformed)
        .execute(&db)
        .await?;

    let mut retirement = db.begin().await?;
    let report = forget_in(&mut retirement, &editor, contact).await?;
    assert_eq!(report.cleared["tasks"], 1);
    assert_eq!(report.cleared["messages"], 1);
    assert_eq!(report.cleared["conversation_rounds"], 1);
    assert_eq!(report.cleared["calendar_events"], 1);
    assert_eq!(report.cleared["calendar_event_revisions"], 1);
    // A worker arrives with a decision already prepared. Prove it actually
    // waits for the owner's advisory lock, not merely that a replay is denied.
    let (pid_tx, pid_rx) = tokio::sync::oneshot::channel();
    let queued = db.clone();
    let late = tokio::spawn(async move {
        let mut tx = queued.begin().await?;
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx)
            .await?;
        pid_tx.send(pid).expect("test awaits worker pid");
        let outcome = acquisition::apply_in(&mut tx, &late_job).await;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(outcome)
    });
    let pid = pid_rx.await?;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE locktype='advisory' AND pid=$1 AND NOT granted)",
            ).bind(pid).fetch_one(&db).await?;
            if waiting { return Ok::<(), sqlx::Error>(()); }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await??;
    assert_eq!(
        state(&db, running).await?,
        ("running".to_owned(), None, Some(token))
    );
    retirement.commit().await?;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), late).await???,
        Err(Failure::LostLease)
    );
    for canceled in [pending, retry, running, expired, linked] {
        assert_eq!(
            state(&db, canceled).await?,
            ("ignored".to_owned(), None, None)
        );
    }
    for unchanged in [different_extension, foreign] {
        assert_eq!(state(&db, unchanged).await?.0, "pending");
    }
    assert_eq!(
        state(&db, other_link).await?,
        ("ignored".to_owned(), Some(retained), None)
    );
    let contact_is_gone: bool =
        sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM public.memory_items WHERE id=$1)")
            .bind(contact)
            .fetch_one(&db)
            .await?;
    assert!(contact_is_gone);
    let retained_message = sqlx::query_as::<_, (Option<Uuid>, String)>(
        "SELECT contact_memory_item_id,text FROM public.messenger_messages WHERE id=$1",
    )
    .bind(message)
    .fetch_one(&db)
    .await?;
    assert_eq!(retained_message, (None, "Keep this message".to_owned()));
    let round_contact = sqlx::query_scalar::<_, Option<Uuid>>(
        "SELECT contact_memory_item_id FROM public.conversation_rounds WHERE id=$1",
    )
    .bind(round)
    .fetch_one(&db)
    .await?;
    assert_eq!(round_contact, None);
    assert_eq!(
        sqlx::query_as::<_, (Option<Uuid>, String)>(
            "SELECT contact_memory_item_id,objective FROM public.work WHERE id=$1"
        )
        .bind(work)
        .fetch_one(&db)
        .await?,
        (None, "Keep this task".to_owned())
    );
    for table in ["calendar_events", "calendar_event_revisions"] {
        let predicate = if table == "calendar_events" {
            "id"
        } else {
            "event_id"
        };
        let (reference, content) = sqlx::query_as::<_, (Option<Uuid>, String)>(sqlx::AssertSqlSafe(format!(
            "SELECT contact_id,content_encrypted FROM public.{table} WHERE {predicate}=$1"
        )))
        .bind(event)
        .fetch_one(&db)
        .await?;
        assert_eq!(reference, None);
        assert_eq!(
            content,
            if table == "calendar_events" {
                "opaque event content"
            } else {
                "opaque historical content"
            }
        );
    }
    Ok(())
}
