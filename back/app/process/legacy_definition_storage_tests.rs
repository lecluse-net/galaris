use galaris_database::{PgConnection, Settings, query, query_scalar, raw_sql};
use serde_json::{Value, json};

const DATABASE: &str = "dbadmin_process_source_probe";
const CURRENT: &str = "cd000000-0000-0000-0000-000000000001";
const PREVIOUS: &str = "cd000000-0000-0000-0000-000000000002";
const OWNED_FILE: &str = "ce000000-0000-0000-0000-000000000003";
const OTHER_FILE: &str = "ce000000-0000-0000-0000-000000000004";
const BPMN: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
    xmlns:g="https://galaris.ai/bpmn/v1" targetNamespace="https://galaris.ai/bpmn/v1">
  <process id="fixture" name="Current title" isExecutable="false">
    <extensionElements><g:workflow>{"actors":[{"id":"reviewer","name":"Fixture reviewer","kind":"human","user_id":12}]}</g:workflow></extensionElements>
    <laneSet id="lanes"><lane id="review_lane" name="Fixture reviewer">
      <flowNodeRef>prepare</flowNodeRef>
    </lane></laneSet>
    <startEvent id="begin"/>
    <userTask id="prepare"><extensionElements>
      <g:config>{"prompt":"Prepare the synthetic fixture","actor":"reviewer"}</g:config>
    </extensionElements></userTask>
    <serviceTask id="lookup"><extensionElements>
      <g:config>{"tool":"tool_admin_get","tool_arguments":{"tool_id":13}}</g:config>
    </extensionElements></serviceTask>
    <task id="count"><extensionElements>
      <g:config>{"prompt":"Count synthetic checks"}</g:config>
    </extensionElements><standardLoopCharacteristics testBefore="true" loopMaximum="3">
      <loopCondition>2 * ($loopCounter + 1) &lt;= 6</loopCondition>
    </standardLoopCharacteristics></task>
    <subProcess id="repeat_fixture">
      <extensionElements>
        <g:config>{"loop_kind":"for","items":"{'é': input.values}['\\u00e9']"}</g:config>
        <g:workflow>{}</g:workflow>
      </extensionElements>
      <startEvent id="repeat_begin"/><endEvent id="repeat_end"/>
      <sequenceFlow id="repeat_path" sourceRef="repeat_begin" targetRef="repeat_end"/>
    </subProcess>
    <intermediateCatchEvent id="wait"><timerEventDefinition>
      <timeCycle>R2/2028-05-04T13:00:00+02:00/2028-05-04T11:01:00Z</timeCycle>
    </timerEventDefinition></intermediateCatchEvent>
    <intermediateThrowEvent id="marker"/>
    <endEvent id="finish"/>
    <sequenceFlow id="path1" sourceRef="begin" targetRef="prepare"/>
    <sequenceFlow id="path7" sourceRef="begin" targetRef="lookup"/>
    <sequenceFlow id="path2" sourceRef="prepare" targetRef="lookup"/>
    <sequenceFlow id="path3" sourceRef="lookup" targetRef="count"/>
    <sequenceFlow id="path8" sourceRef="count" targetRef="repeat_fixture"/>
    <sequenceFlow id="path4" sourceRef="repeat_fixture" targetRef="wait"/>
    <sequenceFlow id="path5" sourceRef="wait" targetRef="marker"/>
    <sequenceFlow id="path6" sourceRef="marker" targetRef="finish"/>
  </process>
</definitions>"#;
const TYPED_BPMN: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
    xmlns:g="https://galaris.ai/bpmn/v1" targetNamespace="https://galaris.ai/bpmn/v1">
  <process id="typed_fixture" isExecutable="true">
    <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","actors":[],
      "execution_agent_id":null,"inputs":[{"name":"ticket","type":"string","nullable":false}],
      "outputs":[{"name":"review","type":"bool","nullable":false}]}</g:workflow></extensionElements>
    <startEvent id="begin"><extensionElements><g:config>{}</g:config></extensionElements></startEvent>
    <task id="decide"><extensionElements><g:config>{"prompt":"Current typed review",
      "inputs":[{"name":"ticket","type":"string","nullable":false}],
      "outputs":[{"name":"review","type":"bool","nullable":false}]}</g:config></extensionElements></task>
    <endEvent id="finish"><extensionElements><g:config>{}</g:config></extensionElements></endEvent>
    <sequenceFlow id="first" sourceRef="begin" targetRef="decide"/>
    <sequenceFlow id="last" sourceRef="decide" targetRef="finish"/>
  </process>
</definitions>"#;

