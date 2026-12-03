use std::path::Path;

use galaris_database::{PgConnection, query, query_scalar, raw_sql};
use serde_json::Value;

use super::*;

const DATABASE: &str = "dbadmin_semantic_probe";
const MODEL: &str = r#"{"base_url":"https://vector.invalid/v1","contract":1,"model_code":"m\u00f2d\u00e8le","model_name":"Vector \ud83d\ude80","provider_id":17,"provider_type":"openai_compatible"}"#;
const INITIAL: &str = "
    INSERT INTO public.users (id,email,hashed_password,is_active)
      VALUES(11,'synthetic-vector@example.invalid','not-a-password-hash',true);
    INSERT INTO public.titles (id,label,gender) VALUES(12,'Fixture','N');
    INSERT INTO public.agents (id,user_id,title_id,first_name,last_name,code)
      VALUES(13,11,12,'Synthetic','Index','index-fixture');
    INSERT INTO public.llm_providers(id,name,catalog_code,base_url,api_key,is_active)
      VALUES(17,'Synthetic Embeddings','mammouth','https://vector.invalid///','synthetic-unused-key',false);
    INSERT INTO public.llms(id,llm_provider_id,code,llm_name,label,primary_capability)
      VALUES(19,17,'mòdèle','Vector 🚀','Synthetic vector','embedding');
    INSERT INTO public.llm_profiles(id,code,label,created_at,updated_at,vector_llm_id)
      VALUES(21,'synthetic','Synthetic',now(),now(),19);
    INSERT INTO public.params(name,value) VALUES ('llm_profile_id','٢_١');
    INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,node_kind)
      SELECT lpad(to_hex(n),32,'0')::uuid,13,'synthetic', 'Current item ' || n,'source',
             CASE WHEN n IN (252,253) THEN 'document' ELSE 'memory' END
      FROM generate_series(1,254) n;
    UPDATE public.memory_items SET deleted_at=now() WHERE id=lpad(to_hex(254),32,'0')::uuid;
    UPDATE public.memory_items SET keywords='[\" élan \"]'::jsonb WHERE id=lpad(to_hex(252),32,'0')::uuid;
    INSERT INTO public.share_configs(id,resource_kind)
      SELECT lpad(to_hex(n + 1000),32,'0')::uuid,'document' FROM generate_series(252,253) n;
    INSERT INTO public.documents(id,title,provider_code,resource_id,content_hash,owner_agent_id,
                                document_format,media_type,summary_content_hash,keywords,share_id,share_kind)
      SELECT lpad(to_hex(n),32,'0')::uuid,'Titre du document','native','synthetic-document','doc-digest',13,
             CASE WHEN n=252 THEN 'text' ELSE 'data' END,CASE WHEN n=252 THEN 'text/html' ELSE 'application/json' END,
             'summary-digest','[\"document-owned keyword\"]'::jsonb,lpad(to_hex(n + 1000),32,'0')::uuid,'document'
      FROM generate_series(252,253) n";

async fn count(conn: &mut PgConnection, sql: &str) -> i64 {
    query_scalar(sql).fetch_one(conn).await.unwrap()
}

async fn execute(catalogue: &Catalogue, database: &Settings) -> Result<(), String> {
    catalogue.execute(KEY, ReconcileContext {
        database, file_root: Path::new("/data/files"), report: &mut |_| Ok(()),
    }).await.map(|_| ())
}

#[test]
#[ignore = "requires an empty dbadmin_semantic_probe PostgreSQL database and the real Atlas executable"]
fn real_atlas_semantic_reconciliation_is_bounded_and_replayable() {
    let password = std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password");
    let frame = json!({
        "database":{"host":"127.0.0.1","port":5432,"database":DATABASE,"user":"testuser","password":password,
            "statement_timeout_ms":60000,"lock_timeout_ms":10000},
        "lock_timeout_ms":10000,"command_timeout_ms":60000,
    });
    let database = Settings::new("127.0.0.1".into(), 5432, DATABASE.into(), "testuser".into(), password, 60_000, 10_000);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let mut conn = database.connect_read_only("galaris-semantic-probe").await.unwrap();
        assert_eq!(count(&mut conn, "SELECT count(*) FROM pg_catalog.pg_tables WHERE schemaname='public'").await, 0,
            "the semantic qualification database must be empty");
    });
    let mut result = Vec::new();
    galaris_dbadmin::fresh_schema::run(&mut format!("{frame}\n").as_bytes(), &mut result).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&result).unwrap(), json!({"schema":"initialized"}));
    runtime.block_on(probe(database));
}

