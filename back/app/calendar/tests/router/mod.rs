use std::sync::Arc;

use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::calendar::dispatch;
use crate::core::{
    http::AppState,
    crypto::Encryption, params,
};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_services_calendar_coexist_reads() -> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_scheduled_events();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let key = Arc::new(Encryption::from_master_key(
        Some("synthetic legacy master passphrase 01"),
        false,
    )?);
    let signature = params::auth_key(&pool, &key).await?;
    let code = format!("agenda-{}", Uuid::new_v4().simple());
    let email = format!("{code}@example.invalid");
    let (user, role, agent): (i32, i32, i32) = sqlx::query_as(
        "WITH u AS (
           INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id
         ), r AS (
           INSERT INTO roles(code) VALUES($2) RETURNING id
         ), membership AS (
           INSERT INTO assignments(user_id,role_id,is_default) SELECT u.id,r.id,true FROM u,r
         ), t AS (
           INSERT INTO titles(label,gender) VALUES($2,'N') RETURNING id
         ), a AS (
           INSERT INTO agents(user_id,title_id,code,first_name,last_name)
           SELECT u.id,t.id,$2,'Synthetic','Calendar' FROM u,t RETURNING id
         ) SELECT u.id,r.id,a.id FROM u,r,a",
    )
    .bind(&email)
    .bind(&code)
    .fetch_one(&pool)
    .await?;
    let token = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":user,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(signature.as_bytes()).expect("valid test signing key"),
    )?;
    let (feed, connection): (i32, i32) = sqlx::query_as(
        "WITH s AS (
           INSERT INTO services(code,label,description,connection_schema,calendar_config)
           VALUES($1,'Provider','','{}','{\"settings\":{\"source_kind\":\"caldav\"},\"param_map\":{}}')
           RETURNING id
         ), c AS (
           INSERT INTO connections(agent_id,service_id,active) SELECT $2,s.id,true FROM s RETURNING id
         ) INSERT INTO calendar_feeds(connection_id,label,source_kind,writable,url_encrypted)
           SELECT c.id,'Synthetic 50%','caldav',true,$3 FROM c RETURNING id,connection_id",
    )
    .bind(&code)
    .bind(agent)
    .bind(key.encrypt("https://calendar.example.invalid/private?token=synthetic"))
    .fetch_one(&pool)
    .await?;
    check_scheduled_engine(&pool, &key, agent, feed).await?;
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    // A connection diagnostic must reject a non-HTTPS feed before network
    // access and leave scheduling to the explicit Calendar test endpoint.
    sqlx::query("UPDATE calendar_feeds SET source_root_encrypted=$1 WHERE id=$2")
        .bind(key.encrypt("http://calendar.example.invalid/"))
        .bind(feed)
        .execute(&pool)
        .await?;
    assert_eq!(
        crate::app::calendar::test_saved_connection(&state, connection).await,
        Some(false)
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM calendar_sync_runs WHERE calendar_id=$1)"
        )
        .bind(feed)
        .fetch_one(&pool)
        .await?
    );
    sqlx::query("UPDATE calendar_feeds SET source_root_encrypted=NULL WHERE id=$1")
        .bind(feed)
        .execute(&pool)
        .await?;
    let api = super::routes().with_state(state);
    let socket = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api/calendars", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, api).await });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build()?;
    let get = |path: &str| client.get(format!("{base}{path}")).bearer_auth(&token);
    let write = async |method: Method,
                       path: &str,
                       body: Value,
                       status: StatusCode|
           -> Result<Value, Box<dyn std::error::Error>> {
        let response = client
            .request(method, format!("{base}{path}"))
            .bearer_auth(&token)
            .json(&body)
            .send()
            .await?;
        let actual = response.status();
        let content = response.text().await?;
        assert_eq!(actual, status, "{content}");
        Ok(if content.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&content)?
        })
    };
    let resources = "/resources?query=50%25&limit=500";
    assert_eq!(get(resources).send().await?.status(), StatusCode::FORBIDDEN);
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
         SELECT $1,id FROM privileges WHERE code='CALENDAR_ACCESS'",
    )
    .bind(role)
    .execute(&pool)
    .await?;
    let read = async |path: &str| -> Result<Value, Box<dyn std::error::Error>> {
        let response = get(path).send().await?.error_for_status()?;
        Ok(serde_json::from_slice(&response.bytes().await?)?)
    };
    let (first, concurrent) = tokio::try_join!(read("/personal"), read("/personal"))?;
    assert_eq!(first, concurrent);
    assert_eq!(first.as_array().unwrap().len(), 1);
    let personal: i32 = serde_json::from_value(first[0]["id"].clone())?;
    let personal_account: i32 = serde_json::from_value(first[0]["connection_id"].clone())?;
    let version = || sqlx::query_scalar::<_, String>(
        "SELECT xmin::text FROM public.connections WHERE id=$1",
    ).bind(personal_account).fetch_one(&pool);
    let before = version().await?;
    assert_eq!(first, read("/personal").await?);
    assert_eq!(before, version().await?, "reopening must not rewrite the account");

    let entries = read(resources).await?;
    assert_eq!(entries[0]["uri"], format!("galaris://calendar/{feed}"));
    assert_eq!(read("/connection-options").await?[0]["id"], connection);
    let feeds = read(&format!("?agent_id={agent}")).await?;
    assert_eq!(read(&format!("?connection_id={connection}")).await?, feeds);
    assert_eq!(feeds[0]["resource_uri"], entries[0]["uri"]);
    assert_eq!(feeds[0]["origin"], "calendar.example.invalid");
    assert!(!feeds.to_string().contains("private"));
    let detail = read(&format!("/{feed}")).await?;
    assert_eq!(detail["resource_uri"], entries[0]["uri"]);
    assert_eq!(read(&format!("/{feed}/sync-runs")).await?, json!([]));
    assert_eq!(read(&format!("/{feed}/conflicts")).await?, json!([]));
    assert_eq!(
        read(&format!("/reminders?connection_id={connection}")).await?,
        json!({"items":[],"total":0})
    );
    assert_eq!(
        get(&format!("/{feed}/process-options"))
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:sample-import\r\nDTSTART:20300110T090000Z\r\nDTEND:20300110T100000Z\r\nSUMMARY:Imported meeting\r\nEND:VEVENT\r\nEND:VCALENDAR";
    write(Method::POST, &format!("/{feed}/import"), json!(ics), StatusCode::FORBIDDEN).await?;
    let events = format!("/{feed}/events");
    let create = json!({"summary":"Synthetic meeting","uid":"test-meeting","timezone":"UTC",
        "start":"2030-01-07T09:00:00Z","end":"2030-01-07T10:00:00Z","reminder_minutes_before":90});
    write(Method::POST, &events, create.clone(), StatusCode::FORBIDDEN).await?;
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
         SELECT $1,id FROM privileges WHERE code='CALENDAR_EDIT'",
    )
    .bind(role)
    .execute(&pool)
    .await?;
    // An editor without permission to launch processes only sees this refusal
    // inside their management scope. Other calendars stay undiscoverable.
    assert_eq!(
        get(&format!("/{feed}/process-options"))
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    let receipt = write(Method::POST, &events, create.clone(), StatusCode::CREATED).await?;
    assert_eq!(receipt["sync_state"], "pending");
    assert_eq!(
        write(Method::POST, &events, create, StatusCode::CREATED).await?,
        receipt
    );
    let event: Uuid = serde_json::from_value(receipt["event_id"].clone())?;
    let hash: String =
        sqlx::query_scalar("SELECT content_hash FROM calendar_sync_operations WHERE event_id=$1")
            .bind(event)
            .fetch_one(&pool)
            .await?;
    // Python icalendar 7.3.0 normalizes -PT90M to -PT1H30M before hashing.
    assert_eq!(
        hash,
        "21a0223df2f06548425cdcc4c9cef84b021593648881577a2ed506e1ae6adb60"
    );
    let grid = read(&format!("/events?agent_id={agent}&calendar_ids={feed}&start=2030-01-07T00:00:00Z&end=2030-01-08T00:00:00Z")).await?;
    assert_eq!(grid["items"][0]["event_id"], receipt["event_id"]);
    let selected = format!("/events?calendar_ids={feed}&calendar_ids={personal}&start=2030-01-07T00:00:00Z&end=2030-01-08T00:00:00Z");
    assert_eq!(read(&selected).await?["items"], grid["items"]);
    assert_eq!(get(&format!("{selected}&calendar_ids=-1")).send().await?.status(), StatusCode::NOT_FOUND);
    let path = format!("/{feed}/events/{event}");
    assert_eq!(read(&path).await?["summary"], "Synthetic meeting");
    assert_eq!(read(&format!("{path}/history")).await?[0]["revision"], 1);
    assert_eq!(read(&format!("{path}/actions")).await?, json!([]));
    let selection = json!({"connection_id":connection,
        "occurrences":[{"event_id":event,"recurrence_key":""}]});
    let states = client
        .post(format!("{base}/execution-states"))
        .bearer_auth(&token)
        .header("content-type", "application/json")
        .body(selection.to_string())
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(
        serde_json::from_slice::<Value>(&states.bytes().await?)?,
        json!([{"event_id":event,"recurrence_key":"","total":0,"states":{}}])
    );
    // The Python scheduler committed Work and lost the admission response.
    let trigger: Uuid = sqlx::query_scalar(
        "UPDATE calendar_triggers SET status='error' WHERE event_id=$1 RETURNING id",
    )
    .bind(event)
    .fetch_one(&pool)
    .await?;
    let work_id = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("galaris:work:{agent}:calendar:{trigger}").as_bytes(),
    );
    sqlx::query(
        "INSERT INTO work(id,agent_id,label,status,ai,cost,data)
        VALUES($1,$2,'Synthetic delivery','CREATE',true,0,$3)",
    )
    .bind(work_id)
    .bind(agent)
    .bind(json!({"calendar_trigger_id":trigger}))
    .execute(&pool)
    .await?;
    let relaunch = format!("/{feed}/executions/{trigger}/relaunch");
    let mut request = json!({"expected_event_revision":1,"request_key":Uuid::new_v4()});
    write(
        Method::POST,
        &relaunch,
        request.clone(),
        StatusCode::CONFLICT,
    )
    .await?;
    let contact = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO memory_items(id,owner_agent_id,resource_id,content_hash,read_only,
         source_managed,managed_source_kind,managed_source_ref)
         VALUES($1,$2,$3,'synthetic',true,true,'messenger_contact',$3)",
    )
    .bind(contact)
    .bind(agent)
    .bind(&code)
    .execute(&pool)
    .await?;
    let update = json!({"expected_revision":1,"description":"New context","contact_id":contact});
    let revised = write(Method::PUT, &path, update.clone(), StatusCode::OK).await?;
    assert_eq!(revised["revision"], 2);
    write(Method::PUT, &path, update, StatusCode::CONFLICT).await?;
    let admitted: (String, Uuid) =
        sqlx::query_as("SELECT status,work_id FROM calendar_triggers WHERE id=$1")
            .bind(trigger)
            .fetch_one(&pool)
            .await?;
    assert_eq!(admitted, ("submitted".to_string(), work_id));
    sqlx::query("UPDATE work SET status='ERROR' WHERE id=$1")
        .bind(work_id)
        .execute(&pool)
        .await?;
    request["expected_event_revision"] = json!(2);
    // The local dispatcher may be asleep when a user relaunches an action.
    use crate::{app::signals, core::websocket::{self, Wakeup}};
    use std::time::Duration;
    let shutdown = CancellationToken::new();
    let ready = Arc::new(tokio::sync::Notify::new());
    let (_router, _io) = websocket::attach_with_wakeups(
        axum::Router::new(),
        AppState { pool: pool.clone(), encryption: Some(key.clone()), secure_cookies: false, shutdown: shutdown.clone() },
        "https://example.invalid", &crate::WEBSOCKET_POLICIES,
        vec![signals::wakeup(), Wakeup::Notice("test.ready", ready.clone())],
    );
    tokio::time::timeout(Duration::from_secs(5), ready.notified()).await?;
    let mut synchronizations = signals::CALENDAR_SYNC.clock(Duration::from_secs(30));
    synchronizations.tick().await;
    let requested = write(Method::POST, &format!("/{feed}/test"), json!({}), StatusCode::OK).await?;
    tokio::time::timeout(Duration::from_secs(3), synchronizations.tick()).await.map_err(|_| "Calendar synchronization wakeup timed out")?;
    let mut alarms = signals::CALENDAR.clock(Duration::from_secs(15));
    alarms.tick().await;
    // A new alarm outside the former 30-second scan still changes the
    // deadline of a sleeping worker. Discovery must not admit it early.
    let soon = Utc::now() + chrono::TimeDelta::minutes(2);
    let upcoming = write(
        Method::POST, &events,
        json!({"summary":"Synthetic upcoming alarm","uid":"upcoming","timezone":"UTC",
            "start":soon,"end":soon + chrono::TimeDelta::hours(1)}),
        StatusCode::CREATED,
    ).await?;
    tokio::time::timeout(Duration::from_secs(3), alarms.tick()).await.map_err(|_| "Upcoming Calendar alarm wakeup timed out")?;
    let upcoming_id: Uuid = serde_json::from_value(upcoming["event_id"].clone())?;
    let (_, _, alarm, _, delay) = dispatch::upcoming(&pool).await?.into_iter()
        .find(|row| row.1 == upcoming_id).expect("upcoming alarm in the restart scan");
    assert!((30_000..=120_000).contains(&delay));
    dispatch::admit(&pool, &key, feed, upcoming_id, alarm, user).await.unwrap();
    assert!(dispatch::upcoming(&pool).await?.iter().any(|row| row.2 == alarm));
    write(Method::DELETE, &format!("{events}/{upcoming_id}"),
        json!({"expected_revision":1}), StatusCode::OK).await?;
    let replay = write(
        Method::POST,
        &relaunch,
        request.clone(),
        StatusCode::CREATED,
    )
    .await?;
    tokio::time::timeout(Duration::from_secs(3), alarms.tick()).await.map_err(|_| "Relaunched Calendar action wakeup timed out")?;
    shutdown.cancel();
    assert_eq!(
        write(Method::POST, &relaunch, request, StatusCode::CREATED).await?,
        replay
    );
    // A conflicting Work receipt keeps the same trigger retryable. Once the
    // matching proof arrives, concurrent dispatchers must recover it once.
    let delivery: Uuid = serde_json::from_value(replay["id"].clone())?;
    let work = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("galaris:work:{agent}:calendar:{delivery}").as_bytes(),
    );
    sqlx::query("INSERT INTO work(id,agent_id,label,status,ai,cost,data)
        VALUES($1,$2,'Synthetic recovery','ERROR',true,0,'{}')")
        .bind(work).bind(agent).execute(&pool).await?;
    let submit = || dispatch::admit(&pool, &key, feed, event, delivery, user);
    for _ in 0..2 {
        submit().await.unwrap();
        let state: (String, Option<Uuid>) = sqlx::query_as(
            "SELECT status,work_id FROM calendar_triggers WHERE id=$1",
        )
        .bind(delivery)
        .fetch_one(&pool)
        .await?;
        assert_eq!(state, ("error".into(), None));
    }
    sqlx::query("UPDATE work SET data=$2 WHERE id=$1")
        .bind(work).bind(json!({"calendar_trigger_id":delivery})).execute(&pool).await?;
    let (a, b) = tokio::join!(submit(), submit());
    a.unwrap();
    b.unwrap();
    let admitted: (String, Uuid) = sqlx::query_as(
        "SELECT status,work_id FROM calendar_triggers WHERE id=$1 AND completed_at IS NOT NULL",
    )
    .bind(delivery)
    .fetch_one(&pool)
    .await?;
    assert_eq!(admitted, ("submitted".into(), work));

    let actions = format!("{path}/actions");
    let action = json!({"instructions":"Synthetic reminder","request_key":Uuid::new_v4()});
    let created = write(Method::POST, &actions, action.clone(), StatusCode::CREATED).await?;
    assert_eq!(
        write(Method::POST, &actions, action, StatusCode::CREATED).await?,
        created
    );
    let action_id: Uuid = serde_json::from_value(created["id"].clone())?;
    let lease = Uuid::new_v4();
    sqlx::query(
        "UPDATE calendar_triggers SET lease_token=$3,lease_expires_at=now()+interval '5 minutes'
        WHERE event_id=$1 AND action_key=$2",
    )
    .bind(event)
    .bind(action_id.to_string())
    .bind(lease)
    .execute(&pool)
    .await?;
    let edit = json!({"instructions":"Updated reminder","expected_revision":1});
    write(
        Method::PUT,
        &format!("{actions}/{action_id}"),
        edit,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(read(&actions).await?[0]["instructions"], "Updated reminder");
    let leased: (Uuid, i32) = sqlx::query_as(
        "SELECT lease_token,action_revision FROM calendar_triggers
        WHERE event_id=$1 AND action_key=$2",
    )
    .bind(event)
    .bind(action_id.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(leased, (lease, 2));
    let remote = key.encrypt(concat!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:test-meeting\r\n",
        "DTSTART:20300107T090000Z\r\nDTEND:20300107T100000Z\r\n",
        "SUMMARY:Remote meeting\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    ));
    sqlx::query("UPDATE calendar_events SET conflict=true,remote_content_encrypted=$2 WHERE id=$1")
        .bind(event)
        .bind(remote)
        .execute(&pool)
        .await?;
    let resolution = json!({"expected_revision":2,"choice":"remote"});
    let resolved = write(
        Method::POST,
        &format!("{path}/resolve"),
        resolution,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(resolved["sync_state"], "synced");
    assert_eq!(resolved["contact_id"], json!(contact));
    assert_eq!(read(&path).await?["summary"], "Remote meeting");
    write(
        Method::DELETE,
        &path,
        json!({"expected_revision":3}),
        StatusCode::OK,
    )
    .await?;
    assert_eq!(read(&path).await?["deleted"], true);
    // A stale event revision takes precedence over lateness. Neither
    // terminal decision may be repeated by a later poll.
    let past = Utc::now() - chrono::TimeDelta::hours(5);
    for (case, expected) in [
        ("historical", "skipped"),
        ("revision", "cancelled"),
        ("missing", "cancelled"),
        ("cancelled", "cancelled"),
    ] {
        let body = json!({
            "summary": "Synthetic expired reminder", "timezone": "UTC",
            "uid": format!("reminder-{case}"),
            "start": past.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            "end": (past + chrono::TimeDelta::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        });
        let receipt = write(Method::POST, &events, body, StatusCode::CREATED).await?;
        let id: Uuid = serde_json::from_value(receipt["event_id"].clone())?;
        let trigger: Uuid = sqlx::query_scalar(
            "SELECT id FROM calendar_triggers WHERE event_id=$1 AND status='scheduled'",
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        if case == "revision" {
            sqlx::query("UPDATE calendar_triggers SET event_revision=event_revision+1,
                lease_token=$2,lease_expires_at=now()+interval '1 second' WHERE id=$1")
                .bind(trigger).bind(Uuid::new_v4()).execute(&pool).await?;
        } else if case == "missing" {
            sqlx::query("UPDATE calendar_triggers SET recurrence_key='T:2000-01-01T00:00:00+00:00' WHERE id=$1")
                .bind(trigger).execute(&pool).await?;
        } else if case == "cancelled" {
            // Keep the revision and occurrence identity unchanged so the worker
            // must read the cancellation from the calendar document.
            let content = format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:reminder-cancelled\r\nDTSTART:{}\r\nDTEND:{}\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
                past.format("%Y%m%dT%H%M%SZ"),
                (past + chrono::TimeDelta::hours(1)).format("%Y%m%dT%H%M%SZ"),
            );
            sqlx::query("UPDATE calendar_events SET content_encrypted=$2 WHERE id=$1")
                .bind(id).bind(key.encrypt(&content)).execute(&pool).await?;
        }
        // On restart a leased, overdue reminder must be retried at lease expiry
        // without another notification or a full polling interval.
        let stop = CancellationToken::new();
        let worker = tokio::spawn(dispatch::serve(pool.clone(), key.clone(), stop.clone()));
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let pending: bool = sqlx::query_scalar("SELECT status='scheduled' FROM calendar_triggers WHERE id=$1")
                    .bind(trigger).fetch_one(&pool).await?;
                if !pending { return Ok::<(), sqlx::Error>(()); }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await;
        stop.cancel();
        worker.await?;
        result.map_err(|_| format!("Calendar worker timed out for {case}"))??;
        dispatch::admit(&pool, &key, feed, id, trigger, user).await.unwrap();
        let outcome: String = sqlx::query_scalar(
            "SELECT status FROM calendar_triggers WHERE id=$1 AND work_id IS NULL AND process_run_id IS NULL",
        )
        .bind(trigger)
        .fetch_one(&pool)
        .await?;
        assert_eq!(outcome, expected);
    }
    // A worker returning after a long outage can still submit a scheduled
    // alarm, and a second dispatcher must recover the same receipt.
    let missed = write(
        Method::POST,
        &events,
        json!({"summary":"Scheduled before outage","uid":"already-scheduled","timezone":"UTC",
            "start":past, "end":past + chrono::TimeDelta::hours(1)}),
        StatusCode::CREATED,
    )
    .await?;
    let missed_event: Uuid = serde_json::from_value(missed["event_id"].clone())?;
    let scheduled: Uuid = sqlx::query_scalar(
        "UPDATE public.calendar_triggers SET created_at=occurrence_at-interval '1 day'
         WHERE event_id=$1 RETURNING id",
    )
    .bind(missed_event)
    .fetch_one(&pool)
    .await?;
    let known = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("galaris:work:{agent}:calendar:{scheduled}").as_bytes(),
    );
    sqlx::query(
        "INSERT INTO work(id,agent_id,label,status,ai,cost,data)
                 VALUES($1,$2,'Synthetic prior admission','ERROR',true,0,$3)",
    )
    .bind(known)
    .bind(agent)
    .bind(json!({"calendar_trigger_id":scheduled}))
    .execute(&pool)
    .await?;
    for _ in 0..2 {
        dispatch::admit(&pool, &key, feed, missed_event, scheduled, user)
            .await
            .unwrap();
        let recovered: (String, Option<Uuid>) =
            sqlx::query_as("SELECT status,work_id FROM calendar_triggers WHERE id=$1")
                .bind(scheduled)
                .fetch_one(&pool)
                .await?;
        assert_eq!(recovered, ("submitted".into(), Some(known)));
    }

    // A two-year reminder is due before its occurrence enters the regular
    // index window. Both occurrences must be discoverable from the queue.
    let far = Utc::now() + chrono::TimeDelta::days(732);
    let far_entry = write(
        Method::POST, &events,
        json!({"summary":"L".repeat(501),"description":"D".repeat(20001),"location":"R".repeat(1001),
               "uid":"far","timezone":"UTC","start":far,"end":far + chrono::TimeDelta::hours(1),
               "rrule":"FREQ=DAILY;COUNT=2","reminder_minutes_before":730*1440}),
        StatusCode::CREATED,
    ).await?;
    let far_event: Uuid = serde_json::from_value(far_entry["event_id"].clone())?;
    let due: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM calendar_triggers WHERE event_id=$1
           AND status='scheduled' AND occurrence_at BETWEEN now() AND now()+interval '4 days'",
    )
    .bind(far_event)
    .fetch_one(&pool)
    .await?;
    assert_eq!(due, 2);
    let details = read(&format!("{events}/{far_event}")).await?;
    assert_eq!(details["description"], "D".repeat(20001));
    assert_eq!(details["summary"], "L".repeat(501));
    assert_eq!(details["location"], "R".repeat(1001));
    let feed_path = format!("/{feed}");
    let start = Utc::now() + chrono::TimeDelta::days(5);
    let series = write(
        Method::POST, &events,
        json!({"summary":"Synthetic series","uid":"synthetic-series","timezone":"UTC",
            "start":start,"end":start + chrono::TimeDelta::hours(1),
            "rrule":"FREQ=DAILY;COUNT=135","reminder_minutes_before":15}),
        StatusCode::CREATED,
    ).await?;
    let series_id: Uuid = serde_json::from_value(series["event_id"].clone())?;
    // Exercise a full projection batch and a partial one. Replaying identical
    // settings must leave the projection and all existing dispatches alone.
    let versions = || sqlx::query_as::<_, (i64, i64, Vec<String>)>(
        "SELECT count(*),count(DISTINCT o.recurrence_key),array_agg(t.xmin::text ORDER BY t.id)
         FROM public.calendar_occurrences o JOIN public.calendar_triggers t
           ON t.event_id=o.event_id AND t.recurrence_key=o.recurrence_key
         WHERE o.event_id=$1 AND t.occurrence_at=o.start_at-interval '15 minutes'
           AND t.status='scheduled' AND t.event_revision=o.event_revision",
    ).bind(series_id).fetch_one(&pool);
    let projected = versions().await?;
    assert_eq!((projected.0, projected.1), (135, 135));
    // Two simultaneous requests for an expired window must restore it with
    // the same occurrence IDs and leave the scheduled reminders intact.
    sqlx::query("UPDATE calendar_projection_windows SET built_at=now()-interval '31 days' WHERE event_id=$1")
        .bind(series_id).execute(&pool).await?;
    let from = (start - chrono::TimeDelta::hours(1)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let to = (start + chrono::TimeDelta::hours(2)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let range = format!("/events?agent_id={agent}&calendar_ids={feed}&start={from}&end={to}");
    let (left, right) = tokio::try_join!(read(&range), read(&range))?;
    assert_eq!(left, right);
    assert!(left["items"].as_array().unwrap().iter().any(|row| row["event_id"] == series["event_id"]));
    let coverage = || sqlx::query_scalar::<_, String>(
        "SELECT xmin::text FROM calendar_projection_windows WHERE event_id=$1
           AND built_at>now()-interval '30 days'",
    ).bind(series_id).fetch_all(&pool);
    let restored = coverage().await?;
    assert_eq!(restored.len(), 1);
    assert_eq!(read(&range).await?, left);
    assert_eq!(coverage().await?, restored);
    let before = read(&feed_path).await?;
    write(Method::PUT, &feed_path, json!({"actions_enabled":true}), StatusCode::OK).await?;
    assert_eq!(read(&feed_path).await?["updated_at"], before["updated_at"]);
    assert_eq!(versions().await?, projected);

    let occurrence = left["items"].as_array().unwrap().iter()
        .find(|row| row["event_id"] == series["event_id"]).unwrap();
    write(
        Method::PUT, &format!("{events}/{series_id}"),
        json!({"expected_revision":1,"scope":"occurrence",
            "recurrence_key":occurrence["recurrence_key"],"summary":"Synthetic override"}),
        StatusCode::OK,
    ).await?;
    sqlx::query("UPDATE calendar_projection_windows SET built_at=now()-interval '31 days' WHERE event_id=$1")
        .bind(series_id).execute(&pool).await?;
    let reopened = read(&range).await?;
    assert!(reopened["items"].as_array().unwrap().iter().any(|row|
        row["occurrence_id"] == occurrence["occurrence_id"]
            && row["summary"] == "Synthetic override"
            && row["revision"] == 2));

    write(
        Method::POST,
        "",
        json!({"connection_id":connection,"label":"Extra"}),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await?;
    write(
        Method::PUT,
        &feed_path,
        json!({"label":"Revised 50%"}),
        StatusCode::OK,
    )
    .await?;
    let test_feed = format!("{feed_path}/test");
    let run = write(Method::POST, &test_feed, json!({}), StatusCode::OK).await?;
    assert!(run["sync_run_id"].is_string());
    assert_eq!(requested["sync_run_id"], run["sync_run_id"]);
    assert_eq!(
        write(Method::POST, &test_feed, json!({}), StatusCode::OK).await?,
        run
    );
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await?;
    assert_eq!(read(resources).await?, json!([]));
    write(
        Method::DELETE,
        &feed_path,
        json!({}),
        StatusCode::NO_CONTENT,
    )
    .await?;
    sqlx::query("UPDATE agents SET deleted_at=now() WHERE id=$1")
        .bind(agent)
        .execute(&pool)
        .await?;
    assert_eq!(read("/connection-options").await?, json!([]));
    assert_eq!(
        get(&format!("/{feed}")).send().await?.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&format!("/{feed}/process-options"))
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );

    // Managing all agents must never confer access to another person's account.
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='AGENT_MANAGE_ALL'")
        .bind(role).execute(&pool).await?;
    let other: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id",
    ).bind(format!("other-{email}")).fetch_one(&pool).await?;
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO services(code,label,description,connection_schema,calendar_config)
         VALUES($1,'Additional calendar','',$2,$3) RETURNING id",
    )
    .bind(format!("personal-{}", Uuid::new_v4().simple()))
    .bind(json!({"params":{"url":{"type":"password"}}}))
    .bind(json!({"settings":{"source_kind":"caldav"},"param_map":{"url":"url"}}))
    .fetch_one(&pool).await?;
    let external = async |owner: i32| {
        sqlx::query_scalar::<_, i32>(
            "INSERT INTO connections(user_id,service_id,active) VALUES($1,$2,true) RETURNING id",
        ).bind(owner).bind(service).fetch_one(&pool).await
    };
    let account = external(user).await?;
    let private_account = external(other).await?;
    let private: i32 = sqlx::query_scalar(
        "INSERT INTO calendar_feeds(connection_id,label,source_kind)
         VALUES($1,'Additional calendar','caldav') RETURNING id",
    ).bind(private_account).fetch_one(&pool).await?;
    let user_options = async || -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        Ok(read("/connection-options").await?.as_array().unwrap().iter()
            .filter(|option| option["agent_id"].is_null()).cloned().collect())
    };
    let options = user_options().await?;
    assert_eq!(options.len(), 1);
    assert_eq!(options[0]["id"], account);
    let lookup = format!("?connection_id={account}");
    assert_eq!(get(&lookup).send().await?.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(read("/personal").await?, first);
    sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value) VALUES($1,'url',$2)")
        .bind(account).bind(key.encrypt("https://calendar.example.invalid/secret"))
        .execute(&pool).await?;
    let provider = read(&lookup).await?;
    assert!(!provider.to_string().contains("secret"));
    let own: i32 = serde_json::from_value(provider[0]["id"].clone())?;
    let mine = read("/personal").await?;
    assert_eq!(mine.as_array().unwrap().len(), 2);
    assert_eq!(mine[0]["id"], personal);
    assert_eq!(mine[1]["id"], own);
    assert_eq!(mine[1]["agent_id"], Value::Null);
    assert_eq!(mine[1]["actions_enabled"], false);
    write(Method::PUT, &format!("/{own}"), json!({"actions_enabled":true}),
        StatusCode::UNPROCESSABLE_ENTITY).await?;
    let search = read("/resources?query=Additional").await?;
    assert_eq!(search.as_array().unwrap().len(), 1);
    assert_eq!(search[0]["id"], own);
    assert_eq!(read(&format!("/{own}/sync-runs")).await?, json!([]));
    assert_eq!(read(&format!("/{own}/conflicts")).await?, json!([]));
    for path in [
        format!("?connection_id={private_account}"), format!("/{private}"),
        format!("/{private}/sync-runs"), format!("/{private}/conflicts"),
    ] {
        assert_eq!(get(&path).send().await?.status(), StatusCode::NOT_FOUND);
    }

    let import = format!("/{personal}/import");
    write(Method::POST, &format!("/{private}/import"), json!(ics), StatusCode::NOT_FOUND).await?;
    write(Method::POST, &import, json!("invalid"), StatusCode::UNPROCESSABLE_ENTITY).await?;
    let imported = write(Method::POST, &import, json!(ics), StatusCode::OK).await?;
    assert_eq!(imported[0]["uid"], "sample-import");
    assert_eq!(write(Method::POST, &import, json!(ics), StatusCode::OK).await?, imported);
    write(Method::POST, &import, json!(ics.replace("Imported", "Changed")), StatusCode::CONFLICT).await?;

    let appointment = write(Method::POST, &format!("/{personal}/events"), json!({
        "summary":"Private meeting","timezone":"UTC",
        "start":"2030-01-08T09:00:00Z","end":"2030-01-08T10:00:00Z"
    }), StatusCode::CREATED).await?;
    let appointment_id = appointment["event_id"].as_str().unwrap();
    let personal_path = format!("/{personal}/events/{appointment_id}");
    assert_eq!(read(&format!("{personal_path}/history")).await?[0]["revision"], 1);
    assert_eq!(get(&format!("{personal_path}/actions")).send().await?.status(), StatusCode::NOT_FOUND);
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM calendar_triggers WHERE event_id=$1)",
    ).bind(appointment_id.parse::<Uuid>()?).fetch_one(&pool).await?);
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(account).execute(&pool).await?;
    assert_eq!(read("/personal").await?, first);
    assert!(user_options().await?.is_empty());
    assert_eq!(read("/resources?query=Additional").await?, json!([]));
    assert_eq!(get(&format!("/{own}/sync-runs")).send().await?.status(), StatusCode::NOT_FOUND);
    server.abort();
    Ok(())
}

