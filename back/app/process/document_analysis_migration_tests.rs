use super::*;
use galaris_database::{PgConnection, raw_sql};
use serde_json::Value;
use std::path::Path;

const DATABASE: &str = "dbadmin_process_analysis_probe";
const SEED: &str = r#"
    INSERT INTO public.users (id,email,hashed_password,is_active)
      VALUES(11,'fixture-analysis@example.invalid','not-a-password-hash',true);
    INSERT INTO public.titles (id,label,gender) VALUES(12,'Fixture','N');
    INSERT INTO public.agents (id,user_id,title_id,first_name,last_name,code)
      VALUES(13,11,12,'Synthetic','Analysis','analysis-fixture');
    INSERT INTO public.services(id,code,label,description,connection_schema)
      VALUES(14,'galaris','Synthetic fixture','Synthetic fixture','{}');
    INSERT INTO public.share_configs(id,resource_kind) VALUES('00000000-0000-0000-0000-000000000015','process');
    INSERT INTO public.process_definitions(id,service_id,engine_process_id,label,share_id,share_kind)
      VALUES(16,14,'galaris:13:document_analysis','Synthetic legacy analysis','00000000-0000-0000-0000-000000000015','process');
    INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,
          idempotency_key,status,input,launch_snapshot,engine_metadata,output)
      VALUES('00000000-0000-0000-0000-000000000017',16,13,'galaris','correlation-synthetic','synthetic-unused',
        'preserved-key','running','{"uri":"document://synthetic","question":"Preserve"}','{"frozen":true}',
        '{"pending_inference":"00000000-0000-0000-0000-000000000019"}','{"partial":true}');
    INSERT INTO public.llm_inferences(id,request,authority,status,generation,revision,event_sequence,created_at)
      VALUES('00000000-0000-0000-0000-000000000018',
        '{"process_run_id":"00000000-0000-0000-0000-000000000017","purpose":"legacy","frozen":true}',
        '{"requester_user_id":11}','completed',1,5,4,'2025-01-01T00:00:00Z'),
        ('00000000-0000-0000-0000-000000000019',
        '{"process_run_id":"00000000-0000-0000-0000-000000000017","purpose":"legacy","frozen":true}',
        '{"source_kind":"task","source_id":"original"}','completed',1,8,7,'2025-02-01T00:00:00Z');
    INSERT INTO public.llm_inference_attempts(id,inference_id,number,status,result,final_sequence)
      VALUES('00000000-0000-0000-0000-000000000020','00000000-0000-0000-0000-000000000019',1,
        'completed','{"text":"Synthetic paid result"}',7);
    INSERT INTO public.llm_calls(id,inference_attempt_id,process_run_id,purpose,provider_name,
        requested_model,effective_model,status,stream,request_messages,prompt,system_prompt,response_text,
        reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,
        reasoning_tokens,cost,inference_cost,started_at,duration,created_at,updated_at)
      VALUES('00000000-0000-0000-0000-000000000021','00000000-0000-0000-0000-000000000020',
        '00000000-0000-0000-0000-000000000017','legacy','Synthetic provider','fixture','fixture','success',false,
        '[]','','','Synthetic paid result','','[]','{"record":"paid"}',50,31,81,0,0,0,0.25,0.375,now(),1,now(),now());
    CREATE FUNCTION public.reject_synthetic_analysis_move() RETURNS trigger LANGUAGE plpgsql
      AS $$ BEGIN RAISE SQLSTATE 'P7825' USING MESSAGE='synthetic confidential witness'; END; $$;
    CREATE TRIGGER reject_synthetic_analysis_move BEFORE DELETE ON public.process_definitions
      FOR EACH ROW EXECUTE FUNCTION public.reject_synthetic_analysis_move()"#;
const SNAPSHOT: &str = "
    SELECT string_agg(row_type || ':' || id || ':' || version, ';' ORDER BY row_type, id)
      FROM (
        SELECT 'definition' AS row_type,id::text,xmin::text AS version FROM public.process_definitions
        UNION ALL SELECT 'run',id::text,xmin::text FROM public.process_runs
        UNION ALL SELECT 'analysis',id::text,xmin::text FROM public.llm_document_analyses
        UNION ALL SELECT 'inference',id::text,xmin::text FROM public.llm_inferences
        UNION ALL SELECT 'attempt',id::text,xmin::text FROM public.llm_inference_attempts
        UNION ALL SELECT 'call',id::text,xmin::text FROM public.llm_calls
      ) evidence";