async fn probe(database: Settings) {
    let mut conn = database.connect_for_write("galaris-semantic-probe").await.unwrap();
    let mut catalogue = Catalogue::default();
    super::register(&mut catalogue).unwrap();
    raw_sql(INITIAL).execute(&mut conn).await.unwrap();
    execute(&catalogue, &database).await.unwrap();
    assert_eq!(count(&mut conn, "SELECT count(*) FROM public.memory_items WHERE semantic_fingerprint<>''").await, 0);
    raw_sql("UPDATE public.llm_providers SET is_active=true;
        CREATE FUNCTION public.synthetic_fail_semantic_page() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
          IF NEW.payload->>'item_id'='00000000-0000-0000-0000-0000000000fb' THEN
            RAISE SQLSTATE 'P7601' USING MESSAGE='synthetic confidential witness';
          END IF;
          RETURN NEW;
        END $$;
        CREATE TRIGGER synthetic_semantic_failure BEFORE INSERT ON public.memory_automation_jobs
        FOR EACH ROW EXECUTE FUNCTION public.synthetic_fail_semantic_page()")
        .execute(&mut conn).await.unwrap();
    let failure = execute(&catalogue, &database).await.unwrap_err();
    assert!(failure.contains("queue the missing Memory semantic projections: SQLSTATE P7601"), "{failure}");
    assert!(!failure.contains("confidential witness"));
    assert_eq!(count(&mut conn, "SELECT count(*) FROM public.memory_items WHERE semantic_fingerprint<>''").await, 250);
    assert_eq!(count(&mut conn, "SELECT count(*) FROM public.memory_automation_jobs").await, 250);
    raw_sql("DROP TRIGGER synthetic_semantic_failure ON public.memory_automation_jobs;
        DROP FUNCTION public.synthetic_fail_semantic_page()").execute(&mut conn).await.unwrap();
    execute(&catalogue, &database).await.unwrap();
    assert_eq!(count(&mut conn, "SELECT count(*) FROM public.memory_automation_jobs").await, 252);
    let expected_key = sha(MODEL);
    let model: String = query_scalar("SELECT DISTINCT payload->>'model_key' FROM public.memory_automation_jobs")
        .fetch_one(&mut conn).await.unwrap();
    assert_eq!(model, expected_key);
    let projected: String = query_scalar("SELECT semantic_fingerprint FROM public.memory_items WHERE id=lpad(to_hex(252),32,'0')::uuid")
        .fetch_one(&mut conn).await.unwrap();
    assert_eq!(projected, sha(r#"{"content_hash":"doc-digest","content_type":"text","keywords":["élan"],"media_type":"text/html","summary_hash":"summary-digest","title":"Titre du document","version":6}"#));

    raw_sql("INSERT INTO public.memory_embedding_manifests
        (item_id,source_fingerprint,model_key,index_version,dimensions,chunk_count,source_word_count,indexed_word_count)
      SELECT m.id,m.semantic_fingerprint,j.payload->>'model_key',6,2,1,1,1
      FROM public.memory_items m JOIN public.memory_automation_jobs j ON j.payload->>'item_id'=m.id::text
      WHERE m.id IN ('00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000002',
                     '00000000-0000-0000-0000-000000000003');
      INSERT INTO public.memory_embedding_chunks
        (item_id,source_fingerprint,model_key,model_code,dimensions,chunk_index,text,embedding)
      SELECT item_id,source_fingerprint,model_key,'fixture',2,0,'synthetic',
             CASE WHEN item_id='00000000-0000-0000-0000-000000000001' THEN '[1,0]' ELSE '[0,0]' END::public.vector
      FROM public.memory_embedding_manifests WHERE item_id<>'00000000-0000-0000-0000-000000000003';
      UPDATE public.memory_automation_jobs SET attempts=4, status=CASE right(payload->>'item_id',1)
          WHEN '4' THEN 'running' WHEN '5' THEN 'error' ELSE 'success' END
      WHERE payload->>'item_id' BETWEEN '00000000-0000-0000-0000-000000000001' AND '00000000-0000-0000-0000-000000000005'")
        .execute(&mut conn).await.unwrap();
    execute(&catalogue, &database).await.unwrap();
    let statuses: Vec<String> = query_scalar(
        "SELECT status || ':' || attempts::text FROM public.memory_automation_jobs
         WHERE payload->>'item_id' BETWEEN '00000000-0000-0000-0000-000000000001' AND '00000000-0000-0000-0000-000000000005'
         ORDER BY payload->>'item_id'",
    ).fetch_all(&mut conn).await.unwrap();
    assert_eq!(statuses, ["success:4", "pending:0", "pending:0", "running:4", "error:4"]);
    let stable = || async {
        let mut read = database.connect_read_only("galaris-semantic-observer").await.unwrap();
        query_scalar::<_, String>(
            "SELECT (SELECT string_agg(id::text || ':' || xmin::text, ';' ORDER BY id) FROM public.memory_items)
                    || (SELECT string_agg(id::text || ':' || xmin::text, ';' ORDER BY id) FROM public.memory_automation_jobs)",
        ).fetch_one(&mut read).await.unwrap()
    };
    let before = stable().await;
    query("UPDATE public.llm_providers SET api_key='synthetic-replacement-unused-key' WHERE id=17")
        .execute(&mut conn).await.unwrap();
    execute(&catalogue, &database).await.unwrap();
    assert_eq!(stable().await, before, "credential rotation alone must not replace index identities or jobs");
}
