use galaris_database::{Connection, Settings, query, query_scalar, raw_sql};
use serde_json::{Value, json};

use super::{LinkedTopicDocument, linked_topic_documents};

const DATABASE: &str = "topic_memory_projection_probe";

fn id(number: u32) -> String {
    format!("00000000-0000-0000-0000-{number:012}")
}

fn targets(rows: &[LinkedTopicDocument], topic: u32) -> Vec<&str> {
    let topic = id(topic);
    rows.iter()
        .filter(|row| row.0 == topic)
        .map(|row| row.1.as_str())
        .collect()
}

#[test]
#[ignore = "requires an empty topic_memory_projection_probe database and Atlas"]
fn catalogue_document_links_follow_live_identity_and_document_authority() {
    let password =
        std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password");
    let frame = json!({
        "database": {"host":"127.0.0.1","port":5432,"database":DATABASE,"user":"testuser",
            "password":password,"statement_timeout_ms":60000,"lock_timeout_ms":10000},
        "lock_timeout_ms":10000,"command_timeout_ms":60000,
    });
    let database = Settings::new(
        "127.0.0.1".into(),
        5432,
        DATABASE.into(),
        "testuser".into(),
        password,
        60_000,
        10_000,
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut db = database
            .connect_read_only("galaris-topic-memory-observer")
            .await
            .unwrap();
        let count = query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_catalog.pg_tables WHERE schemaname = 'public'",
        )
        .fetch_one(&mut db)
        .await
        .unwrap();
        assert_eq!(count, 0, "the Topic qualification database must be empty");
    });
    let mut result = Vec::new();
    galaris_dbadmin::fresh_schema::run(&mut format!("{frame}\n").as_bytes(), &mut result).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&result).unwrap(),
        json!({"schema":"initialized"})
    );
    runtime.block_on(probe(database));
}

async fn probe(database: Settings) {
    let mut writer = database
        .connect_for_write("galaris-topic-memory-fixture")
        .await
        .unwrap();
    raw_sql(FIXTURE).execute(&mut writer).await.unwrap();
    let mut reader = database
        .connect_read_only("galaris-topic-memory-catalogue")
        .await
        .unwrap();
    let mut snapshot = reader.begin().await.unwrap();
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snapshot)
        .await
        .unwrap();

    let projections = [id(1002), id(1001), id(1003), id(1001), id(9999)];
    let scoped = linked_topic_documents(&mut snapshot, &projections, 11, Some(&[20]), false)
        .await
        .unwrap();
    assert_eq!(
        targets(&scoped, 1001),
        [1102, 1104, 1101, 1105, 1112].map(id)
    );
    assert_eq!(targets(&scoped, 1002), [1101].map(id));
    assert_eq!(
        targets(&scoped, 1003),
        [1101].map(id),
        "a live Topic may retain its archived projection's live edges"
    );
    assert!(targets(&scoped, 9999).is_empty());
    assert_eq!(scoped[0], (id(1001), id(1102), "Alpha".into(), None));
    assert_eq!(
        scoped[2],
        (
            id(1001),
            id(1101),
            "Bravo".into(),
            Some("canonical.html".into())
        )
    );

    let only_human = linked_topic_documents(&mut snapshot, &projections, 11, Some(&[]), false)
        .await
        .unwrap();
    assert_eq!(targets(&only_human, 1001), [1102].map(id));
    let disabled_human = linked_topic_documents(&mut snapshot, &projections, 14, Some(&[]), false)
        .await
        .unwrap();
    assert!(disabled_human.is_empty());
    let global = linked_topic_documents(&mut snapshot, &projections, 11, None, false)
        .await
        .unwrap();
    assert_eq!(
        targets(&global, 1001),
        [1102, 1104, 1101, 1105, 1112, 1106].map(id)
    );
    let process_admin = linked_topic_documents(&mut snapshot, &projections, 11, Some(&[]), true)
        .await
        .unwrap();
    assert_eq!(targets(&process_admin, 1001), [1102, 1113].map(id));
    assert!(
        linked_topic_documents(&mut snapshot, &[], 11, None, false)
            .await
            .unwrap()
            .is_empty()
    );

    query("DELETE FROM public.share_grants WHERE id = '00000000-0000-0000-0000-000000003102'")
        .execute(&mut writer)
        .await
        .unwrap();
    assert_eq!(
        linked_topic_documents(&mut snapshot, &projections, 11, Some(&[]), false)
            .await
            .unwrap(),
        only_human
    );
    snapshot.commit().await.unwrap();
    assert!(
        linked_topic_documents(&mut reader, &projections, 11, Some(&[]), false)
            .await
            .unwrap()
            .is_empty()
    );
}

const FIXTURE: &str = r#"
CREATE FUNCTION pg_temp.synthetic_uuid(integer) RETURNS uuid LANGUAGE SQL IMMUTABLE
AS 'SELECT lpad($1::text, 32, ''0'')::uuid';
INSERT INTO public.users (id, email, hashed_password, is_active)
  VALUES (11,'member@example.invalid','synthetic',true),
         (12,'other@example.invalid','synthetic',true),
         (14,'inactive@example.invalid','synthetic',false);
