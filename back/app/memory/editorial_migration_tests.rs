use galaris_database::{PgConnection, Settings, query_scalar, raw_sql};
use galaris_dbadmin::native_action::{Catalogue, run_command};
use serde_json::{Value, json};

const DATABASE: &str = "dbadmin_editorial_probe";
const DISK_ID: &str = "c1000000-0000-0000-0000-000000000001";
const SOURCE: &str = "# Évidence\n\nUne source **originale** et [ancienne](document://folders/).";
const SEED: &str = "
    INSERT INTO public.users (id,email,hashed_password,is_active)
      VALUES(11,'synthetic-editorial@example.invalid','not-a-password-hash',true);
    INSERT INTO public.titles (id,label,gender) VALUES(12,'Fixture','N');
    INSERT INTO public.agents (id,user_id,title_id,first_name,last_name,code)
      VALUES(13,11,12,'Synthetic','Editorial','editorial-fixture');
    INSERT INTO public.share_configs(id,resource_kind,global_access,group_access)
      VALUES('00000000-0000-0000-0000-000000000011','document',1,2);
    INSERT INTO public.share_grants(id,share_id,user_id,can_write)
      VALUES('00000000-0000-0000-0000-000000000012','00000000-0000-0000-0000-000000000011',11,true);
    INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content,content_hash,node_kind)
      VALUES
      ('00000000-0000-0000-0000-000000000002',13,'','','','document'),
      ('00000000-0000-0000-0000-000000000003',13,'c1000000-0000-0000-0000-000000000003',
        '![Remote](https://example.invalid/fixture.png)',
        encode(sha256(convert_to('![Remote](https://example.invalid/fixture.png)','UTF8')),'hex'),'memory');
    INSERT INTO public.documents(id,title,owner_agent_id,resource_id,provider_code,content,content_hash,
          media_type,share_id,share_kind,metadata)
      VALUES('00000000-0000-0000-0000-000000000002','Independent document',13,
        'c1000000-0000-0000-0000-000000000002','native','# Proven source',
        encode(sha256(convert_to('# Proven source','UTF8')),'hex'),
        'text/markdown','00000000-0000-0000-0000-000000000011','document','{\"keep\":true}');
    CREATE FUNCTION public.synthetic_block_editorial_revision() RETURNS trigger LANGUAGE plpgsql AS $$
    BEGIN
      IF NEW.revision=2 THEN RAISE SQLSTATE 'P7824' USING MESSAGE='synthetic confidential witness'; END IF;
      RETURN NEW;
    END $$;
    CREATE TRIGGER synthetic_editorial_failure BEFORE INSERT ON public.document_revisions
      FOR EACH ROW EXECUTE FUNCTION public.synthetic_block_editorial_revision()";

fn action(catalogue: &Catalogue, database: &Value, trigger: bool) -> Value {
    let delta = if trigger { json!({"added_columns":["memory_items.content_profile_version"]}) } else { json!({}) };
    let frame = json!({"database":database, "key":super::KEY, "phase":"after_expand", "delta":delta});
    let mut output = Vec::new();
    run_command(catalogue, &mut format!("{frame}\n").as_bytes(), &mut output).unwrap();
    serde_json::from_slice(&output).unwrap()
}

async fn flag(conn: &mut PgConnection, sql: &str) -> bool {
    query_scalar(sql).fetch_one(conn).await.unwrap()
}

