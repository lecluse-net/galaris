use super::*;
use crate::core::{database, settings::Settings as Environment};

#[test]
fn quiet_dream_recovers_on_a_gap_and_honors_earlier_deadlines() {
    let now = DateTime::parse_from_rfc3339("2026-01-01T10:00:00Z").unwrap().to_utc();
    let poll = Duration::from_secs(1);
    let at = now + chrono::Duration::seconds(3);
    assert_eq!(
        next_wait(Outcome::Empty, poll, 4, true, now, None),
        Duration::from_secs(300)
    );
    assert_eq!(
        next_wait(Outcome::Empty, poll, 4, false, now, None),
        Duration::from_secs(15)
    );
    for outcome in [Outcome::Empty, Outcome::Disabled, Outcome::Voice, Outcome::Work] {
        assert_eq!(
            next_wait(outcome, poll, 4, true, now, Some(at)),
            Duration::from_secs(3)
        );
    }
    let late = now + chrono::Duration::hours(14) - chrono::Duration::seconds(2);
    assert_eq!(
        next_wait(Outcome::Empty, poll, 4, true, late, None),
        Duration::from_secs(2)
    );
}

#[tokio::test]
#[ignore = "requires a synchronized disposable PostgreSQL database"]
async fn postgres_dream_scheduler_pauses_reclaims_and_projects_once()
-> Result<(), Box<dyn std::error::Error>> {
    let env = Environment::from_env()?;
    assert_eq!(env.app_env, "test");
    assert_eq!(env.database.name, "rust_test");
    let pool = database::pool(&env.database);
    let mut tx = pool.begin().await?;
    // Keep the global activity and candidate set independent of previous synthetic tests.
    // All fixture changes, including this isolation, disappear on rollback.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE public.work SET paused=true WHERE status IN ('CREATE','EXEC','DISPATCH','PLAN') AND NOT paused").execute(&mut *tx).await?;
    sqlx::query("UPDATE public.voice_sessions SET status='COMPLETED' WHERE status='ACTIVE'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE public.dream_receipts SET status='error' WHERE
        (mechanism_key=ANY($1) OR (mechanism_key='memory.file_catalogue' AND subject_kind='file_directory'))
        AND status IN ('running','retry')").bind(MECHANISMS.as_slice()).execute(&mut *tx).await?;
    sqlx::query("UPDATE file_index_runs SET status='cancelled' WHERE status IN ('queued','running','retry')")
        .execute(&mut *tx).await?;
    sqlx::query(concat!(
        "INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,status)
         SELECT gen_random_uuid(),$1,'process_projection',subject,'success' FROM (",
        include_str!("../../scheduler/process/pending.sql"),
        ") pending"
    ))
    .bind(process::KEY)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE node_kind='document' AND deleted_at IS NULL").execute(&mut *tx).await?;
    sqlx::query("UPDATE public.document_tags SET deleted_at=now() WHERE deleted_at IS NULL")
        .execute(&mut *tx)
        .await?;
    let source = Uuid::new_v4();
    let folder = Uuid::new_v4();
    let (agent,user)=sqlx::query_as::<_,(i32,i32)>(
  "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id),
   usr AS (INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id)
   INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
   SELECT $2,usr.id,title.id,'Ana','Field' FROM title,usr RETURNING id,user_id"
 ).bind(format!("dream-{source}@example.invalid")).bind(format!("dream-{}",source.simple())).fetch_one(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost,objective,status)
   VALUES($1,'Synthetic',$2,$3,false,0,'Synthetic objective','CREATE')",
    )
    .bind(source)
    .bind(agent)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    sqlx::query("WITH shares AS (INSERT INTO public.share_configs(id,resource_kind)
   VALUES(gen_random_uuid(),'document') RETURNING id)
   INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,provider_code,resource_id,content,
   content_hash,media_type,size_bytes,summary_pending)
   SELECT $1,id,'document','Synthetic source',$2,'native',$3,'<p>Synthetic</p>',repeat('a',64),'text/html',16,true FROM shares")
   .bind(source).bind(agent).bind(source.to_string()).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash,content,node_kind)
    VALUES($1,$2,$3,repeat('a',64),'existing summary','document')")
   .bind(source).bind(agent).bind(source.to_string()).execute(&mut *tx).await?;
    sqlx::query(
        "WITH shares AS (INSERT INTO public.share_configs(id,resource_kind)
    VALUES(gen_random_uuid(),'document') RETURNING id)
    INSERT INTO public.document_tags(id,user_id,name,share_id,share_kind)
    SELECT $1,$2,'Synthetic folder',id,'document' FROM shares",
    )
    .bind(folder)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    let mut batch = Batch::new(None);
    sqlx::query(
        "INSERT INTO public.params(name,value)
         VALUES('DREAM_CLAIM_TIMEOUT_SECONDS','300'),('DREAM_LEASE_SECONDS','60')
         ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .execute(&mut *tx)
    .await?;
    let mut config = settings(&mut tx).await?;
    assert_eq!(config.lease, 60);
    assert_eq!(config.timeout, Duration::from_secs(300));
    assert_eq!(
        super::super::manual::budget_seconds(&mut tx).await.unwrap(),
        300.
    );
    let (runtime, _observations) = watch::channel(Snapshot::starting());
    assert!(config.enabled);
    assert!(matches!(
        select(&mut tx, &config, &runtime, &mut batch).await?,
        (None, Outcome::Work, _)
    ));
    assert!(pause(&mut tx, false).await?.is_none());
    sqlx::query("UPDATE public.work SET next_attempt_at=now()+interval '1 hour' WHERE id=$1")
        .bind(source)
        .execute(&mut *tx)
        .await?;
    assert!(pause(&mut tx, true).await?.is_none());
    config.enabled = false;
    assert!(
        select(&mut tx, &config, &runtime, &mut batch)
            .await?
            .0
            .is_none()
    );
    config.enabled = true;
    event_launch_order(&mut tx, &config, &runtime, user).await?;
    let first = select(&mut tx, &config, &runtime, &mut batch)
        .await?
        .0
        .unwrap();
    assert_eq!(first.identity(), Some(source));
    assert!(
        select(&mut tx, &config, &runtime, &mut batch)
            .await?
            .0
            .is_none()
    );
    let mut competitor = pool.begin().await?;
    assert!(
        select(&mut competitor, &config, &runtime, &mut batch)
            .await?
            .0
            .is_none()
    );
    competitor.rollback().await?;
    sqlx::query("WITH s AS (INSERT INTO public.services(code,label,description,connection_schema)
     VALUES($1,'Synthetic voice','','{}') RETURNING id),
     c AS (INSERT INTO public.connections(service_id,agent_id,active,singleton_key)
     SELECT id,$2,false,0 FROM s RETURNING id),
     r AS (INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
     SELECT gen_random_uuid(),id,'fixture','Synthetic room','direct','audio' FROM c RETURNING id)
     INSERT INTO public.voice_sessions(id,messenger_room_id,started_at) SELECT $3,id,now() FROM r")
    .bind(format!("voice-{}",source.simple())).bind(agent).bind(source).execute(&mut *tx).await?;
    assert!(!apply(&mut tx, &first, None, &mut batch).await.unwrap());
    settle(&mut tx, &first, config.attempts, true, &mut batch).await?;
    assert!(matches!(
        select(&mut tx, &config, &runtime, &mut batch).await?,
        (None, Outcome::Voice, _)
    ));
    sqlx::query("UPDATE public.voice_sessions SET status='COMPLETED' WHERE id=$1")
        .bind(source)
        .execute(&mut *tx)
        .await?;
    let resumed = select(&mut tx, &config, &runtime, &mut batch)
        .await?
        .0
        .unwrap();
    assert_eq!(resumed.id, first.id);
    assert_ne!(resumed.lease_token, first.lease_token);
    assert!(!extend_claim(&mut *tx, first.id, first.lease_token, false, config.lease).await?);
    assert!(
        extend_claim(
            &mut *tx,
            resumed.id,
            resumed.lease_token,
            false,
            config.lease
        )
        .await?
    );
    assert!(!apply(&mut tx, &first, None, &mut batch).await.unwrap());
    sqlx::query(
        "UPDATE public.dream_receipts SET lease_expires_at=now()-interval '1 minute' WHERE id=$1",
    )
    .bind(first.id)
    .execute(&mut *tx)
    .await?;
    assert!(
        !extend_claim(
            &mut *tx,
            resumed.id,
            resumed.lease_token,
            false,
            config.lease
        )
        .await?
    );
    let recovered = select(&mut tx, &config, &runtime, &mut batch)
        .await?
        .0
        .unwrap();
    assert_eq!(recovered.id, first.id);
    assert!(apply(&mut tx, &recovered, None, &mut batch).await.unwrap());
    settle(&mut tx, &resumed, config.attempts, false, &mut batch).await?;
    let receipt: (String, i32, i32, Option<Uuid>) = sqlx::query_as(
        "SELECT status,attempts,result_count,lease_token FROM public.dream_receipts WHERE id=$1",
    )
    .bind(first.id)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(receipt, ("success".into(), 2, 1, None));
    let next = select(&mut tx, &config, &runtime, &mut batch)
        .await?
        .0
        .unwrap();
    assert_eq!(next.identity(), Some(folder));
    assert!(apply(&mut tx, &next, None, &mut batch).await.unwrap());
    assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.document_tags t JOIN public.memory_items m
    ON m.id=t.memory_item_id WHERE t.id=$1 AND m.owner_user_id=$2 AND m.node_kind='folder' AND m.deleted_at IS NULL)")
    .bind(folder).bind(user).fetch_one(&mut *tx).await?);
    assert!(select(&mut tx, &config, &runtime, &mut batch).await?.1 == Outcome::Empty);
    sqlx::query("UPDATE public.memory_items SET lock_version=lock_version+1 WHERE id=$1")
        .bind(source)
        .execute(&mut *tx)
        .await?;
    let changed = select(&mut tx, &config, &runtime, &mut batch)
        .await?
        .0
        .unwrap();
    assert_ne!(first.id, changed.id);
    sqlx::query("UPDATE public.dream_receipts SET prepared_payload=$2 WHERE id=$1")
        .bind(changed.id)
        .bind(json!({"identity":folder}))
        .execute(&mut *tx)
        .await?;
    assert!(!apply(&mut tx, &changed, None, &mut batch).await.unwrap());
    settle(&mut tx, &changed, config.attempts, false, &mut batch).await?;
    assert!(select(&mut tx, &config, &runtime, &mut batch).await?.1 == Outcome::Empty);
    sqlx::query("UPDATE public.dream_receipts SET attempts=$2 WHERE id=$1")
        .bind(changed.id)
        .bind(config.attempts)
        .execute(&mut *tx)
        .await?;
    assert!(select(&mut tx, &config, &runtime, &mut batch).await?.1 == Outcome::Empty);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM public.dream_receipts WHERE id=$1")
            .bind(changed.id)
            .fetch_one(&mut *tx)
            .await?,
        "error"
    );
    publisher::attachments::verify(&mut tx, source).await?;
    attachment_replay(&mut tx, source).await?;
    let definition: i32 = sqlx::query_scalar(
        "WITH config AS (
           INSERT INTO public.share_configs(id,resource_kind)
           VALUES(gen_random_uuid(),'process') RETURNING id
         )
         INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
         SELECT $1,s.id,$2,'Synthetic procedure',config.id,'process'
         FROM config,public.services s WHERE s.code='process' RETURNING id",
    )
    .bind(agent)
    .bind(source.to_string())
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(process::count(&mut tx).await?, 1);
    runtime.send_modify(Snapshot::begin);
    let projection = select(&mut tx, &config, &runtime, &mut batch)
        .await?
        .0
        .unwrap();
    assert_eq!(projection.mechanism_key, process::KEY);
    assert_eq!(
        projection.subject_id,
        format!("definition:{definition}:-:-")
    );
    assert_eq!(process::count(&mut tx).await?, 0);
    settle(&mut tx, &projection, config.attempts, true, &mut batch).await?;
    let retry = select(&mut tx, &config, &runtime, &mut batch)
        .await?
        .0
        .unwrap();
    assert_eq!(retry.id, projection.id);
    assert!(!apply(&mut tx, &projection, None, &mut batch).await.unwrap());
    assert!(apply(&mut tx, &retry, None, &mut batch).await.unwrap());
    assert!(!apply(&mut tx, &retry, None, &mut batch).await.unwrap());
    let result: (i32, Value) = sqlx::query_as(
        "SELECT result_count,prepared_payload FROM public.dream_receipts WHERE id=$1 AND status='success'",
    )
    .bind(retry.id)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(
        result,
        (
            1,
            json!({"source_kind":"definition","source_id":definition.to_string()})
        )
    );
    sqlx::query("UPDATE public.process_definitions SET deleted_at=clock_timestamp() WHERE id=$1")
        .bind(definition)
        .execute(&mut *tx)
        .await?;
    let archive = select(&mut tx, &config, &runtime, &mut batch)
        .await?
        .0
        .unwrap();
    assert_ne!(archive.subject_id, retry.subject_id);
    assert!(apply(&mut tx, &archive, None, &mut batch).await.unwrap());
    assert_eq!(process::count(&mut tx).await?, 0);
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.memory_items WHERE managed_source_kind='process_definition'
           AND managed_source_ref=$1 AND deleted_at IS NULL)"
    ).bind(format!("process_definition:{definition}")).fetch_one(&mut *tx).await?);
    directory_recovery(&mut tx, &mut config, &runtime, agent).await?;
    tx.rollback().await?;
    Ok(())
}