const INITIAL: &str = "
    INSERT INTO public.users(id,email,hashed_password,is_active)
      VALUES(11,'fixture-process-owner@example.invalid','not-a-password-hash',true),
            (12,'fixture-process-reader@example.invalid','not-a-password-hash',true);
    INSERT INTO public.services(id,code,label,description,connection_schema)
      VALUES(13,'synthetic-process-source','Synthetic source','Synthetic source','{}');
    INSERT INTO public.share_configs(id,resource_kind,global_access,group_access)
      VALUES('00000000-0000-0000-0000-000000000014','document',1,2),
            ('00000000-0000-0000-0000-000000000015','process',0,0);
    INSERT INTO public.share_grants(id,share_id,user_id,can_write)
      VALUES('00000000-0000-0000-0000-000000000016','00000000-0000-0000-0000-000000000014',12,true)";
const SEED: &str = "
    INSERT INTO public.documents(id,title,provider_code,resource_id,document_format,media_type,
                 revision,lock_version,content_hash,owner_user_id,share_id,share_kind)
    VALUES('00000000-0000-0000-0000-000000000020','Synthetic protected definition','native',$1,'process',
           'application/bpmn+xml',2,5,encode(sha256(convert_to($2,'UTF8')),'hex'),11,
           '00000000-0000-0000-0000-000000000014','document')";
const HISTORY: &str = "
    INSERT INTO public.document_revisions(id,document_id,revision,provider_code,resource_id,content_hash,
                 content_type,media_type,title,created_at)
    VALUES('00000000-0000-0000-0000-000000000021','00000000-0000-0000-0000-000000000020',1,'native',$1,
       encode(sha256(convert_to($2,'UTF8')),'hex'),'text','application/bpmn+xml','Old', '2024-01-03T08:30:45.123456Z')";
const PROCESS: &str = "
    INSERT INTO public.process_definitions(id,service_id,engine_process_id,code,label,document_id,share_id,share_kind)
    VALUES(17,13,'fixture','source-fixture','Unmigrated','00000000-0000-0000-0000-000000000020',
           '00000000-0000-0000-0000-000000000015','process')";
const UPDATE_DIGEST: &str = "UPDATE public.documents SET content_hash=encode(sha256(convert_to($1,'UTF8')),'hex')
    WHERE id='00000000-0000-0000-0000-000000000020'";
const SHARED_POINTER: &str = "
    INSERT INTO public.share_configs(id,resource_kind,global_access,group_access)
      VALUES('00000000-0000-0000-0000-000000000017','document',0,0);
    INSERT INTO public.documents(id,title,provider_code,resource_id,document_format,media_type,
                 revision,lock_version,content,content_hash,owner_user_id,share_id,share_kind)
    VALUES('00000000-0000-0000-0000-000000000022','Unrelated private definition','native',
           'cd000000-0000-0000-0000-000000000001','process','application/bpmn+xml',
           3,7,'Unrelated private content',encode(sha256(convert_to('Unrelated private content','UTF8')),'hex'),12,
           '00000000-0000-0000-0000-000000000017','document')";
const REGISTER_FILE: &str = "
    INSERT INTO public.files (id,name,media_type,size_bytes,sha256,backend,storage_key)
    VALUES ($1::text::uuid,'Synthetic retained definition','application/bpmn+xml',
          octet_length($2::text),encode(sha256(convert_to($2,'UTF8')),'hex'),'disk','ce/00/'||$1::text)";
const OTHER_REVISION: &str = "
    INSERT INTO public.document_revisions
      (id,document_id,revision,provider_code,resource_id,content_hash,content_type,media_type,title,storage_kind,file_id)
    VALUES('00000000-0000-0000-0000-000000000023','00000000-0000-0000-0000-000000000022',
      2,'native',$1,encode(sha256(convert_to($2,'UTF8')),'hex'),'text','application/bpmn+xml',
      'Unrelated private revision','file',$3::text::uuid)";
const SNAPSHOT: &str = "
    SELECT string_agg(row_type || ':' || version, ';' ORDER BY row_type, item)
    FROM (
      SELECT 'doc' AS row_type,id::text AS item,xmin::text AS version FROM public.documents
      UNION ALL SELECT 'doc_rev',id::text,xmin::text FROM public.document_revisions
      UNION ALL SELECT 'definition',id::text,xmin::text FROM public.process_definitions
      UNION ALL SELECT 'def_rev',id::text,xmin::text FROM public.process_definition_revisions
      UNION ALL SELECT 'share',id::text,xmin::text FROM public.share_configs
      UNION ALL SELECT 'grant',id::text,xmin::text FROM public.share_grants
      UNION ALL SELECT 'file',id::text,xmin::text FROM public.files
    ) rows";

async fn snapshot(conn: &mut PgConnection) -> String {
    query_scalar(SNAPSHOT).fetch_one(conn).await.unwrap()
}

fn transfer(database: &Value) -> Result<Value, String> {
    let request = json!({"operation":"transfer","database":database});
    let mut output = Vec::new();
    super::run(&mut format!("{request}\n").as_bytes(), &mut output)?;
    Ok(serde_json::from_slice(&output).unwrap())
}