async fn snapshot(conn: &mut PgConnection) -> String {
    query_scalar(SNAPSHOT).fetch_one(conn).await.unwrap()
}

#[test]
#[ignore = "requires an empty dbadmin_process_analysis_probe database and real Atlas"]
fn real_atlas_process_analysis_preserves_frozen_authority_and_paid_receipts() {
    let password = std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password");
    let frame = json!({
        "database":{"host":"127.0.0.1","port":5432,"database":DATABASE,"user":"testuser","password":password,
            "statement_timeout_ms":60000,"lock_timeout_ms":10000},
        "lock_timeout_ms":10000,"command_timeout_ms":60000,
    });
    let database = Settings::new("127.0.0.1".into(), 5432, DATABASE.into(), "testuser".into(), password, 60_000, 10_000);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut conn = runtime.block_on(database.connect_for_write("galaris-process-analysis-probe")).unwrap();
    assert!(runtime.block_on(query_scalar::<_, bool>(
        "SELECT NOT EXISTS(SELECT 1 FROM pg_catalog.pg_tables WHERE schemaname='public')").fetch_one(&mut conn)).unwrap());
    let mut schema = Vec::new();
    galaris_dbadmin::fresh_schema::run(&mut format!("{frame}\n").as_bytes(), &mut schema).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&schema).unwrap(), json!({"schema":"initialized"}));
    runtime.block_on(async {
        raw_sql(SEED).execute(&mut conn).await.unwrap();
        let mut catalogue = Catalogue::default();
        register(&mut catalogue).unwrap();
        let reconcile = || async {
            catalogue.execute(KEY, ReconcileContext { database: &database, file_root: Path::new("/data/files"),
                report: &mut |_| Ok(()) }).await.map(|_| ())
        };
        let before = snapshot(&mut conn).await;
        let error = reconcile().await.unwrap_err();
        assert!(error.contains("delete migrated analysis Process definition: SQLSTATE P7825"), "{error}");
        assert!(!error.contains("synthetic confidential witness"));
        assert_eq!(snapshot(&mut conn).await, before);
        query("DROP TRIGGER reject_synthetic_analysis_move ON public.process_definitions").execute(&mut conn).await.unwrap();
        let link = "UPDATE public.llm_inferences
                  SET request=jsonb_set(request,'{process_run_id}',to_jsonb($1::text))
                  WHERE id='00000000-0000-0000-0000-000000000019'";
        query(link).bind("00000000-0000-0000-0000-000000000022").execute(&mut conn).await.unwrap();
        let contradictory = snapshot(&mut conn).await;
        let error = reconcile().await.unwrap_err();
        assert!(error.contains("checkpoint belongs to another Process run"), "{error}");
        assert_eq!(snapshot(&mut conn).await, contradictory);
        query(link).bind("00000000-0000-0000-0000-000000000017").execute(&mut conn).await.unwrap();
        reconcile().await.unwrap();
        assert!(query_scalar::<_, bool>(
            "SELECT NOT EXISTS(SELECT 1 FROM public.process_runs)
                AND NOT EXISTS(SELECT 1 FROM public.process_definitions)
                AND (SELECT id='00000000-0000-0000-0000-000000000017' AND agent_id=13 AND status='running'
                  AND authority='{\"source_id\":\"original\",\"source_kind\":\"task\"}'::jsonb
                  AND checkpoint->>'pending_inference'='00000000-0000-0000-0000-000000000019'
                  AND idempotency_key='preserved-key' AND output='{\"partial\":true}'::jsonb
                  FROM public.llm_document_analyses)
                AND (SELECT count(*)=2 AND bool_and(request->'process_run_id'='null'::jsonb AND request->>'purpose'='document.analysis')
                  AND bool_and(request->'frozen'='true'::jsonb) FROM public.llm_inferences)
                AND (SELECT result->>'text'='Synthetic paid result' AND final_sequence=7 FROM public.llm_inference_attempts)
                AND (SELECT process_run_id IS NULL AND purpose='document.analysis' AND cost=0.25 AND inference_cost=0.375
                  AND total_tokens=81 AND inference_attempt_id='00000000-0000-0000-0000-000000000020'
                  AND response_text='Synthetic paid result' FROM public.llm_calls)",
        ).fetch_one(&mut conn).await.unwrap());
        let after = snapshot(&mut conn).await;
        reconcile().await.unwrap();
        assert_eq!(snapshot(&mut conn).await, after);
    });
}
