use galaris_database::{PgConnection, Settings, query_scalar, raw_sql};
use serde_json::{Value, json};

const DATABASE: &str = "dbadmin_contact_replay_probe";
const SHARED_DATABASE: &str = "dbadmin_shared_contact_probe";
const SEED: &str = r#"
    INSERT INTO public.users (id,email,hashed_password,is_active)
      VALUES(41,'synthetic-contact@example.invalid','not-a-password-hash',true);
    INSERT INTO public.titles (id,label,gender) VALUES(42,'Synthetic contact role','N');
    INSERT INTO public.agents (id,user_id,title_id,first_name,last_name,code)
      VALUES(43,41,42,'Synthetic','Contact','synthetic-contact-probe');
    INSERT INTO public.services (id,code,label,description,connection_schema,messenger_config)
      VALUES(44,'contact-replay-probe','Synthetic Mail','Fixture','{}','{"service":"mail"}');
    INSERT INTO public.connections (id,service_id,agent_id,active) VALUES(45,44,43,true);
    INSERT INTO public.connection_params (connection_id,param_name,param_value)
      VALUES (45,'user_id','Straße@xn--bcher-kva.example.org');
    INSERT INTO public.messenger_messages (id,connection_id,service_id,platform,remote_message_id,direction,user_id,metadata,created_at)
      VALUES(gen_random_uuid(),45,44,'mail','human-first','inbound','Fixture <Person@xn--bcher-kva.example.org>',
               '{"sender_display_name":{"aa":[null,0.00001,true],"b":"Synthetic"}}','2024-01-03T08:30:00Z'),
            (gen_random_uuid(),45,44,'mail','local-alias','inbound','STRASSE@bücher.example.org','{}','2024-01-03T08:40:00Z'),
            (gen_random_uuid(),45,44,'mail','invalid-domain','inbound','sender@🧪.example.org','{}','2024-01-03T08:50:00Z')
"#;

const FAILURE: &str = r#"
    UPDATE public.memory_items SET provider_code='synthetic-legacy-store', resource_id='fixture:private-contact',
      metadata = metadata ||
      '{"display_name_override":["Manual contact",false],"coordinates":{"phone_numbers":[{"number":"555-0101","label":"Reception"}]},
        "fixture_precision":{"count":1208925819614629174706177}}'
      WHERE owner_agent_id=43;
    INSERT INTO public.messenger_messages (id,connection_id,service_id,platform,remote_message_id,direction,user_id,metadata,created_at)
      VALUES(gen_random_uuid(),45,44,'mail','human-later','inbound','Person@bücher.example.org',
                '{"sender_display_name":"New remote name"}','2024-01-04T08:30:00Z');
    ALTER TABLE public.messenger_messages ADD CONSTRAINT reject_late_contact_link
      CHECK (remote_message_id <> 'human-later' OR contact_memory_item_id IS NULL) NOT VALID
"#;

const SNAPSHOT: &str = "SELECT md5(string_agg(kind||':'||id||':'||version, ',' ORDER BY kind,id)) FROM (
    SELECT 'item' AS kind, id::text AS id, xmin::text AS version FROM public.memory_items
    UNION ALL SELECT 'source',id::text,xmin::text FROM public.memory_sources
    UNION ALL SELECT 'revision',id::text,xmin::text FROM public.memory_revisions
    UNION ALL SELECT 'identity',id::text,xmin::text FROM public.memory_contact_identities
    UNION ALL SELECT 'job',id::text,xmin::text FROM public.memory_automation_jobs
    UNION ALL SELECT 'journal',id::text,xmin::text FROM public.messenger_messages
) witness";

const INSERT_RETIRED_ADDRESSES: &str = r#"
    WITH RECURSIVE addresses(depth, ref, id) AS (
        SELECT 1, encode(sha256(convert_to('[1,43,"mail","successor@example.org"]','UTF8')), 'hex'),
            '10000000-0000-0000-0000-000000000001'::uuid
        UNION ALL
        SELECT depth+1, encode(sha256(convert_to(ref || ':' || id::text,'UTF8')), 'hex'),
            ('10000000-0000-0000-0000-' || lpad((depth+1)::text,12,'0'))::uuid
        FROM addresses WHERE depth < 66
    )
    INSERT INTO public.memory_items
      (id,owner_agent_id,resource_id,title,media_type,metadata,read_only,source_managed,
       managed_source_kind,managed_source_ref,content_hash)
    SELECT id,43,id::text,'Manually managed contact','application/json',
        jsonb_build_object('identities_managed',true,'fixture_sequence',depth),
        true,true,'messenger_contact',ref,repeat('0',64)
    FROM addresses;
    INSERT INTO public.messenger_messages (id,connection_id,service_id,platform,remote_message_id,direction,user_id,metadata)
      VALUES(gen_random_uuid(),45,44,'mail','human-successor','inbound','successor@example.org','{}')
"#;