fn action(database: &Value, delta: Value) -> Value {
    let mut catalogue = galaris_dbadmin::native_action::Catalogue::default();
    super::register(&mut catalogue).unwrap();
    let request = json!({
        "key": "app.process.native_definition_storage", "phase": "after_expand",
        "database": database, "delta": delta,
    });
    let mut output = Vec::new();
    galaris_dbadmin::native_action::run_command(&catalogue, &mut format!("{request}\n").as_bytes(), &mut output).unwrap();
    serde_json::from_slice(&output).unwrap()
}

#[test]
fn legacy_definition_action_keeps_the_published_trigger_and_receipt() {
    let mut catalogue = galaris_dbadmin::native_action::Catalogue::default();
    super::register(&mut catalogue).unwrap();
    let mut output = Vec::new();
    catalogue.describe(&mut output).unwrap();
    let declarations: Value = serde_json::from_slice(&output).unwrap();
    let declared = &declarations[0]["action"];
    assert_eq!(declared["key"], "app.process.native_definition_storage");
    assert_eq!(declared["phase"], "after_expand");
    assert_eq!(declared["checksum"], "process-owned-bpmn-and-history-v1");
    assert_eq!(declared["required"], true);
    assert_eq!(declared["when_any"], json!([{"change":"column_added","name":"process_definitions.bpmn_xml"}]));
}

#[test]
#[ignore = "requires the isolated, populated image 0.2.0 starting point from the published Process action probe"]
fn published_020_process_action_refuses_before_expansion() {
    let password = std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password");
    let settings = Settings::new("db-test".into(), 5432, "test_db".into(), "testuser".into(), password.clone(), 60_000, 10_000);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut conn = runtime.block_on(settings.connect_for_write("galaris-published-process-action-probe")).unwrap();
    assert!(runtime.block_on(query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM public.process_definitions p JOIN public.documents d ON d.id=p.document_id
             WHERE p.code='synthetic_process_action_published_020' AND p.bpmn_xml IS NULL
               AND EXISTS(SELECT 1 FROM public.document_revisions r WHERE r.document_id=d.id)
               AND EXISTS(SELECT 1 FROM public.share_grants g WHERE g.share_id=d.share_id))
          AND EXISTS(SELECT 1 FROM information_schema.columns WHERE
               table_schema='public' AND table_name='documents' AND column_name='document_type')
          AND NOT EXISTS(SELECT 1 FROM information_schema.columns WHERE
               table_schema='public' AND table_name='documents' AND column_name='document_format')
          AND EXISTS(SELECT 1 FROM public.dbadmin_actions WHERE key='app.process.native_definition_storage'
               AND status='deferred' AND checksum='process-owned-bpmn-and-history-v1' AND attempts=0)",
    ).fetch_one(&mut conn)).unwrap(), "the database must be the unchanged published fixture");
    let before = runtime.block_on(snapshot(&mut conn));
    let receipt = action(&json!({
        "host":"db-test", "port":5432, "database":"test_db", "user":"testuser", "password":password,
        "statement_timeout_ms":60000, "lock_timeout_ms":10000,
    }), json!({}));
    assert_eq!(receipt["status"], "failed");
    assert!(receipt["message"].as_str().unwrap().contains("requires missing public."));
    assert_eq!(runtime.block_on(snapshot(&mut conn)), before);
    assert!(runtime.block_on(query_scalar::<_, bool>(
        "SELECT status='failed' AND phase='after_expand' AND attempts=0 AND checksum='process-owned-bpmn-and-history-v1'
           FROM public.dbadmin_actions WHERE key='app.process.native_definition_storage'",
    ).fetch_one(&mut conn)).unwrap());
    assert!(runtime.block_on(query_scalar::<_, bool>(
        "SELECT to_regclass('public.document_summary_revisions') IS NOT NULL
           AND to_regclass('galaris_migration.document_summary_history_sources') IS NULL",
    ).fetch_one(&mut conn)).unwrap());
}

// The journal and File-FK contract are independent of whether the full
// historical BPMN compiler profile has been ported in the packaged binary.
const SUPPORTED_BPMN: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
    xmlns:g="https://galaris.ai/bpmn/v1" targetNamespace="https://galaris.ai/bpmn/v1">
  <process id="fixture" name="Current title" isExecutable="true">
    <extensionElements><g:workflow>{}</g:workflow></extensionElements>
    <startEvent id="begin"/><endEvent id="finish"/>
    <sequenceFlow id="entry" sourceRef="begin" targetRef="finish"/>
  </process>
</definitions>"#;

#[test]
fn archival_bpmn_validity_does_not_authorize_native_launch() {
    let launchable = SUPPORTED_BPMN.replace(
        "<g:workflow>{}</g:workflow>",
        r#"<g:workflow>{"schema_version":"galaris.bpmn/v2"}</g:workflow>"#,
    );
    assert!(crate::execution_plan::Plan::compile(&launchable).is_some());
    for (attribute, expects_launch) in [
        (" isExecutable=\"1\"", true),
        (" isExecutable=\"false\"", false),
        (" isExecutable=\"0\"", false),
        ("", false),
    ] {
        let xml = launchable.replace(" isExecutable=\"true\"", attribute);
        assert!(super::bpmn_linear_compiler::compile(&xml).is_some(), "{attribute:?}");
        assert_eq!(crate::execution_plan::Plan::compile(&xml).is_some(), expects_launch, "{attribute:?}");
        let invalid = xml.replace("targetRef=\"finish\"", "targetRef=\"missing_target\"");
        assert!(super::bpmn_linear_compiler::compile(&invalid).is_none(), "{attribute:?}");
        assert!(crate::execution_plan::Plan::compile(&invalid).is_none(), "{attribute:?}");
    }
}

