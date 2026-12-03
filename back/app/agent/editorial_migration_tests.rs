use super::{KEY, register};
use galaris_database::{PgConnection, Settings, query_scalar, raw_sql};
use galaris_dbadmin::native_action::{Catalogue, run_command};
use serde_json::{Value, json};

const DATABASE: &str = "dbadmin_agent_editorial_probe";
const SEED: &str = "
    ALTER TABLE public.agents
      ADD COLUMN profile_media_type varchar(40) DEFAULT 'text/markdown',
      ADD COLUMN profile_legacy_source jsonb;
    INSERT INTO public.users (id,email,hashed_password,is_active)
      VALUES(91,'synthetic-agent-editorial@example.invalid','not-a-password-hash',true);
    INSERT INTO public.titles (id,label,gender) VALUES(92,'Synthetic archival role','N');
    INSERT INTO public.agents (id,user_id,title_id,first_name,last_name,code,personality,job_description,
        profile_media_type,profile_legacy_source,updated_by,updated_at,deleted_by,deleted_at)
    VALUES(93,91,92,'Synthetic','Archived','synthetic-archived-profile',
      '# Preserved personality','[History](https://:@example.test/)','text/markdown',
      '{\"witness\":\"Original profile\"}',91,'2024-01-03T08:30:00Z',91,'2024-01-04T08:30:00Z'),
      (94,91,92,'Synthetic','Current','synthetic-current-profile',
      '![image](https://example.test/fixture.png)',NULL,'text/markdown',NULL,NULL,NULL,NULL,NULL)";

fn action(catalogue: &Catalogue, database: &Value, initial: bool) -> Value {
    let delta = if initial { json!({"removed_columns":["agents.profile_media_type"]}) } else { json!({}) };
    let request = json!({"database":database,"key":KEY,"phase":"after_expand","delta":delta});
    let mut output = Vec::new();
    run_command(catalogue, &mut format!("{request}\n").as_bytes(), &mut output).unwrap();
    serde_json::from_slice(&output).unwrap()
}

async fn flag(conn: &mut PgConnection, sql: &str) -> bool {
    query_scalar(sql).fetch_one(conn).await.unwrap()
}

#[test]
#[ignore = "requires an empty dbadmin_agent_editorial_probe database and real Atlas"]
fn real_atlas_agent_editorial_protects_the_whole_profile_batch_and_replays() {
    let password = std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password");
    let frame = json!({
        "database":{"host":"127.0.0.1","port":5432,"database":DATABASE,"user":"testuser","password":password,
            "statement_timeout_ms":60000,"lock_timeout_ms":10000},
        "lock_timeout_ms":10000,"command_timeout_ms":60000,
    });
    let settings = Settings::new("127.0.0.1".into(), 5432, DATABASE.into(), "testuser".into(), password, 60_000, 10_000);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut conn = runtime.block_on(settings.connect_for_write("galaris-agent-editorial-probe")).unwrap();
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT NOT EXISTS(SELECT 1 FROM pg_catalog.pg_tables WHERE schemaname='public')")));
    let mut schema = Vec::new();
    galaris_dbadmin::fresh_schema::run(&mut format!("{frame}\n").as_bytes(), &mut schema).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&schema).unwrap(), json!({"schema":"initialized"}));
    runtime.block_on(raw_sql(SEED).execute(&mut conn)).unwrap();
    let mut catalogue = Catalogue::default();
    register(&mut catalogue).unwrap();
    let rows = "SELECT string_agg(xmin::text,',' ORDER BY id) FROM public.agents";
    let before: String = runtime.block_on(query_scalar(rows).fetch_one(&mut conn)).unwrap();
    let failed = action(&catalogue, &frame["database"], true);
    assert_eq!(failed["status"], "failed");
    assert!(failed["message"].as_str().unwrap().contains("original fields retained for review"));
    assert_eq!(runtime.block_on(query_scalar::<_, String>(rows).fetch_one(&mut conn)).unwrap(), before);
    runtime.block_on(raw_sql("UPDATE public.agents SET personality='Reviewed personality' WHERE id=94")
        .execute(&mut conn)).unwrap();
    assert_eq!(action(&catalogue, &frame["database"], false)["status"], "applied");
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT (SELECT personality='<h1>Preserved personality</h1>'
                  AND job_description='<p><a href=\"https://:@example.test/\">History</a></p>'
                  AND profile_media_type='text/html' AND profile_legacy_source->>'witness'='Original profile'
                  AND updated_by=91 AND deleted_by=91 AND updated_at='2024-01-03T08:30:00Z'
                  AND deleted_at='2024-01-04T08:30:00Z' FROM public.agents WHERE id=93)
            AND (SELECT personality='<p>Reviewed personality</p>' AND job_description IS NULL
                  AND profile_media_type='text/html' FROM public.agents WHERE id=94)")));
    let after: String = runtime.block_on(query_scalar(rows).fetch_one(&mut conn)).unwrap();
    assert_eq!(action(&catalogue, &frame["database"], false)["status"], "skipped");
    assert_eq!(runtime.block_on(query_scalar::<_, String>(rows).fetch_one(&mut conn)).unwrap(), after);
}