async fn check_scheduled_engine(
    pool: &sqlx::PgPool,
    key: &Encryption,
    agent: i32,
    feed: i32,
) -> Result<(), sqlx::Error> {
    use crate::app::calendar::trigger_event::{Receipt, Target, Trigger};
    use crate::app::process::scheduled_admission::check_scheduled_delivery;
    let mut tx = pool.begin().await?;
    let trigger = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema)
        VALUES('n8n','n8n','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE calendar_feeds SET actions_enabled=true,active=true WHERE id=$1")
        .bind(feed)
        .execute(&mut *tx)
        .await?;
    let definition:i32=sqlx::query_scalar(
        "WITH share AS (INSERT INTO share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'process') RETURNING id)
         INSERT INTO process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
         SELECT $1,s.id,$2,'Synthetic Calendar external',share.id,'process'
         FROM services s CROSS JOIN share WHERE s.code='n8n' RETURNING id")
        .bind(agent).bind(trigger.simple().to_string()).fetch_one(&mut *tx).await?;
    let due = || Trigger {
        id: trigger,
        agent,
        target: Target::Process { definition, by_agent: false },
        effect: Default::default(),
    };
    let Receipt::Submitted { process: Some(run), work: None } = due().emit(pool, &mut tx, key).await? else {
        panic!("expected a scheduled Process");
    };
    assert!(matches!(due().emit(pool, &mut tx, key).await?,
        Receipt::Submitted { process: Some(id), work: None } if id == run));
    sqlx::query(
        "WITH e AS (INSERT INTO calendar_events
             (id,calendar_id,uid,process_definition_id,content_encrypted,content_hash,start_at,end_at)
         VALUES(gen_random_uuid(),$1,'synthetic',$2,'synthetic','test',now(),now()+interval '1 hour')
         RETURNING id)
         INSERT INTO calendar_triggers (id,calendar_id,event_id,recurrence_key,action_key,event_revision,
             fingerprint,event_uid,occurrence_at,process_run_id,status,dispatch_encrypted)
         SELECT $3,$1,e.id,'once','process',1,'synthetic','synthetic',now(),$4,'submitted','synthetic' FROM e")
        .bind(feed).bind(definition).bind(trigger).bind(run).execute(&mut *tx).await?;
    assert!(check_scheduled_delivery(&mut tx, run).await.unwrap());
    sqlx::query("UPDATE calendar_events SET deleted_at=now() WHERE id=(SELECT event_id FROM calendar_triggers WHERE id=$1)")
        .bind(trigger).execute(&mut *tx).await?;
    assert!(check_scheduled_delivery(&mut tx, run).await.unwrap());
    sqlx::query("UPDATE process_definitions SET archived=true WHERE id=$1")
        .bind(definition)
        .execute(&mut *tx)
        .await?;
    assert!(!check_scheduled_delivery(&mut tx, run).await.unwrap());
    tx.rollback().await
}