#[test]
#[ignore = "requires an empty dbadmin_process_source_probe, real Atlas, and a disposable /data/files"]
fn phase_action_replays_a_supported_file_backed_cohort() {
    verify_process_phase(SUPPORTED_BPMN, None);
}

#[test]
#[ignore = "requires an empty dbadmin_process_source_probe, real Atlas, and a disposable /data/files"]
fn phase_action_preserves_non_executable_composite_bpmn() {
    let workflow = super::bpmn_linear_compiler::compile(BPMN).expect("valid legacy composite must be archivable");
    let workflow = serde_json::to_value(workflow).unwrap();
    let nodes = workflow["nodes"].as_array().unwrap();
    for (id, kind) in [("prepare", "human_task"), ("lookup", "tool_call"), ("repeat_fixture", "for"),
                       ("wait", "timer"), ("marker", "event_none")] {
        assert!(nodes.iter().any(|node| node["id"] == id && node["kind"] == kind));
    }
    assert!(super::bpmn_linear_compiler::compile_for_execution(BPMN).is_none());
    let invalid = BPMN.replace("targetRef=\"finish\"", "targetRef=\"missing_target\"");
    assert_ne!(invalid, BPMN);
    assert!(super::bpmn_linear_compiler::compile(&invalid).is_none());
    verify_process_phase(BPMN, Some(invalid));
}

