use super::{KEY, register};
use galaris_database::{PgConnection, Settings, query_scalar, raw_sql};
use galaris_dbadmin::native_action::{Catalogue, run_command};
use serde_json::{Value, json};

const DATABASE: &str = "dbadmin_task_editorial_probe";
const SEED: &str = "
    INSERT INTO public.tasks(id, label, objective, objective_media_type, deleted_at, revision, ai, cost)
    VALUES('60000000-0000-0000-0000-000000000001','Archived objective',
            '[Legacy](https://:@example.test/)','text/markdown','2024-01-03T08:30:00Z',4,false,0),
          ('60000000-0000-0000-0000-000000000002','Requires review',
            '![image](https://example.test/fixture.png)','text/markdown',NULL,2,false,0),
          ('60000000-0000-0000-0000-000000000003','Current objective',
            '<p>Already HTML</p>','text/html',NULL,1,false,0);
    CREATE FUNCTION public.reject_synthetic_objective() RETURNS trigger LANGUAGE plpgsql
      AS $$ BEGIN RAISE SQLSTATE 'P7826' USING MESSAGE='synthetic confidential witness'; END; $$;
    CREATE TRIGGER reject_synthetic_objective BEFORE UPDATE ON public.tasks
      FOR EACH ROW EXECUTE FUNCTION public.reject_synthetic_objective()";

fn action(catalogue: &Catalogue, database: &Value, initial: bool) -> Value {
    let delta = if initial { json!({"added_columns":["tasks.objective_media_type"]}) } else { json!({}) };
    let request = json!({"database":database,"key":KEY,"phase":"after_expand","delta":delta});
    let mut output = Vec::new();
    run_command(catalogue, &mut format!("{request}\n").as_bytes(), &mut output).unwrap();
    serde_json::from_slice(&output).unwrap()
}

async fn flag(conn: &mut PgConnection, sql: &str) -> bool {
    query_scalar(sql).fetch_one(conn).await.unwrap()
}

#[test]
#[ignore = "requires an empty dbadmin_task_editorial_probe database and real Atlas"]
fn real_atlas_task_editorial_keeps_archived_objectives_and_resumes_the_receipt() {
    let password = std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password");
    let frame = json!({
        "database":{"host":"127.0.0.1","port":5432,"database":DATABASE,"user":"testuser","password":password,
            "statement_timeout_ms":60000,"lock_timeout_ms":10000},
        "lock_timeout_ms":10000,"command_timeout_ms":60000,
    });
    let settings = Settings::new("127.0.0.1".into(), 5432, DATABASE.into(), "testuser".into(), password, 60_000, 10_000);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut conn = runtime.block_on(settings.connect_for_write("galaris-task-editorial-probe")).unwrap();
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT NOT EXISTS(SELECT 1 FROM pg_catalog.pg_tables WHERE schemaname='public')")));
    let mut schema = Vec::new();
    galaris_dbadmin::fresh_schema::run(&mut format!("{frame}\n").as_bytes(), &mut schema).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&schema).unwrap(), json!({"schema":"initialized"}));
    runtime.block_on(raw_sql(SEED).execute(&mut conn)).unwrap();
    let mut catalogue = Catalogue::default();
    register(&mut catalogue).unwrap();
    let failed = action(&catalogue, &frame["database"], true);
    assert_eq!(failed["status"], "failed");
    assert!(failed["message"].as_str().unwrap().contains("SQLSTATE P7826"));
    assert!(!failed.to_string().contains("synthetic confidential witness"));
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT count(*)=3 AND bool_and(objective_legacy_source IS NULL) FROM public.tasks")));
    runtime.block_on(raw_sql("DROP TRIGGER reject_synthetic_objective ON public.tasks").execute(&mut conn)).unwrap();
    assert_eq!(action(&catalogue, &frame["database"], false)["status"], "deferred");
    assert!(runtime.block_on(flag(&mut conn,
        "SELECT (SELECT objective='<p><a href=\"https://:@example.test/\">Legacy</a></p>'
                  AND objective_legacy_source='[Legacy](https://:@example.test/)' AND objective_media_type='text/html'
                  AND deleted_at='2024-01-03T08:30:00Z' AND revision=4 FROM public.tasks WHERE label='Archived objective')
            AND (SELECT objective='![image](https://example.test/fixture.png)' AND objective_legacy_source IS NULL
                  AND objective_media_type='text/markdown' AND revision=2 FROM public.tasks WHERE label='Requires review')
            AND (SELECT objective='<p>Already HTML</p>' AND objective_legacy_source IS NULL
                  FROM public.tasks WHERE label='Current objective')")));
    runtime.block_on(raw_sql("UPDATE public.tasks SET objective='Reviewed objective', objective_media_type='text/plain'
        WHERE label='Requires review'").execute(&mut conn)).unwrap();
    assert_eq!(action(&catalogue, &frame["database"], false)["status"], "applied");
    let rows = "SELECT string_agg(xmin::text,',' ORDER BY id) FROM public.tasks";
    let version = "SELECT xmin::text FROM public.dbadmin_actions WHERE key='app.task.editorial_html'";
    let before: String = runtime.block_on(query_scalar(rows).fetch_one(&mut conn)).unwrap();
    let receipt: String = runtime.block_on(query_scalar(version).fetch_one(&mut conn)).unwrap();
    assert_eq!(action(&catalogue, &frame["database"], false)["status"], "skipped");
    assert_eq!(runtime.block_on(query_scalar::<_, String>(rows).fetch_one(&mut conn)).unwrap(), before);
    assert_eq!(runtime.block_on(query_scalar::<_, String>(version).fetch_one(&mut conn)).unwrap(), receipt);
}