async fn attachment_replay(tx: &mut Tx<'_>, source: Uuid) -> Result<(), sqlx::Error> {
    use crate::app::dream::structure;
    use sqlx::Acquire;

    let first = Uuid::new_v4();
    let retained = Uuid::new_v4();
    let ids = [first, retained];
    sqlx::query(
        "INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key)
         SELECT id,'Sample.txt','text/plain',1,repeat('a',64),'disk',id::text
         FROM unnest($1::uuid[]) file(id)",
    )
    .bind(ids.as_slice())
    .execute(&mut **tx)
    .await?;
    let entry = |id: Uuid| json!({
        "id": id, "name": "Sample.txt", "media_type": "text/plain", "size_bytes": 1,
        "created_at": "2026-01-01T00:00:00Z"
    });
    let update = "UPDATE public.documents SET metadata=$2 WHERE id=$1";
    sqlx::query(update)
        .bind(source)
        .bind(json!({
            "document_attachments": [entry(first)],
            "retained_document_attachments": [entry(first), entry(retained)]
        }))
        .execute(&mut **tx)
        .await?;
    const BINDINGS: &str =
        "SELECT a.id,a.active,m.primary_url,m.file_sha256,a.ctid::text,m.ctid::text
         FROM public.document_attachments a JOIN public.memory_items m ON m.id=a.memory_item_id
         WHERE a.id=ANY($1) ORDER BY a.active DESC";
    type Binding = (Uuid, bool, Option<String>, String, String, String);
    structure::scheduled(tx, "document", source).await.unwrap();
    let before = sqlx::query_as::<_, Binding>(BINDINGS)
        .bind(ids.as_slice())
        .fetch_all(&mut **tx)
        .await?;
    assert_eq!(before.len(), 2);
    assert_eq!(before[0].0, first);
    assert!(before[0].1);
    assert_eq!(before[0].2, Some(format!("document://{source}/attachments/{first}")));
    assert_eq!(before[1].0, retained);
    assert!(!before[1].1);
    assert_eq!(before[1].2, None);
    assert!(before.iter().all(|row| row.3 == "a".repeat(64)));

    // Replay must preserve both bindings without rewriting either row.
    structure::scheduled(tx, "document", source).await.unwrap();
    let replay = sqlx::query_as::<_, Binding>(BINDINGS)
        .bind(ids.as_slice())
        .fetch_all(&mut **tx)
        .await?;
    assert_eq!(replay, before);

    // Reject a missing file without committing any partial companion.
    let mut invalid = tx.begin().await?;
    sqlx::query(update)
        .bind(source)
        .bind(json!({"document_attachments": [entry(Uuid::new_v4())]}))
        .execute(&mut *invalid)
        .await?;
    assert!(structure::scheduled(&mut invalid, "document", source).await.is_err());
    invalid.rollback().await?;

    sqlx::query(update)
        .bind(source)
        .bind(json!({}))
        .execute(&mut **tx)
        .await?;
    structure::scheduled(tx, "document", source).await.unwrap();
    let removed = sqlx::query_as::<_, Binding>(BINDINGS)
        .bind(ids.as_slice())
        .fetch_all(&mut **tx)
        .await?;
    assert_eq!(removed.len(), 2);
    assert!(removed.iter().all(|row| !row.1 && row.2.is_none()));
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.memory_links WHERE source_item_id=$1
           AND relation_type='has_attachment' AND deleted_at IS NULL)",
    )
    .bind(source)
    .fetch_one(&mut **tx)
    .await?);
    Ok(())
}