fn verify_process_phase(current_bpmn: &str, invalid: Option<String>) {
    let password = std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password");
    let frame = json!({
        "database":{"host":"127.0.0.1","port":5432,"database":DATABASE,"user":"testuser","password":password,
            "statement_timeout_ms":60000,"lock_timeout_ms":10000},
        "lock_timeout_ms":10000,"command_timeout_ms":60000,
    });
    let settings = Settings::new("127.0.0.1".into(), 5432, DATABASE.into(), "testuser".into(), password, 60_000, 10_000);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut conn = runtime.block_on(settings.connect_for_write("galaris-process-phase-probe")).unwrap();
    assert!(runtime.block_on(query_scalar::<_, bool>(
        "SELECT NOT EXISTS(SELECT 1 FROM pg_catalog.pg_tables WHERE schemaname='public')").fetch_one(&mut conn)).unwrap());
    let mut schema = Vec::new();
    galaris_dbadmin::fresh_schema::run(&mut format!("{frame}\n").as_bytes(), &mut schema).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&schema).unwrap(), json!({"schema":"initialized"}));
    assert!(super::bpmn_linear_compiler::compile(current_bpmn).is_some());
    let original = current_bpmn.replace("Current title", "Historical title");
    let corrupt = original.replace("Historical title", "Untrusted title!");
    assert_ne!(corrupt, original);
    assert_eq!(corrupt.len(), original.len());
    let owned_path = format!("/data/files/ce/00/{OWNED_FILE}");
    let other_path = format!("/data/files/ce/00/{OTHER_FILE}");
    let other_bytes = "Unrelated private history";
    std::fs::create_dir_all("/data/files/ce/00").unwrap();
    std::fs::write(&owned_path, &corrupt).unwrap();
    std::fs::write(&other_path, other_bytes).unwrap();

    runtime.block_on(async {
        raw_sql(INITIAL).execute(&mut conn).await.unwrap();
        query(SEED).bind(CURRENT).bind(current_bpmn).execute(&mut conn).await.unwrap();
        query(HISTORY).bind(PREVIOUS).bind(&original).execute(&mut conn).await.unwrap();
        query(PROCESS).execute(&mut conn).await.unwrap();
        raw_sql(SHARED_POINTER).execute(&mut conn).await.unwrap();
        query("UPDATE public.documents SET content=$1
            WHERE id='00000000-0000-0000-0000-000000000020'").bind(current_bpmn).execute(&mut conn).await.unwrap();
        query(REGISTER_FILE).bind(OWNED_FILE).bind(&original).execute(&mut conn).await.unwrap();
        query(REGISTER_FILE).bind(OTHER_FILE).bind(other_bytes).execute(&mut conn).await.unwrap();
        query("UPDATE public.document_revisions SET storage_kind='file',file_id=$1::text::uuid
            WHERE id='00000000-0000-0000-0000-000000000021'").bind(OWNED_FILE).execute(&mut conn).await.unwrap();
        query(OTHER_REVISION).bind(PREVIOUS).bind(other_bytes).bind(OTHER_FILE).execute(&mut conn).await.unwrap();
    });
    let corrupted_file = runtime.block_on(snapshot(&mut conn));
    let refused = transfer(&frame["database"]).unwrap_err();
    assert!(refused.contains("do not match the recorded revision digest"), "{refused}");
    assert_eq!(runtime.block_on(snapshot(&mut conn)), corrupted_file);
    std::fs::write(&owned_path, &original).unwrap();
    let invalid = invalid.unwrap_or_else(|| current_bpmn.replace(
        "</definitions>",
        "<globalScriptTask id=\"local_script\" scriptLanguage=\"text/x-python\"><script>result = {}</script></globalScriptTask></definitions>",
    ));
    runtime.block_on(async {
        raw_sql("
            INSERT INTO public.share_configs(id,resource_kind,global_access,group_access)
              VALUES('00000000-0000-0000-0000-000000000043','document',0,0),
                    ('00000000-0000-0000-0000-000000000044','process',0,0);
            INSERT INTO public.process_definitions
              (id,service_id,engine_process_id,code,label,share_id,share_kind,deleted_at)
              VALUES(19,13,'archived_fixture','archived-fixture','Unmigrated',
                '00000000-0000-0000-0000-000000000044','process','2025-01-01T00:00:00Z')"
        ).execute(&mut conn).await.unwrap();
        query("
            INSERT INTO public.documents
                (id,title,provider_code,resource_id,document_format,media_type,revision,lock_version,content,
                 size_bytes,content_hash,owner_user_id,share_id,share_kind,deleted_at)
            VALUES('00000000-0000-0000-0000-000000000041','Synthetic archived definition','native',
                'cf000000-0000-0000-0000-000000000003','process','application/bpmn+xml',2,9,$1,
                octet_length($1::text),encode(sha256(convert_to($1,'UTF8')),'hex'),11,
                '00000000-0000-0000-0000-000000000043','document','2025-01-01T00:00:00Z')
        ").bind(&invalid).execute(&mut conn).await.unwrap();
        raw_sql("
            UPDATE public.process_definitions SET document_id='00000000-0000-0000-0000-000000000041' WHERE id=19;
            INSERT INTO public.document_revisions
                (id,document_id,revision,provider_code,resource_id,content_hash,content_type,media_type,title,content)
            VALUES('00000000-0000-0000-0000-000000000042','00000000-0000-0000-0000-000000000041',1,'native',
                'cf000000-0000-0000-0000-000000000004',encode(sha256(convert_to('<definitions/>','UTF8')),'hex'),
                'text','application/bpmn+xml','Historical non-executable revision','<definitions/>')"
        ).execute(&mut conn).await.unwrap();
    });
    let with_pending_sources = runtime.block_on(snapshot(&mut conn));
    assert_eq!(action(&frame["database"], json!({}))["status"], "skipped");
    assert_eq!(runtime.block_on(snapshot(&mut conn)), with_pending_sources);
    runtime.block_on(raw_sql("
        INSERT INTO public.dbadmin_actions (key,phase,checksum,status,attempts)
        VALUES ('app.process.native_definition_storage','after_expand','process-owned-bpmn-and-history-v1','deferred',0)"
    ).execute(&mut conn)).unwrap();
    let outside = action(&frame["database"], json!({}));
    assert_eq!(outside["status"], "failed");
    assert_eq!(outside["message"], "Legacy BPMN Process definition is outside the compiled migration profile");
    assert_eq!(runtime.block_on(snapshot(&mut conn)), with_pending_sources);

    // A real late unique violation rolls back even the earlier processed
    // definition and keeps the original published receipt open to retry.
    runtime.block_on(async {
        query("UPDATE public.documents SET content=$1,size_bytes=octet_length($1::text),
            content_hash=encode(sha256(convert_to($1,'UTF8')),'hex')
            WHERE id='00000000-0000-0000-0000-000000000041'")
            .bind(current_bpmn).execute(&mut conn).await.unwrap();
        raw_sql("INSERT INTO public.process_definition_revisions(id,process_id,revision,bpmn_xml)
            VALUES('00000000-0000-0000-0000-000000000042',17,99,'Synthetic conflict')"
        ).execute(&mut conn).await.unwrap();
    });
    let conflict = runtime.block_on(snapshot(&mut conn));
    let failed = action(&frame["database"], json!({}));
    assert_eq!(failed["status"], "failed");
    assert!(failed["message"].as_str().unwrap().contains("copy a legacy BPMN Process revision: SQLSTATE 23505"), "{failed}");
    assert_eq!(runtime.block_on(snapshot(&mut conn)), conflict);
    runtime.block_on(raw_sql("DELETE FROM public.process_definition_revisions
        WHERE id='00000000-0000-0000-0000-000000000042'").execute(&mut conn)).unwrap();
    assert_eq!(action(&frame["database"], json!({}))["status"], "applied");
    assert!(runtime.block_on(query_scalar::<_, bool>("SELECT
        a.status='applied' AND a.attempts=3 AND a.checksum='process-owned-bpmn-and-history-v1' AND p.archived
        AND p.deleted_at='2025-01-01T00:00:00Z' AND p.document_id IS NULL AND p.bpmn_xml=$1 AND p.lock_version=9
        AND r.bpmn_xml='<definitions/>' AND r.revision=1
        AND d.deleted_at='2025-01-01T00:00:00Z' AND d.content=$1 AND d.lock_version=9
        FROM public.process_definitions p JOIN public.process_definition_revisions r ON r.process_id=p.id
        CROSS JOIN public.documents d CROSS JOIN public.dbadmin_actions a
        WHERE p.id=19 AND d.id='00000000-0000-0000-0000-000000000041'
          AND a.key='app.process.native_definition_storage'",
    ).bind(current_bpmn).fetch_one(&mut conn)).unwrap());
    assert!(runtime.block_on(query_scalar::<_, bool>(
        "SELECT p.document_id IS NULL AND p.bpmn_xml=$1 AND p.label='Synthetic protected definition'
                AND p.owner_user_id=11 AND p.revision=2 AND p.lock_version=5
                AND r.id='00000000-0000-0000-0000-000000000021' AND r.revision=1 AND r.bpmn_xml=$2
                AND r.created_at='2024-01-03T08:30:45.123456Z'
                AND s.global_access=1 AND s.group_access=2 AND g.user_id=12 AND g.can_write
                AND d.deleted_at IS NOT NULL AND d.resource_id=$3 AND d.content=$1
                AND other.deleted_at IS NULL AND other.resource_id=$3 AND other.content='Unrelated private content'
                AND other.owner_user_id=12 AND other.revision=3 AND other.lock_version=7
                AND other_policy.global_access=0 AND other_policy.group_access=0
                AND doc_revision.storage_kind='file' AND doc_revision.file_id=$4::text::uuid
                AND other_revision.storage_kind='file' AND other_revision.file_id=$5::text::uuid
                AND doc_revision.resource_id=other_revision.resource_id
         FROM public.process_definitions p JOIN public.process_definition_revisions r ON r.process_id=p.id
         JOIN public.share_configs s ON s.id=p.share_id JOIN public.share_grants g ON g.share_id=s.id
         CROSS JOIN public.documents d
         JOIN public.documents other ON other.id='00000000-0000-0000-0000-000000000022'
         JOIN public.share_configs other_policy ON other_policy.id=other.share_id
         JOIN public.document_revisions doc_revision ON doc_revision.id=r.id
         JOIN public.document_revisions other_revision ON other_revision.document_id=other.id
         WHERE p.id=17 AND d.id='00000000-0000-0000-0000-000000000020'",
    ).bind(current_bpmn).bind(&original).bind(CURRENT).bind(OWNED_FILE).bind(OTHER_FILE).fetch_one(&mut conn)).unwrap());
    assert_eq!(std::fs::read_to_string(owned_path).unwrap(), original);
    assert_eq!(std::fs::read_to_string(other_path).unwrap(), other_bytes);
    let migrated = runtime.block_on(snapshot(&mut conn));
    assert_eq!(action(&frame["database"], json!({}))["status"], "skipped");
    assert_eq!(runtime.block_on(snapshot(&mut conn)), migrated);
}

#[test]
#[ignore = "requires an empty dbadmin_process_source_probe database, real Atlas, and disposable /data/memory and /data/files"]
fn real_atlas_process_transfer_verifies_and_preserves_file_backed_and_typed_history() {
    let password = std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password");
    let frame = json!({
        "database":{"host":"127.0.0.1","port":5432,"database":DATABASE,"user":"testuser","password":password,
            "statement_timeout_ms":60000,"lock_timeout_ms":10000},
        "lock_timeout_ms":10000,"command_timeout_ms":60000,
    });
    let settings = Settings::new("127.0.0.1".into(), 5432, DATABASE.into(), "testuser".into(), password, 60_000, 10_000);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut conn = runtime.block_on(settings.connect_for_write("galaris-process-source-probe")).unwrap();
    assert!(runtime.block_on(query_scalar::<_, bool>(
        "SELECT NOT EXISTS(SELECT 1 FROM pg_catalog.pg_tables WHERE schemaname='public')").fetch_one(&mut conn)).unwrap());
    let mut schema = Vec::new();
    galaris_dbadmin::fresh_schema::run(&mut format!("{frame}\n").as_bytes(), &mut schema).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&schema).unwrap(), json!({"schema":"initialized"}));
    let original = BPMN.replace("Current title", "Historical title");
    let current_file = format!("/data/memory/cd/{CURRENT}");
    let history_file = format!("/data/memory/cd/{PREVIOUS}");
    std::fs::create_dir_all("/data/memory/cd").unwrap();
    std::fs::write(&current_file, BPMN).unwrap();
    // Well-formed but wrong bytes must not be copied over the owning revision.
    std::fs::write(&history_file, BPMN).unwrap();
    runtime.block_on(async {
        raw_sql(INITIAL).execute(&mut conn).await.unwrap();
        query(SEED).bind(CURRENT).bind(BPMN).execute(&mut conn).await.unwrap();
        query(HISTORY).bind(PREVIOUS).bind(&original).execute(&mut conn).await.unwrap();
        query(PROCESS).execute(&mut conn).await.unwrap();
    });
    let before = runtime.block_on(snapshot(&mut conn));
    assert!(transfer(&frame["database"]).unwrap_err().contains("do not match the recorded revision digest"));
    assert_eq!(runtime.block_on(snapshot(&mut conn)), before);
    std::fs::write(&history_file, &original).unwrap();
    let conflicting = BPMN.replace(r#""tool_id":13"#, r#""tool_id":13,"service_id":99"#);
    std::fs::write(&current_file, &conflicting).unwrap();
    runtime.block_on(query(UPDATE_DIGEST).bind(&conflicting).execute(&mut conn)).unwrap();
    let unqualified = runtime.block_on(snapshot(&mut conn));
    assert_eq!(transfer(&frame["database"]).unwrap(), json!({"transferred":false}));
    assert_eq!(runtime.block_on(snapshot(&mut conn)), unqualified);
    std::fs::write(&current_file, BPMN).unwrap();
    runtime.block_on(query(UPDATE_DIGEST).bind(BPMN).execute(&mut conn)).unwrap();
    // At the inline tier an unrelated owner reuses the historical pointer.
    // The matching bytes on disk are of a lower tier and cannot disambiguate
    // inline storage. Do not copy the other owner's bytes or retire either
    // source without the locked owner's digest matching an inline candidate.
    runtime.block_on(raw_sql(SHARED_POINTER).execute(&mut conn)).unwrap();
    let before_inline = runtime.block_on(snapshot(&mut conn));
    assert_eq!(transfer(&frame["database"]).unwrap(), json!({"transferred":false}));
    assert_eq!(runtime.block_on(snapshot(&mut conn)), before_inline);
    runtime.block_on(query("UPDATE public.documents SET content=$1
        WHERE id='00000000-0000-0000-0000-000000000020'").bind(BPMN).execute(&mut conn)).unwrap();

    // Two retained revisions now claim the old resource pointer but keep
    // distinct managed Files. The explicit FK chooses the only owned File.
    let owned_path = format!("/data/files/ce/00/{OWNED_FILE}");
    let other_path = format!("/data/files/ce/00/{OTHER_FILE}");
    let other_bytes = "Unrelated private history";
    let corrupt = original.replace("Historical title", "Untrusted title!");
    assert_ne!(corrupt, original);
    assert_eq!(corrupt.len(), original.len());
    std::fs::create_dir_all("/data/files/ce/00").unwrap();
    std::fs::write(&owned_path, &corrupt).unwrap();
    std::fs::write(&other_path, other_bytes).unwrap();
    runtime.block_on(async {
        query(REGISTER_FILE).bind(OWNED_FILE).bind(&original).execute(&mut conn).await.unwrap();
        query(REGISTER_FILE).bind(OTHER_FILE).bind(other_bytes).execute(&mut conn).await.unwrap();
        query("UPDATE public.document_revisions SET storage_kind='file',file_id=$1::text::uuid
            WHERE id='00000000-0000-0000-0000-000000000021'").bind(OWNED_FILE).execute(&mut conn).await.unwrap();
        query(OTHER_REVISION).bind(PREVIOUS).bind(other_bytes).bind(OTHER_FILE).execute(&mut conn).await.unwrap();
    });
    let corrupted_file = runtime.block_on(snapshot(&mut conn));
    assert!(transfer(&frame["database"]).unwrap_err().contains("do not match the recorded revision digest"));
    assert_eq!(runtime.block_on(snapshot(&mut conn)), corrupted_file);
    std::fs::write(&owned_path, &original).unwrap();
    assert_eq!(transfer(&frame["database"]).unwrap(), json!({"transferred":true}));
    assert!(runtime.block_on(query_scalar::<_, bool>(
        "SELECT p.document_id IS NULL AND p.bpmn_xml=$1 AND p.label='Synthetic protected definition'
                AND p.owner_user_id=11 AND p.revision=2 AND p.lock_version=5
                AND r.id='00000000-0000-0000-0000-000000000021' AND r.revision=1 AND r.bpmn_xml=$2
                AND r.created_at='2024-01-03T08:30:45.123456Z'
                AND s.global_access=1 AND s.group_access=2 AND g.user_id=12 AND g.can_write
                AND d.deleted_at IS NOT NULL AND d.resource_id=$3 AND d.content=$1
                AND other.deleted_at IS NULL AND other.resource_id=$3 AND other.content='Unrelated private content'
                AND other.owner_user_id=12 AND other.revision=3 AND other.lock_version=7
                AND other_policy.global_access=0 AND other_policy.group_access=0
                AND doc_revision.storage_kind='file' AND doc_revision.file_id=$4::text::uuid
                AND other_revision.storage_kind='file' AND other_revision.file_id=$5::text::uuid
                AND doc_revision.resource_id=other_revision.resource_id
         FROM public.process_definitions p JOIN public.process_definition_revisions r ON r.process_id=p.id
         JOIN public.share_configs s ON s.id=p.share_id JOIN public.share_grants g ON g.share_id=s.id
         CROSS JOIN public.documents d
         JOIN public.documents other ON other.id='00000000-0000-0000-0000-000000000022'
         JOIN public.share_configs other_policy ON other_policy.id=other.share_id
         JOIN public.document_revisions doc_revision ON doc_revision.id=r.id
         JOIN public.document_revisions other_revision ON other_revision.document_id=other.id
         WHERE p.id=17 AND d.id='00000000-0000-0000-0000-000000000020'",
    ).bind(BPMN).bind(&original).bind(CURRENT).bind(OWNED_FILE).bind(OTHER_FILE).fetch_one(&mut conn)).unwrap());
    assert_eq!(std::fs::read_to_string(current_file).unwrap(), BPMN);
    assert_eq!(std::fs::read_to_string(history_file).unwrap(), original);
    assert_eq!(std::fs::read_to_string(owned_path).unwrap(), original);
    assert_eq!(std::fs::read_to_string(other_path).unwrap(), other_bytes);
    let migrated = runtime.block_on(snapshot(&mut conn));
    assert_eq!(transfer(&frame["database"]).unwrap(), json!({"transferred":true}));
    assert_eq!(runtime.block_on(snapshot(&mut conn)), migrated);

    // The old Document writer used a declaration on every typed activity.
    // Compile its selections, but keep the precise old XML at both revisions.
    let typed_previous = TYPED_BPMN.replace("Current typed review", "Previous typed review");
    runtime.block_on(async {
        raw_sql("
            INSERT INTO public.share_configs(id,resource_kind,global_access,group_access)
              VALUES('00000000-0000-0000-0000-000000000033','document',0,2),
                    ('00000000-0000-0000-0000-000000000034','process',0,0);
            INSERT INTO public.share_grants(id,share_id,user_id,can_write)
              VALUES('00000000-0000-0000-0000-000000000035',
                 '00000000-0000-0000-0000-000000000033',12,false)"
        ).execute(&mut conn).await.unwrap();
        query("
            INSERT INTO public.documents
                (id,title,provider_code,resource_id,document_format,media_type,revision,lock_version,content,
                 size_bytes,content_hash,owner_user_id,share_id,share_kind)
            VALUES('00000000-0000-0000-0000-000000000031','Original typed profile','native',
                'cf000000-0000-0000-0000-000000000001','process','application/bpmn+xml',2,7,$1,
                octet_length($1::text),encode(sha256(convert_to($1,'UTF8')),'hex'),11,
                '00000000-0000-0000-0000-000000000033','document')
        ").bind(TYPED_BPMN).execute(&mut conn).await.unwrap();
        query("
            INSERT INTO public.document_revisions
                (id,document_id,revision,provider_code,resource_id,content_hash,content_type,media_type,title,content)
            VALUES('00000000-0000-0000-0000-000000000032','00000000-0000-0000-0000-000000000031',1,'native',
                'cf000000-0000-0000-0000-000000000002',encode(sha256(convert_to($1,'UTF8')),'hex'),
                'text','application/bpmn+xml','Earlier typed profile',$1)
        ").bind(&typed_previous).execute(&mut conn).await.unwrap();
        query("
            INSERT INTO public.process_definitions (id,service_id,engine_process_id,code,label,document_id,share_id,share_kind)
            VALUES(18,13,'typed_fixture','typed-fixture','Unmigrated','00000000-0000-0000-0000-000000000031',
                   '00000000-0000-0000-0000-000000000034','process')
        ").execute(&mut conn).await.unwrap();
    });
    assert_eq!(transfer(&frame["database"]).unwrap(), json!({"transferred":true}));
    assert!(runtime.block_on(query_scalar::<_, bool>("SELECT
        p.document_id IS NULL AND p.bpmn_xml=$1 AND p.owner_user_id=11 AND p.revision=2 AND p.lock_version=7
        AND revision.bpmn_xml=$2 AND revision.revision=1 AND revision.id='00000000-0000-0000-0000-000000000032'
        AND policy.global_access=0 AND policy.group_access=2 AND grant_row.user_id=12 AND NOT grant_row.can_write
        FROM public.process_definitions p JOIN public.process_definition_revisions revision ON revision.process_id=p.id
        JOIN public.share_configs policy ON policy.id=p.share_id
        JOIN public.share_grants grant_row ON grant_row.share_id=policy.id WHERE p.id=18",
    ).bind(TYPED_BPMN).bind(&typed_previous).fetch_one(&mut conn)).unwrap());
    let typed = runtime.block_on(snapshot(&mut conn));
    assert_eq!(transfer(&frame["database"]).unwrap(), json!({"transferred":true}));
    assert_eq!(runtime.block_on(snapshot(&mut conn)), typed);
}