INSERT INTO public.titles (id, label, gender) VALUES (19,'Fixture','N');
INSERT INTO public.agents (id,user_id,title_id,first_name,last_name,code)
  VALUES (20,11,19,'Scoped','Fixture','scoped-probe'),
         (21,12,19,'Other','Fixture','other-probe');
INSERT INTO public.agent_groups (id, name, deleted_at)
  VALUES (31,'Live',NULL), (32,'Retired',now());
INSERT INTO public.agent_teams (agent_id,team_id) VALUES (20,31),(20,32);
INSERT INTO public.topics (id,title)
  SELECT pg_temp.synthetic_uuid(n), 'Topic ' || n FROM generate_series(2001,2003) n;
INSERT INTO public.memory_items
  (id,resource_id,title,content_hash,node_kind,read_only,source_managed,topic_id,
   managed_source_kind,managed_source_ref,deleted_at)
  SELECT pg_temp.synthetic_uuid(n), 'projection', 'Topic', 'synthetic', 'memory', true, true,
         pg_temp.synthetic_uuid(n+1000), 'topic', 'topic:' || pg_temp.synthetic_uuid(n+1000)::text,
         CASE WHEN n=1003 THEN now() END FROM generate_series(1001,1003) n;
UPDATE public.topics SET memory_item_id = pg_temp.synthetic_uuid(right(id::text,4)::int-1000);
INSERT INTO public.memory_items (id,owner_agent_id,resource_id,title,content_hash,node_kind,metadata,deleted_at)
  SELECT pg_temp.synthetic_uuid(n), 20, 'memory-ref', 'Wrong indexed title ' || n, 'synthetic',
         CASE WHEN n=1110 THEN 'memory' ELSE 'document' END, '{"memory_filename":"shadow.html"}',
         CASE WHEN n=1108 THEN now() END FROM generate_series(1101,1114) n;
INSERT INTO public.share_configs (id,resource_kind)
  SELECT pg_temp.synthetic_uuid(n+1000),'document' FROM generate_series(1101,1113) n;
INSERT INTO public.documents
  (id,title,provider_code,resource_id,content_hash,owner_agent_id,owner_user_id,share_id,share_kind,
   document_format,media_type,filename,deleted_at)
  SELECT pg_temp.synthetic_uuid(n),
         CASE n WHEN 1101 THEN 'Bravo' WHEN 1102 THEN 'Alpha' WHEN 1104 THEN 'Alpha'
                WHEN 1105 THEN 'Charlie' WHEN 1112 THEN 'Data' WHEN 1113 THEN 'Process' ELSE 'Z' || n END,
         'native','document','synthetic', CASE WHEN n IN (1101,1107,1108,1109,1110,1111,1112) THEN 20
                                              WHEN n=1104 THEN 21 END,
         CASE WHEN n IN (1102,1103,1105,1106) THEN 12 END,
         pg_temp.synthetic_uuid(n+1000),'document',
         CASE n WHEN 1112 THEN 'data' WHEN 1113 THEN 'process' ELSE 'text' END,
         CASE n WHEN 1112 THEN 'application/json' WHEN 1113 THEN 'application/bpmn+xml' ELSE 'text/html' END,
         CASE WHEN n=1101 THEN 'canonical.html' END,
         CASE WHEN n=1107 THEN now() END
  FROM generate_series(1101,1113) n;
INSERT INTO public.share_grants (id,share_id,user_id,agent_id,team_id)
  VALUES (pg_temp.synthetic_uuid(3102),pg_temp.synthetic_uuid(2102),11,NULL,NULL),
         (pg_temp.synthetic_uuid(3114),pg_temp.synthetic_uuid(2102),14,NULL,NULL),
         (pg_temp.synthetic_uuid(3104),pg_temp.synthetic_uuid(2104),NULL,20,NULL),
         (pg_temp.synthetic_uuid(3105),pg_temp.synthetic_uuid(2105),NULL,NULL,31),
         (pg_temp.synthetic_uuid(3106),pg_temp.synthetic_uuid(2106),NULL,NULL,32);
INSERT INTO public.memory_links (id,source_item_id,target_item_id,relation_type,deleted_at)
  SELECT pg_temp.synthetic_uuid(n+3000),pg_temp.synthetic_uuid(1001),pg_temp.synthetic_uuid(n),
         CASE WHEN n=1111 THEN 'related_to' ELSE 'topic_contains' END,
         CASE WHEN n=1109 THEN now() END FROM generate_series(1101,1114) n;
INSERT INTO public.memory_links (id,source_item_id,target_item_id,relation_type)
  VALUES (pg_temp.synthetic_uuid(5001),pg_temp.synthetic_uuid(1002),pg_temp.synthetic_uuid(1101),'topic_contains'),
         (pg_temp.synthetic_uuid(5002),pg_temp.synthetic_uuid(1003),pg_temp.synthetic_uuid(1101),'topic_contains'),
         (pg_temp.synthetic_uuid(5003),pg_temp.synthetic_uuid(1101),pg_temp.synthetic_uuid(1002),'topic_contains');
"#;