async fn event_launch_order(
    tx: &mut Tx<'_>,
    config: &Settings,
    runtime: &watch::Sender<Snapshot>,
    user: i32,
) -> Result<(), sqlx::Error> {
    let mut batch = Batch::new(None);
    let rules = json!([{"key":"file","enabled":true,"event":"file.created",
        "level":"normal","actions":["revalidate_files"]}]);
    let revision: i32 = sqlx::query_scalar(
        "INSERT INTO dream_event_rulesets(id,rules,published_by)
         SELECT coalesce(max(id),0)+1,$1,$2 FROM dream_event_rulesets RETURNING id",
    )
    .bind(rules)
    .bind(user)
    .fetch_one(&mut **tx)
    .await?;
    let ids = [
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    ];
    for (id, priority) in ids.into_iter().zip([3, 2, 1, 1]) {
        let input = json!({"id":id, "kind":"file.created", "source":"project","recipient":user,
            "branches":[{"key":"file","action":"revalidate_files","priority":priority}]});
        assert_eq!(queue::admit(tx, revision, &[input.clone(), input.clone()]).await?, 1);
        assert_eq!(queue::admit(tx, revision, &[input]).await?, 0);
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dream_event_deliveries WHERE occurrence_id=ANY($1)",
    )
    .bind(ids.as_slice())
    .fetch_one(&mut **tx)
    .await?;
    assert_eq!(count, 4);
    for (index, expected) in [ids[2], ids[3], ids[1], ids[0]].into_iter().enumerate() {
        let mut row = select(tx, config, runtime, &mut batch).await?.0.unwrap();
        assert_eq!(row.mechanism_key, queue::KEY);
        assert!(select(tx, config, runtime, &mut batch).await?.0.is_none());
        let occurrence: Uuid =
            sqlx::query_scalar("SELECT occurrence_id FROM dream_event_deliveries WHERE id=$1")
                .bind(row.id)
                .fetch_one(&mut **tx)
                .await?;
        assert_eq!(occurrence, expected);
        if index == 0 {
            sqlx::query("UPDATE dream_event_deliveries SET lease_expires_at=now()-interval '1 minute' WHERE id=$1")
                .bind(row.id).execute(&mut **tx).await?;
            let next = select(tx, config, runtime, &mut batch).await?.0.unwrap();
            assert_eq!(next.id, row.id);
            assert_ne!(next.lease_token, row.lease_token);
            assert!(!apply(tx, &row, None, &mut batch).await.unwrap());
            row = next;
        }
        assert!(apply(tx, &row, None, &mut batch).await.unwrap());
        assert!(!apply(tx, &row, None, &mut batch).await.unwrap());
        let expirations: i32 = sqlx::query_scalar(
            "SELECT lease_expirations FROM dream_event_deliveries WHERE id=$1",
        )
        .bind(row.id)
        .fetch_one(&mut **tx)
        .await?;
        assert_eq!(expirations, i32::from(index == 0));
    }
    let delivery = |priority: i32| {
        json!({"id":Uuid::new_v4(), "kind":"file.created",
        "source":"project","recipient":user,
        "branches":[{"key":"file","action":"revalidate_files","priority":priority}]})
    };
    let deliveries = [delivery(3), delivery(1), delivery(2)];
    queue::admit(tx, revision, &deliveries).await?;
    sqlx::query(
        "UPDATE dream_event_deliveries SET
        available_at=CASE WHEN priority=1 THEN now()+interval '1 hour' ELSE now() END,
        status=CASE WHEN priority=3 THEN 'retry' ELSE status END
        WHERE status='pending'",
    )
    .execute(&mut **tx)
    .await?;
    let pending = Pending::read(tx, config.attempts).await?;
    let scheduled = pending.scheduled.expect("future high-priority delivery");
    let due = queue::next_delivery(tx, scheduled).await?;
    let expected: DateTime<Utc> = sqlx::query_scalar("SELECT now()+interval '1 hour'")
        .fetch_one(&mut **tx)
        .await?;
    assert_eq!(due, Some(expected));
    let late = delivery(1);
    for (index, expected) in [&deliveries[2], &deliveries[1], &deliveries[0], &late]
        .into_iter()
        .enumerate()
    {
        let row = select(tx, config, runtime, &mut batch).await?.0.unwrap();
        let occurrence: Uuid =
            sqlx::query_scalar("SELECT occurrence_id FROM dream_event_deliveries WHERE id=$1")
                .bind(row.id)
                .fetch_one(&mut **tx)
                .await?;
        assert_eq!(json!(occurrence), expected["id"]);
        if index == 0 {
            sqlx::query(
                "UPDATE dream_event_deliveries SET available_at=now() WHERE status='pending'",
            )
            .execute(&mut **tx)
            .await?;
        }
        if index == 2 {
            queue::admit(tx, revision, std::slice::from_ref(&late)).await?;
            assert!(select(tx, config, runtime, &mut batch).await?.0.is_none());
        }
        assert!(apply(tx, &row, None, &mut batch).await.unwrap());
    }
    Ok(())
}