const RETIRED_STATE: &str = "SELECT md5(string_agg(id::text||':'||xmin::text, ',' ORDER BY id))
    FROM public.memory_items WHERE metadata ? 'fixture_sequence'";

fn replay(database: &Value) -> Result<Value, String> {
    let request = json!({"database":database});
    let mut output = Vec::new();
    super::run(&mut format!("{request}\n").as_bytes(), &mut output)?;
    let last = output.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()).next_back().unwrap();
    Ok(serde_json::from_slice(last).unwrap())
}

fn compiled_replay(database: &Value) -> Result<Value, String> {
    let mut catalogue = galaris_dbadmin::native_data::Catalogue::default();
    super::register(&mut catalogue).unwrap();
    let request = json!({"database":database, "key":"app.messenger.contact_memory"});
    let mut output = Vec::new();
    galaris_dbadmin::native_data::run_command(&catalogue, &mut format!("{request}\n").as_bytes(), &mut output)?;
    let last = output.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()).next_back().unwrap();
    Ok(serde_json::from_slice(last).unwrap())
}

async fn flag(conn: &mut PgConnection, sql: &str) -> bool {
    query_scalar(sql).fetch_one(conn).await.unwrap()
}

#[test]
#[ignore = "requires an empty dbadmin_shared_contact_probe database and real Atlas"]
fn real_atlas_contact_replay_proves_the_same_human_across_services() {
    let password = std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password");
    let frame = json!({
        "database":{"host":"127.0.0.1","port":5432,"database":SHARED_DATABASE,"user":"testuser","password":password,
            "statement_timeout_ms":60000,"lock_timeout_ms":10000},
        "lock_timeout_ms":10000,"command_timeout_ms":60000,
    });
    let settings = Settings::new("127.0.0.1".into(), 5432, SHARED_DATABASE.into(), "testuser".into(), password, 60_000, 10_000);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut conn = runtime.block_on(settings.connect_for_write("galaris-shared-contact-replay-probe")).unwrap();
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT NOT EXISTS(SELECT 1 FROM pg_catalog.pg_tables WHERE schemaname='public')")));
    let mut schema = Vec::new();
    galaris_dbadmin::fresh_schema::run(&mut format!("{frame}\n").as_bytes(), &mut schema).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&schema).unwrap(), json!({"schema":"initialized"}));
    runtime.block_on(raw_sql(r#"
        INSERT INTO public.users (id,email,hashed_password,is_active)
          VALUES(41,'shared-contact-owner@example.invalid','synthetic',true),
                (47,'shared-contact-human@example.invalid','synthetic',true),
                (48,'other-contact-human@example.invalid','synthetic',true);
        INSERT INTO public.titles (id,label,gender) VALUES(42,'Synthetic contact role','N');
        INSERT INTO public.agents (id,user_id,title_id,first_name,last_name,code)
          VALUES(43,41,42,'Synthetic','Contact','synthetic-shared-contact-probe');
        INSERT INTO public.services (id,code,label,description,connection_schema,messenger_config)
          VALUES(44,'contact-replay-first','Synthetic OneBot A','Fixture','{}','{"service":"one_bot"}'),
                (46,'contact-replay-peer','Synthetic OneBot B','Fixture','{}','{"service":"onebot"}');
        INSERT INTO public.connections (id,service_id,agent_id,active) VALUES(45,44,43,true),(49,46,43,true);
        INSERT INTO public.messenger_users (id,service_id,external_id,galaris_user_id)
          VALUES('11000000-0000-0000-0000-000000000001',44,'shared-fixture',47),
                ('11000000-0000-0000-0000-000000000002',46,'shared-fixture',47);
        INSERT INTO public.messenger_messages
          (id,connection_id,service_id,platform,remote_message_id,direction,user_id,messenger_user_id,metadata,created_at)
          VALUES(gen_random_uuid(),45,44,'one_bot','shared-older','inbound','shared-fixture',
                 '11000000-0000-0000-0000-000000000001','{"sender_display_name":"Older display"}','2024-01-03T08:30:00Z'),
                (gen_random_uuid(),49,46,'one_bot','shared-newer','inbound','shared-fixture',
                 '11000000-0000-0000-0000-000000000002','{"sender_display_name":"Newer display"}','2024-01-04T08:30:00Z');
        ALTER TABLE public.messenger_messages ADD CONSTRAINT reject_shared_first_link
          CHECK (remote_message_id <> 'shared-newer' OR contact_memory_item_id IS NULL) NOT VALID
        "#).execute(&mut conn)).unwrap();

    let before: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert!(replay(&frame["database"]).unwrap_err().contains("link the canonical inbound Messenger journal: SQLSTATE 23514"));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), before);
    runtime.block_on(raw_sql("ALTER TABLE public.messenger_messages DROP CONSTRAINT reject_shared_first_link")
        .execute(&mut conn)).unwrap();
    let result = replay(&frame["database"]).unwrap();
    assert_eq!(result["kind"], "applied");
    assert_eq!(result["counts"]["contacts_synced"], 1);
    assert_eq!(result["counts"]["journal_rows_linked"], 1);
    assert!(runtime.block_on(flag(&mut conn, "SELECT
        (SELECT count(*)=1 AND bool_and(owner_agent_id=43 AND revision=1 AND metadata->>'display_name'='Newer display'
             AND (metadata->>'galaris_user_id')::integer=47) FROM public.memory_items)
        AND (SELECT count(*)=2 AND count(DISTINCT contact_item_id)=1 AND bool_and(owner_agent_id=43)
                    AND count(*) FILTER(WHERE identity_kind='galaris_user' AND galaris_user_id=47)=1
                    AND count(*) FILTER(WHERE identity_kind='messenger' AND external_id='shared-fixture')=1
             FROM public.memory_contact_identities)
        AND (SELECT count(*)=1 AND bool_and(remote_message_id='shared-newer')
             FROM public.messenger_messages WHERE contact_memory_item_id IS NOT NULL)")));
    let first: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap()["kind"], "applied");
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), first);

    // The newly most-recent route has no anchor of its own. It may keep the
    // existing shared item only through both proofs, not through the raw ID.
    runtime.block_on(raw_sql(r#"
        INSERT INTO public.messenger_messages
          (id,connection_id,service_id,platform,remote_message_id,direction,user_id,messenger_user_id,metadata,created_at)
          VALUES(gen_random_uuid(),45,44,'one_bot','shared-return','inbound','shared-fixture',
            '11000000-0000-0000-0000-000000000001','{"sender_display_name":"Return display"}','2024-01-05T08:30:00Z')
        "#).execute(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap()["kind"], "applied");
    assert!(runtime.block_on(flag(&mut conn, "SELECT
        (SELECT count(*)=1 AND bool_and(owner_agent_id=43 AND revision=2
                    AND metadata->>'display_name'='Return display') FROM public.memory_items)
        AND (SELECT count(*)=3 AND count(DISTINCT contact_memory_item_id)=1
            FROM public.messenger_messages WHERE contact_memory_item_id IS NOT NULL)")));
    let pinned: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap()["kind"], "applied");
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), pinned);

    runtime.block_on(raw_sql("UPDATE public.messenger_messages SET messenger_user_id=NULL
        WHERE remote_message_id='shared-newer'").execute(&mut conn)).unwrap();
    let sparse: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap()["kind"], "not_applicable");
    assert!(compiled_replay(&frame["database"]).unwrap_err().contains("outside the compiled reconciliation profile"));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), sparse);
    runtime.block_on(raw_sql("UPDATE public.messenger_messages
            SET messenger_user_id='11000000-0000-0000-0000-000000000002' WHERE remote_message_id='shared-newer';
        UPDATE public.messenger_users SET galaris_user_id=48 WHERE service_id=46").execute(&mut conn)).unwrap();
    let conflicting: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert!(replay(&frame["database"]).unwrap_err().contains("found competing proven instance identities"));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), conflicting);

    // Distinct addresses may share a private contact only when the journal
    // independently witnesses each address as the same active account.
    runtime.block_on(raw_sql(r#"
        UPDATE public.messenger_users SET galaris_user_id=47 WHERE service_id=46;
        INSERT INTO public.users (id,email,hashed_password,is_active)
          VALUES(50,'disjoint-alpha@example.invalid','synthetic',true),
                (51,'disjoint-beta@example.invalid','synthetic',true);
        INSERT INTO public.messenger_users (id,service_id,external_id,galaris_user_id)
          VALUES('11000000-0000-0000-0000-000000000003',44,'disjoint-alpha',50),
                ('11000000-0000-0000-0000-000000000004',46,'disjoint-beta',50);
        INSERT INTO public.messenger_messages
          (id,connection_id,service_id,platform,remote_message_id,direction,user_id,messenger_user_id,metadata,created_at)
          VALUES(gen_random_uuid(),45,44,'one_bot','disjoint-older','inbound','disjoint-alpha',
                 NULL,'{"sender_display_name":"Disjoint alpha"}','2024-01-03T08:30:00Z'),
                (gen_random_uuid(),49,46,'one_bot','disjoint-newer','inbound','disjoint-beta',
                 '11000000-0000-0000-0000-000000000004','{"sender_display_name":"Disjoint beta"}','2024-01-04T08:30:00Z');
        "#).execute(&mut conn)).unwrap();
    let unproved: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap()["kind"], "not_applicable");
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), unproved);
    runtime.block_on(raw_sql("
        UPDATE public.messenger_messages SET messenger_user_id='11000000-0000-0000-0000-000000000003'
            WHERE remote_message_id='disjoint-older';
        ALTER TABLE public.memory_contact_identities ADD CONSTRAINT fixture_distinct_alias
            CHECK (identity_kind<>'messenger' OR external_id<>'disjoint-alpha')
    ").execute(&mut conn)).unwrap();
    let before_alias: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert!(replay(&frame["database"]).unwrap_err().contains("publish the admitted instance contact alias"));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), before_alias);
    runtime.block_on(raw_sql("ALTER TABLE public.memory_contact_identities DROP CONSTRAINT fixture_distinct_alias")
        .execute(&mut conn)).unwrap();
    let aliases = replay(&frame["database"]).unwrap();
    assert_eq!(aliases["kind"], "applied");
    assert_eq!(aliases["counts"]["contacts_synced"], 3);
    assert!(runtime.block_on(flag(&mut conn, "SELECT
        (SELECT count(*)=2 AND count(DISTINCT contact.id)=1
                    AND bool_and(contact.owner_agent_id=43 AND contact.owner_user_id IS NULL
                          AND contact.revision=1 AND contact.metadata->>'user_id'='disjoint-beta')
         FROM public.messenger_messages message JOIN public.memory_items contact ON contact.id=message.contact_memory_item_id
         WHERE message.remote_message_id IN ('disjoint-older','disjoint-newer'))
        AND (SELECT display_name='Disjoint alpha' FROM public.memory_contact_identities
             WHERE identity_kind='galaris_user' AND galaris_user_id=50)")));
    let aliased_snapshot: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap(), aliases);
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), aliased_snapshot);

    // Restart from unprojected history with two separately witnessed people.
    runtime.block_on(raw_sql("
        DELETE FROM public.memory_items
            WHERE owner_agent_id=43 AND metadata->>'user_id'='disjoint-beta';
        UPDATE public.messenger_users SET galaris_user_id=51 WHERE external_id='disjoint-beta'
    ").execute(&mut conn)).unwrap();
    let distinct = replay(&frame["database"]).unwrap();
    assert_eq!(distinct["kind"], "applied");
    assert_eq!(distinct["counts"]["contacts_synced"], 3);
    assert!(runtime.block_on(flag(&mut conn, "SELECT
        (SELECT count(*)=2 AND count(DISTINCT contact.id)=2
                    AND bool_and(contact.owner_agent_id=43 AND contact.owner_user_id IS NULL
                          AND contact.revision=1 AND contact.metadata->>'user_id'=message.user_id
                          AND contact.metadata->>'galaris_user_id'=identity.galaris_user_id::text)
         FROM public.messenger_messages message JOIN public.memory_items contact ON contact.id=message.contact_memory_item_id
         JOIN public.messenger_users identity ON identity.id=message.messenger_user_id
         WHERE message.remote_message_id IN ('disjoint-older','disjoint-newer'))
        AND (SELECT count(*)=2 AND count(DISTINCT contact_item_id)=2 FROM public.memory_contact_identities
             WHERE identity_kind='galaris_user' AND galaris_user_id IN (50,51))")));
    let distinct_snapshot: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap(), distinct);
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), distinct_snapshot);

    // Two global channels share the Galaris alias, but have different
    // display names. The earlier observation must still win for the alias
    // and no physical row may be rewritten when that final name is stable.
    runtime.block_on(raw_sql(r#"
        INSERT INTO public.users (id,email,hashed_password,is_active)
          VALUES(52,'multichannel-owner@example.invalid','synthetic',true),
                (53,'multichannel-human@example.invalid','synthetic',true);
        INSERT INTO public.agents (id,user_id,title_id,first_name,last_name,code)
          VALUES(54,52,42,'Synthetic','Multichannel','synthetic-multichannel-contact');
        INSERT INTO public.services (id,code,label,description,connection_schema,messenger_config)
          VALUES(55,'contact-replay-mail','Synthetic Mail','Fixture','{}','{"service":"mail"}'),
                (56,'contact-replay-matrix','Synthetic Matrix','Fixture','{}','{"service":"matrix"}');
        INSERT INTO public.connections (id,service_id,agent_id,active) VALUES(57,55,54,true),(58,56,54,true);
        INSERT INTO public.messenger_users (id,service_id,external_id,galaris_user_id)
          VALUES('11000000-0000-0000-0000-000000000005',55,'person@example.org',53),
                ('11000000-0000-0000-0000-000000000006',56,'@person:example.test',53);
        INSERT INTO public.messenger_messages
          (id,connection_id,service_id,platform,remote_message_id,direction,user_id,messenger_user_id,metadata,created_at)
          VALUES(gen_random_uuid(),57,55,'mail','multichannel-newer','inbound','person@example.org',
                 '11000000-0000-0000-0000-000000000005','{"sender_display_name":"Newest Mail"}','2024-01-04T08:30:00Z'),
                (gen_random_uuid(),58,56,'matrix','multichannel-older','inbound','@person:example.test',
                 '11000000-0000-0000-0000-000000000006','{"sender_display_name":"Earlier Matrix"}','2024-01-03T08:30:00Z');
        ALTER TABLE public.memory_contact_identities ADD CONSTRAINT fixture_alias_publish
          CHECK (owner_agent_id<>54 OR identity_kind<>'galaris_user' OR display_name<>'Earlier Matrix') NOT VALID;
        "#).execute(&mut conn)).unwrap();
    let before_alias_publish: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert!(replay(&frame["database"]).unwrap_err()
        .contains("publish the final Messenger account alias names: SQLSTATE 23514"));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), before_alias_publish);
    runtime.block_on(raw_sql("ALTER TABLE public.memory_contact_identities DROP CONSTRAINT fixture_alias_publish")
        .execute(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap()["kind"], "applied");
    assert!(runtime.block_on(flag(&mut conn, "SELECT
        (SELECT count(*)=1 AND bool_and(owner_user_id IS NULL AND revision=1 AND metadata->>'display_name'='Newest Mail')
         FROM public.memory_items WHERE owner_agent_id=54)
        AND (SELECT count(*)=3 AND count(DISTINCT contact_item_id)=1
                    AND count(*) FILTER(WHERE identity_kind='galaris_user'
                          AND galaris_user_id=53 AND display_name='Earlier Matrix')=1
             FROM public.memory_contact_identities WHERE owner_agent_id=54)
        AND (SELECT count(contact_memory_item_id)=2 AND count(DISTINCT contact_memory_item_id)=1
             FROM public.messenger_messages WHERE remote_message_id IN ('multichannel-newer','multichannel-older'))")));
    let aliases_published: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap()["kind"], "applied");
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), aliases_published);

    // The local actor shares the account with Mail even though a second
    // OneBot Service gives the local address no global meaning.
    runtime.block_on(raw_sql(r#"
        DELETE FROM public.memory_items WHERE owner_agent_id=54;
        UPDATE public.services SET messenger_config='{"service":"one_bot"}' WHERE id=56;
        INSERT INTO public.services (id,code,label,description,connection_schema,messenger_config)
          VALUES(59,'contact-replay-other-onebot','Synthetic peer OneBot','Fixture','{}','{"service":"onebot"}');
        INSERT INTO public.connections (id,service_id,agent_id,active) VALUES(60,59,54,true);
        UPDATE public.messenger_users SET external_id='local-fixture' WHERE service_id=56;
        UPDATE public.messenger_messages SET platform='one_bot',user_id='local-fixture',
            metadata='{"sender_display_name":"Earlier OneBot"}' WHERE remote_message_id='multichannel-older';
        UPDATE public.messenger_users SET external_id='Person@Example.org' WHERE service_id=55;
        UPDATE public.messenger_messages SET user_id='Person@Example.org' WHERE remote_message_id='multichannel-newer';
        "#).execute(&mut conn)).unwrap();
    assert_eq!(compiled_replay(&frame["database"]).unwrap(), json!({"kind":"reconciler"}));
    assert!(runtime.block_on(flag(&mut conn, "SELECT
        (SELECT count(*)=1 AND bool_and(owner_user_id IS NULL AND revision=1
                 AND metadata->>'messaging_id'='mail' AND metadata->>'user_id'='person@example.org')
         FROM public.memory_items WHERE owner_agent_id=54)
        AND (SELECT count(*)=3 AND count(DISTINCT contact_item_id)=1
                    AND count(*) FILTER(WHERE namespace='one_bot' AND external_id='local-fixture')=1
                    AND count(*) FILTER(WHERE namespace='mail' AND external_id='person@example.org')=1
                    AND count(*) FILTER(WHERE namespace='galaris' AND display_name='Earlier OneBot')=1
             FROM public.memory_contact_identities WHERE owner_agent_id=54)
        AND (SELECT count(contact_memory_item_id)=2 AND count(DISTINCT contact_memory_item_id)=1
             FROM public.messenger_messages WHERE remote_message_id IN ('multichannel-newer','multichannel-older'))")));
    let cross_scope_published: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(compiled_replay(&frame["database"]).unwrap(), json!({"kind":"reconciler"}));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), cross_scope_published);

    // Both OneBot routes and Mail now have active, independently witnessed
    // senders. A Mail homonym belongs to a different Galaris account. Also
    // force a normal per-contact savepoint failure after the new links.
    runtime.block_on(raw_sql(r#"
        INSERT INTO public.users (id,email,hashed_password,is_active)
          VALUES(61,'synthetic-other-account@example.invalid','synthetic',true);
        INSERT INTO public.messenger_users (id,service_id,external_id,galaris_user_id)
          VALUES('11000000-0000-0000-0000-000000000007',59,'peer-fixture',53),
                ('11000000-0000-0000-0000-000000000008',55,'homonym@example.org',61);
        INSERT INTO public.messenger_messages
          (id,connection_id,service_id,platform,remote_message_id,direction,user_id,messenger_user_id,metadata,created_at)
          VALUES(gen_random_uuid(),60,59,'one_bot','multichannel-peer','inbound','peer-fixture',
                 '11000000-0000-0000-0000-000000000007','{"sender_display_name":"Newest Mail"}','2024-01-03T08:30:01Z'),
                (gen_random_uuid(),57,55,'mail','multichannel-homonym','inbound','homonym@example.org',
                 '11000000-0000-0000-0000-000000000008','{"sender_display_name":"Newest Mail"}','2024-01-03T08:30:02Z'),
                (gen_random_uuid(),57,55,'mail','multichannel-rejected','inbound','rejected-mixed@example.org',
                 NULL,'{}','2024-01-02T08:30:00Z');
        ALTER TABLE public.memory_items ADD CONSTRAINT fixture_mixed_rejected_contact
          CHECK (metadata->>'user_id' IS DISTINCT FROM 'rejected-mixed@example.org') NOT VALID
        "#).execute(&mut conn)).unwrap();
    let before_mixed_failure: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    let error = compiled_replay(&frame["database"]).unwrap_err();
    assert!(error.contains("Messenger-contact reconciliation failed") && error.contains("SQLSTATE 23514"), "{error}");
    assert!(!error.contains("rejected-mixed@example.org"));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), before_mixed_failure);

    // Compatibility IPC still exposes the published partial-failure report.
    let historical_report = replay(&frame["database"]).unwrap();
    assert_eq!(historical_report["kind"], "applied");
    assert_eq!(historical_report["counts"]["failures"].as_array().unwrap().len(), 1);
    assert!(runtime.block_on(flag(&mut conn, "SELECT
        (SELECT count(*)=3 AND count(DISTINCT contact.id)=1
             AND bool_and(contact.owner_agent_id=54 AND contact.owner_user_id IS NULL
                 AND contact.metadata->>'galaris_user_id'='53')
         FROM public.messenger_messages journal
         JOIN public.memory_items contact ON contact.id=journal.contact_memory_item_id
         WHERE journal.remote_message_id IN ('multichannel-newer','multichannel-older','multichannel-peer'))
        AND (SELECT count(*)=1 AND bool_and(contact.owner_agent_id=54 AND contact.owner_user_id IS NULL
                AND contact.metadata->>'display_name'='Newest Mail' AND contact.metadata->>'galaris_user_id'='61')
         FROM public.messenger_messages journal
         JOIN public.memory_items contact ON contact.id=journal.contact_memory_item_id
         WHERE journal.remote_message_id='multichannel-homonym')
        AND (SELECT count(*)=4 AND count(DISTINCT roster.contact_item_id)=1
                 AND count(*) FILTER(WHERE roster.namespace='one_bot')=2
                 AND count(*) FILTER(WHERE roster.namespace='mail' AND roster.external_id='person@example.org')=1
             FROM public.memory_contact_identities roster JOIN public.memory_items contact ON contact.id=roster.contact_item_id
             WHERE roster.owner_agent_id=54 AND contact.metadata->>'galaris_user_id'='53')
        AND (SELECT contact_memory_item_id IS NULL FROM public.messenger_messages
             WHERE remote_message_id='multichannel-rejected')")));
    runtime.block_on(raw_sql("ALTER TABLE public.memory_items DROP CONSTRAINT fixture_mixed_rejected_contact")
        .execute(&mut conn)).unwrap();
    assert_eq!(compiled_replay(&frame["database"]).unwrap(), json!({"kind":"reconciler"}));
    assert!(runtime.block_on(flag(&mut conn, "SELECT
        count(*)=3 AND bool_and(owner_user_id IS NULL) AND count(DISTINCT metadata->>'user_id')=3
        FROM public.memory_items WHERE owner_agent_id=54")));
    let published_mixed: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(compiled_replay(&frame["database"]).unwrap(), json!({"kind":"reconciler"}));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), published_mixed);

    // PostgreSQL permits the old sender FK and recorded Service to disagree
    // with the route. A matching address on the newest row does not make
    // the older, contradictory row eligible for the same private contact.
    runtime.block_on(raw_sql(r#"
        INSERT INTO public.messenger_messages
          (id,connection_id,service_id,platform,remote_message_id,direction,user_id,messenger_user_id,metadata,created_at)
          VALUES(gen_random_uuid(),57,56,'mail','latest-foreign-service','inbound','unproved-scope@example.org',
                 '11000000-0000-0000-0000-000000000006','{}','2024-01-05T08:30:00Z')
        "#).execute(&mut conn)).unwrap();
    let before_foreign_service: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert!(compiled_replay(&frame["database"]).unwrap_err().contains(super::CONTRADICTORY_PROVENANCE));
    let transitional = replay(&frame["database"]).unwrap();
    assert_eq!(transitional["kind"], "applied");
    assert_eq!(transitional["counts"]["invalid_senders_skipped"], 1);
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), before_foreign_service);
    runtime.block_on(raw_sql(r#"
        DELETE FROM public.messenger_messages WHERE remote_message_id='latest-foreign-service';
        INSERT INTO public.messenger_messages
          (id,connection_id,service_id,platform,remote_message_id,direction,user_id,sender_messenger_user_id,metadata,created_at)
          VALUES(gen_random_uuid(),57,55,'mail','older-foreign-actor','inbound','homonym@example.org',
                 '11000000-0000-0000-0000-000000000006','{}','2024-01-02T08:30:00Z')
        "#).execute(&mut conn)).unwrap();
    let before_foreign_actor: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert!(compiled_replay(&frame["database"]).unwrap_err().contains(super::CONTRADICTORY_PROVENANCE));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), before_foreign_actor);
    runtime.block_on(raw_sql("DELETE FROM public.messenger_messages WHERE remote_message_id='older-foreign-actor'")
        .execute(&mut conn)).unwrap();

    // Both rows predate the sender foreign keys. A directory row without
    // an account is neither required nor sufficient to share an identity.
    runtime.block_on(raw_sql(r#"
        INSERT INTO public.messenger_users (id,service_id,external_id)
          VALUES(gen_random_uuid(),44,'actorless-alpha');
        INSERT INTO public.connections (id,service_id,agent_id,active,singleton_key)
          VALUES(179,46,43,false,NULL);
        INSERT INTO public.messenger_messages
          (id,connection_id,service_id,platform,remote_message_id,direction,user_id,metadata,created_at)
          VALUES(gen_random_uuid(),45,44,'one_bot','historical-alpha','inbound','actorless-alpha','{}','2023-01-03T08:30:00Z'),
                (gen_random_uuid(),49,NULL,'one_bot','historical-beta','inbound','actorless-beta','{}','2023-01-04T08:30:00Z'),
                (gen_random_uuid(),179,46,'one_bot','historical-beta-older','inbound','actorless-beta','{}','2023-01-02T08:30:00Z');
        ALTER TABLE public.messenger_messages ADD CONSTRAINT reject_historical_link
          CHECK (remote_message_id <> 'historical-alpha' OR contact_memory_item_id IS NULL) NOT VALID
        "#).execute(&mut conn)).unwrap();
    let before_historical: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert!(compiled_replay(&frame["database"]).unwrap_err().contains("link the canonical inbound Messenger journal: SQLSTATE 23514"));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), before_historical);
    runtime.block_on(raw_sql("ALTER TABLE public.messenger_messages DROP CONSTRAINT reject_historical_link")
        .execute(&mut conn)).unwrap();
    assert_eq!(compiled_replay(&frame["database"]).unwrap(), json!({"kind":"reconciler"}));
    assert!(runtime.block_on(flag(&mut conn, "SELECT
        count(*)=2 AND count(DISTINCT contact.id)=2 AND bool_and(
          contact.owner_agent_id=43 AND contact.owner_user_id IS NULL
          AND contact.metadata->>'galaris_user_id' IS NULL
          AND roster.owner_agent_id=43 AND roster.external_id=journal.user_id
          AND roster.identity_kind='messenger' AND roster.namespace='one_bot')
        FROM public.messenger_messages journal
        JOIN public.memory_items contact ON contact.id=journal.contact_memory_item_id
        JOIN public.memory_contact_identities roster ON roster.contact_item_id=contact.id
        WHERE journal.remote_message_id IN ('historical-alpha','historical-beta')")));
    assert!(runtime.block_on(flag(&mut conn, "SELECT contact_memory_item_id IS NULL
        FROM public.messenger_messages WHERE remote_message_id='historical-beta-older'")));
    let historical: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(compiled_replay(&frame["database"]).unwrap(), json!({"kind":"reconciler"}));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), historical);

    // The same old raw address on another instance does not authorize
    // joining its journal to the private contact recovered above.
    runtime.block_on(raw_sql(r#"
        INSERT INTO public.messenger_messages
          (id,connection_id,service_id,platform,remote_message_id,direction,user_id,metadata)
          VALUES(gen_random_uuid(),49,46,'one_bot','historical-alpha-shadow','inbound','actorless-alpha','{}')
        "#).execute(&mut conn)).unwrap();
    let shadow: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert!(compiled_replay(&frame["database"]).unwrap_err().contains("outside the compiled reconciliation profile"));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), shadow);
}

#[test]
#[ignore = "requires an empty dbadmin_contact_replay_probe database and real Atlas"]
fn real_atlas_contact_replay_preserves_private_mail_identity_and_manual_coordinates() {
    let password = std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password");
    let frame = json!({
        "database":{"host":"127.0.0.1","port":5432,"database":DATABASE,"user":"testuser","password":password,
            "statement_timeout_ms":60000,"lock_timeout_ms":10000},
        "lock_timeout_ms":10000,"command_timeout_ms":60000,
    });
    let settings = Settings::new("127.0.0.1".into(), 5432, DATABASE.into(), "testuser".into(), password, 60_000, 10_000);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut conn = runtime.block_on(settings.connect_for_write("galaris-contact-replay-probe")).unwrap();
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT NOT EXISTS(SELECT 1 FROM pg_catalog.pg_tables WHERE schemaname='public')")));
    let mut schema = Vec::new();
    galaris_dbadmin::fresh_schema::run(&mut format!("{frame}\n").as_bytes(), &mut schema).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&schema).unwrap(), json!({"schema":"initialized"}));
    runtime.block_on(raw_sql(SEED).execute(&mut conn)).unwrap();
    let applied = replay(&frame["database"]).unwrap();
    assert_eq!(applied["kind"], "applied");
    assert_eq!(applied["counts"]["contacts_synced"], 1);
    assert_eq!(applied["counts"]["ai_senders_skipped"], 1);
    assert_eq!(applied["counts"]["invalid_senders_skipped"], 1);
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT (SELECT count(*)=1 AND bool_and(owner_agent_id=43 AND identity_kind='messenger'
                    AND namespace='mail' AND external_id='person@bücher.example.org')
                 FROM public.memory_contact_identities)
            AND (SELECT count(*)=1 FROM public.messenger_messages WHERE contact_memory_item_id IS NOT NULL)
            AND (SELECT metadata->>'display_name' = '{''b'': ''Synthetic'', ''aa'': [None, 1e-05, True]}'
                FROM public.memory_items WHERE owner_agent_id=43)")));
    let first_state: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap()["kind"], "applied");
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), first_state,
        "Replaying an initial publication must not rewrite provenance");
    runtime.block_on(raw_sql(FAILURE).execute(&mut conn)).unwrap();
    let before: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert!(replay(&frame["database"]).unwrap_err().contains("link the canonical inbound Messenger journal: SQLSTATE 23514"));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), before);
    runtime.block_on(raw_sql("ALTER TABLE public.messenger_messages DROP CONSTRAINT reject_late_contact_link")
        .execute(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap()["kind"], "applied");
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT (SELECT count(*)=1 AND bool_and(owner_agent_id=43 AND revision=2
                    AND metadata->>'display_name'='New remote name'
                    AND metadata->>'display_name_override'='[''Manual contact'', False]'
                    AND metadata#>>'{coordinates,phone_numbers,0,number}'='555-0101'
                    AND metadata#>>'{fixture_precision,count}'='1208925819614629174706177'
                    AND search_text LIKE '%555-0101%' AND search_text LIKE '%Manual contact%') FROM public.memory_items)
            AND (SELECT metadata#>>'{fixture_precision,count}'='1208925819614629174706177' FROM public.memory_sources)
            AND (SELECT content IS NULL AND media_type='application/json' AND content_profile_version IS NULL
                   AND provider_code='synthetic-legacy-store' AND resource_id='fixture:private-contact' FROM public.memory_items)
            AND (SELECT count(*)=2 AND bool_and(content IS NULL
                   AND CASE WHEN revision=1 THEN provider_code='native'
                            ELSE provider_code='synthetic-legacy-store' AND resource_id='fixture:private-contact' END)
                 FROM public.memory_revisions)
            AND NOT EXISTS (SELECT 1 FROM public.memory_revisions WHERE revision=2
                AND metadata#>>'{fixture_precision,count}' IS DISTINCT FROM '1208925819614629174706177')
            AND (SELECT count(*)=2 AND count(DISTINCT contact_memory_item_id)=1 FROM public.messenger_messages
                 WHERE contact_memory_item_id IS NOT NULL)")));
    let after: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap()["kind"], "applied");
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), after);

    runtime.block_on(raw_sql(INSERT_RETIRED_ADDRESSES).execute(&mut conn)).unwrap();
    let retired: String = runtime.block_on(query_scalar(RETIRED_STATE).fetch_one(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap()["kind"], "applied");
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT EXISTS(SELECT 1 FROM public.messenger_messages j
            JOIN public.memory_items i ON i.id=j.contact_memory_item_id
            JOIN public.memory_contact_identities a ON a.contact_item_id=i.id
            WHERE j.remote_message_id='human-successor' AND i.owner_agent_id=43
                AND NOT i.metadata ? 'fixture_sequence' AND i.content IS NULL
                AND a.owner_agent_id=43 AND a.namespace='mail' AND a.external_id='successor@example.org')
        AND (SELECT count(*)=66 FROM public.memory_items WHERE metadata ? 'fixture_sequence')
        AND NOT EXISTS(SELECT 1 FROM public.memory_contact_identities a JOIN public.memory_items i
            ON i.id=a.contact_item_id WHERE i.metadata ? 'fixture_sequence')")));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(RETIRED_STATE).fetch_one(&mut conn)).unwrap(), retired,
        "Relinking a forgotten address must not rewrite its manually managed history");
    let successor_state: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap()["kind"], "applied");
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), successor_state);

    runtime.block_on(raw_sql("UPDATE public.memory_items SET content='synthetic stored bytes'
        WHERE provider_code='synthetic-legacy-store'").execute(&mut conn)).unwrap();
    let materialized: String = runtime.block_on(query_scalar(SNAPSHOT).fetch_one(&mut conn)).unwrap();
    assert_eq!(replay(&frame["database"]).unwrap()["kind"], "not_applicable");
    assert_eq!(runtime.block_on(query_scalar::<_, String>(SNAPSHOT).fetch_one(&mut conn)).unwrap(), materialized);
}