#[test]
#[ignore = "requires an empty dbadmin_editorial_probe database and the real Atlas executable"]
fn real_atlas_editorial_conversion_retains_sources_and_retries_the_open_receipt() {
    use galaris_database::query;
    use sha2::{Digest, Sha256};

    let password = std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password");
    let frame = json!({
        "database":{"host":"127.0.0.1","port":5432,"database":DATABASE,"user":"testuser","password":password,
            "statement_timeout_ms":60000,"lock_timeout_ms":10000},
        "lock_timeout_ms":10000,"command_timeout_ms":60000,
    });
    let settings = Settings::new("127.0.0.1".into(), 5432, DATABASE.into(), "testuser".into(), password, 60_000, 10_000);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut conn = runtime.block_on(settings.connect_for_write("galaris-editorial-probe")).unwrap();
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT NOT EXISTS(SELECT 1 FROM pg_catalog.pg_tables WHERE schemaname='public')")));
    let mut output = Vec::new();
    galaris_dbadmin::fresh_schema::run(&mut format!("{frame}\n").as_bytes(), &mut output).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&output).unwrap(), json!({"schema":"initialized"}));
    let mut catalogue = Catalogue::default();
    crate::dbadmin::register(&mut catalogue).unwrap();
    let disk = format!("/data/memory/c1/{DISK_ID}");
    std::fs::create_dir_all("/data/memory/c1").unwrap();
    std::fs::write(&disk, SOURCE).unwrap();
    runtime.block_on(async {
        let digest = format!("{:x}", Sha256::digest(SOURCE.as_bytes()));
        raw_sql(SEED).execute(&mut conn).await.unwrap();
        query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash)
               VALUES('00000000-0000-0000-0000-000000000001',13,$1,$2)")
            .bind(DISK_ID).bind(&digest).execute(&mut conn).await.unwrap();
        query("INSERT INTO public.memory_revisions(id,item_id,revision,provider_code,resource_id,content_hash,content_type,media_type,title)
               VALUES('00000000-0000-0000-0000-000000000021','00000000-0000-0000-0000-000000000001',
                      1,'native',$1,$2,'text','text/markdown','Private input')")
            .bind(DISK_ID).bind(&digest)
            .execute(&mut conn).await.unwrap();
    });
    let failed = action(&catalogue, &frame["database"], true);
    assert_eq!(failed["status"], "failed", "{failed}");
    assert!(failed["message"].as_str().unwrap().contains("SQLSTATE P7824"));
    assert!(!failed.to_string().contains("synthetic confidential witness"));
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT (SELECT count(*) FROM public.memory_revisions)=1
           AND NOT EXISTS(SELECT 1 FROM public.document_revisions)
           AND NOT EXISTS(SELECT 1 FROM public.memory_items WHERE revision<>1)")));
    runtime.block_on(raw_sql("DROP TRIGGER synthetic_editorial_failure ON public.document_revisions")
        .execute(&mut conn)).unwrap();
    let deferred = action(&catalogue, &frame["database"], false);
    assert_eq!(deferred["status"], "deferred", "{deferred}");
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT (SELECT revision=2 AND content_profile_version=1 AND content LIKE '%<strong>originale</strong>%'
                 AND metadata->'html_conversion_warnings' IS NOT NULL AND owner_agent_id=13
                 AND resource_id<>'c1000000-0000-0000-0000-000000000001' FROM public.memory_items
                 WHERE id='00000000-0000-0000-0000-000000000001')
           AND (SELECT media_type='text/markdown' AND resource_id='c1000000-0000-0000-0000-000000000001'
                FROM public.memory_revisions WHERE id='00000000-0000-0000-0000-000000000021')
           AND (SELECT revision=2 AND content='<h1>Proven source</h1>' AND metadata->>'keep'='true'
                AND owner_agent_id=13 AND share_id='00000000-0000-0000-0000-000000000011' FROM public.documents)
           AND (SELECT count(*) FROM public.document_revisions)=2
           AND (SELECT content='# Proven source' AND media_type='text/markdown' FROM public.document_revisions WHERE revision=1)
           AND (SELECT global_access=1 AND group_access=2 FROM public.share_configs)
           AND (SELECT user_id=11 AND can_write FROM public.share_grants)
           AND (SELECT revision=1 AND content='' AND resource_id='' FROM public.memory_items
                WHERE id='00000000-0000-0000-0000-000000000002')
           AND (SELECT revision=1 AND content_profile_version IS NULL FROM public.memory_items
                WHERE id='00000000-0000-0000-0000-000000000003')")));
    assert_eq!(std::fs::read_to_string(&disk).unwrap(), SOURCE);
    runtime.block_on(raw_sql("UPDATE public.memory_items SET content='Repaired editorial source',
        content_hash=encode(sha256(convert_to('Repaired editorial source','UTF8')),'hex'),media_type='text/plain'
        WHERE id='00000000-0000-0000-0000-000000000003'").execute(&mut conn)).unwrap();
    assert_eq!(action(&catalogue, &frame["database"], false)["status"], "applied");
    let snapshot = "SELECT (SELECT string_agg(xmin::text,',' ORDER BY id) FROM public.memory_items)
        || (SELECT string_agg(xmin::text,',' ORDER BY id) FROM public.documents)
        || (SELECT string_agg(xmin::text,',' ORDER BY id) FROM public.memory_revisions)
        || (SELECT string_agg(xmin::text,',' ORDER BY id) FROM public.document_revisions)
        || (SELECT xmin::text FROM public.dbadmin_actions WHERE key='app.memory.editorial_html')";
    let before: String = runtime.block_on(query_scalar(snapshot).fetch_one(&mut conn)).unwrap();
    assert_eq!(action(&catalogue, &frame["database"], false)["status"], "skipped");
    assert_eq!(runtime.block_on(query_scalar::<_, String>(snapshot).fetch_one(&mut conn)).unwrap(), before);
}