async fn directory_recovery(
    tx: &mut Tx<'_>,
    config: &mut Settings,
    runtime: &watch::Sender<Snapshot>,
    agent: i32,
) -> Result<(), sqlx::Error> {
    let mut batch = Batch::new(None);
    let connection: i32 = sqlx::query_scalar(
        "WITH service AS (
            INSERT INTO services(code,label,description,connection_schema,file_share_config)
            VALUES($1,'Synthetic source','',
                '{\"params\":{\"services.fileindexing\":{\"default\":\"recursive\"}}}', '{\"service\":\"samba\"}')
            RETURNING id)
         INSERT INTO connections(service_id,agent_id,active) SELECT id,$2,true FROM service RETURNING id")
        .bind(format!("browse-{}", Uuid::new_v4().simple())).bind(agent).fetch_one(&mut **tx).await?;
    config.attempts = 3;
    for terminal in ["cancelled", "error", "excluded"] {
        let run: Uuid = sqlx::query_scalar(
            "INSERT INTO file_index_runs(id,agent_id,connection_id,binding_stamp,runtime,root_uri,
                status,frontier,started_at,updated_at,next_attempt_at,scanned,directories,attempts,max_entries,max_depth)
             SELECT gen_random_uuid(),c.agent_id,c.id,encode(sha256(convert_to(jsonb_build_array(
                  s.file_share_config,s.global_params,s.connection_schema,s.mcp_config,null)::text,'UTF8')),'hex'),
                  'internal',s.code||'://','queued',jsonb_build_array(jsonb_build_object(
                  'uri',s.code||'://','depth',0,'cursor',null)),now(),now(),now(),0,0,0,100,2
             FROM connections c JOIN services s ON s.id=c.service_id WHERE c.id=$1 RETURNING id")
            .bind(connection).fetch_one(&mut **tx).await?;
        config.enabled = false;
        assert!(select(tx, config, runtime, &mut batch).await?.0.is_none());
        config.enabled = true;
        let first = select(tx, config, runtime, &mut batch).await?.0.unwrap();
        assert_eq!(first.directory.as_ref().unwrap().id, run);
        assert!(select(tx, config, runtime, &mut batch).await?.0.is_none());
        let before_expiry = batch.staged_facts.len();
        sqlx::query(
            "UPDATE dream_receipts SET lease_expires_at=now()-interval '1 minute' WHERE id=$1",
        )
        .bind(first.id)
        .execute(&mut **tx)
        .await?;
        let resumed = select(tx, config, runtime, &mut batch).await?.0.unwrap();
        assert_eq!(resumed.id, first.id);
        assert_ne!(resumed.lease_token, first.lease_token);
        assert!(!apply(tx, &first, None, &mut batch).await.unwrap());
        settle(tx, &resumed, config.attempts, false, &mut batch).await?;
        settle(tx, &resumed, config.attempts, false, &mut batch).await?;
        assert!(select(tx, config, runtime, &mut batch).await?.0.is_none());
        let staged = &batch.staged_facts[before_expiry..];
        for expected in [Fact::DreamRunLeaseExpired, Fact::DreamRunRecovered, Fact::DreamRunRetryScheduled] {
            assert_eq!(staged.iter().filter(|&&fact| fact == expected).count(), 1, "{expected:?}");
        }
        let waiting: bool = sqlx::query_scalar(
            "SELECT f.status='retry' AND r.status='retry' AND f.attempts=2
                 AND f.next_attempt_at=r.available_at AND f.scanned=0
             FROM file_index_runs f,dream_receipts r WHERE f.id=$1 AND r.id=$2",
        )
        .bind(run)
        .bind(first.id)
        .fetch_one(&mut **tx)
        .await?;
        assert!(waiting);
        sqlx::query("UPDATE dream_receipts SET available_at=now() WHERE id=$1")
            .bind(first.id)
            .execute(&mut **tx)
            .await?;
        sqlx::query("UPDATE file_index_runs SET next_attempt_at=now() WHERE id=$1")
            .bind(run)
            .execute(&mut **tx)
            .await?;
        let last = select(tx, config, runtime, &mut batch).await?.0.unwrap();
        assert_eq!(last.id, first.id);
        match terminal {
            "cancelled" => {
                sqlx::query("UPDATE file_index_runs SET status='cancelled' WHERE id=$1")
                    .bind(run)
                    .execute(&mut **tx)
                    .await?;
                settle(tx, &last, config.attempts, true, &mut batch).await?;
            }
            "error" => {
                sqlx::query("UPDATE dream_receipts SET lease_expires_at=now()-interval '1 minute' WHERE id=$1")
                    .bind(first.id).execute(&mut **tx).await?;
            }
            _ => {
                sqlx::query("UPDATE connections SET active=false WHERE id=$1")
                    .bind(connection)
                    .execute(&mut **tx)
                    .await?;
                settle(tx, &last, config.attempts, true, &mut batch).await?;
            }
        }
        assert!(select(tx, config, runtime, &mut batch).await?.0.is_none());
        assert!(!apply(tx, &last, None, &mut batch).await.unwrap());
        let state: (String, i32, String) = sqlx::query_as(
            "SELECT f.status,f.scanned,r.status FROM file_index_runs f,dream_receipts r
             WHERE f.id=$1 AND r.id=$2",
        )
        .bind(run)
        .bind(first.id)
        .fetch_one(&mut **tx)
        .await?;
        assert_eq!(state.0, terminal);
        assert_eq!(state.1, 0);
        assert_eq!(
            state.2,
            if terminal == "error" {
                "error"
            } else {
                "success"
            }
        );
    }
    Ok(())
}
