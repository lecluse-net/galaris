use super::*;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_llm_running_call_reconciliation_preserves_attempts_permits_and_accounting()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let mut tx = pool.begin().await?;
    let marker = Uuid::new_v4().simple().to_string();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url)
        VALUES($1,'https://synthetic.invalid') RETURNING id",
    )
    .bind(&marker)
    .fetch_one(&mut *tx)
    .await?;
    let (terminal, deleted, deep, attempt) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    sqlx::query(
        "INSERT INTO public.work(id,label,ai,cost,status,deleted_at)
        VALUES ($1,'Finished',true,0,'SUCCESS',NULL),($2,'Deleted',true,0,'CREATE',now())",
    )
    .bind(terminal)
    .bind(deleted)
    .execute(&mut *tx)
    .await?;
    sqlx::query("WITH op AS (
            INSERT INTO public.llm_inferences(id,request,status,generation,event_sequence,created_at)
            VALUES(gen_random_uuid(),'{}','running',1,0,now()) RETURNING id
        ) INSERT INTO public.llm_inference_attempts(id,inference_id,number,status,lease_expires_at)
          SELECT $1,id,1,'running',now()-interval '1 hour' FROM op")
        .bind(attempt).execute(&mut *tx).await?;
    sqlx::query("WITH person AS (
        INSERT INTO public.users(email,hashed_password,is_active) VALUES($1||'@example.invalid','fixture',true) RETURNING id
    ), title AS (
        INSERT INTO public.titles(label,gender) VALUES('Synthetic','N') RETURNING id
    ), agent AS (
        INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,agent_driver)
        SELECT $1,person.id,title.id,'Call','Fixture','internal' FROM person,title RETURNING id
    ), service AS (
        INSERT INTO public.services(code,label,description,connection_schema) VALUES('test-'||$1,'Fixture','','{}') RETURNING id
    ), connection AS (
        INSERT INTO public.connections(agent_id,service_id,active) SELECT agent.id,service.id,true FROM agent,service RETURNING id
    ), message AS (
        INSERT INTO public.messenger_messages(id,connection_id,platform,remote_message_id,direction)
        SELECT gen_random_uuid(),id,'internal',$1,'inbound' FROM connection RETURNING id
    ) INSERT INTO public.deep_submissions(id,message_id,state,last_sequence) SELECT $2,id,'steered',0 FROM message")
        .bind(marker).bind(deep).execute(&mut *tx).await?;
    let ids: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
    sqlx::query("INSERT INTO public.llm_calls(id,inference_attempt_id,work_id,deep_submission_id,provider_name,
        requested_model,effective_model,status,stream,request_messages,prompt,system_prompt,response_text,
        reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,
        reasoning_tokens,started_at,duration,created_at,updated_at,purpose,cost,error)
        SELECT call,CASE WHEN n=4 THEN $2::uuid END,CASE WHEN n IN (4,5,6) THEN $3::uuid WHEN n=7 THEN $4::uuid END,
        CASE WHEN n IN (8,9) THEN $5::uuid END,'Fixture','test','test','running',true,'[]','','','partial',
        '','[]',jsonb_build_object('total_tokens',5),2,3,5,0,0,0,now()-interval '3 days',0,now(),
        CASE WHEN n<=4 OR n=10 THEN now()-interval '2 days' ELSE now() END,
        CASE WHEN n IN (4,5) THEN 'agent.exec' ELSE 'other' END,0.75,CASE WHEN n=10 THEN 'Existing error' END
        FROM unnest($1::uuid[]) WITH ORDINALITY AS calls(call,n)")
        .bind(&ids).bind(attempt).bind(terminal).bind(deleted).bind(deep).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.llm_provider_permits(call_id,provider_id,priority,expires_at)
        SELECT call,$2,1,now()+CASE WHEN n IN (2,9) THEN interval '1 day' ELSE interval '-1 minute' END
        FROM unnest($1::uuid[]) WITH ORDINALITY AS calls(call,n) WHERE n IN (1,2,4,8,9)")
        .bind(&ids).bind(provider).execute(&mut *tx).await?;
    // Rust journals are recovered with their own terminal replay event.
    sqlx::query(
        "INSERT INTO public.llm_call_events(id,call_id,sequence,created_at,payload)
        VALUES(gen_random_uuid(),$1,1,now(),jsonb_build_object('runtime','rust'))",
    )
    .bind(ids[2])
    .execute(&mut *tx)
    .await?;
    let closed = reconcile(&mut tx).await?;
    let indices: Vec<_> = ids
        .iter()
        .enumerate()
        .filter(|(_, id)| closed.contains(id))
        .map(|(i, _)| i + 1)
        .collect();
    assert_eq!(indices, vec![1, 5, 7, 8, 10]);
    let retained: Vec<Uuid> = sqlx::query_scalar(
        "SELECT call_id FROM public.llm_provider_permits
        WHERE call_id=ANY($1) ORDER BY array_position($1::uuid[],call_id)",
    )
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(retained, vec![ids[1], ids[3], ids[8]]);
    let errors:Vec<String>=sqlx::query_scalar("SELECT error FROM public.llm_calls WHERE id=ANY($1)
        AND status='cancelled' AND completed_at IS NOT NULL AND duration>=0 AND response_text='partial'
        AND usage->>'total_tokens'='5' AND total_tokens=5 AND input_tokens=2 AND output_tokens=3 AND cost=0.75
        ORDER BY array_position($1::uuid[],id)")
        .bind(&ids).fetch_all(&mut *tx).await?;
    assert_eq!(errors.len(), 5);
    assert!(errors[0].contains("no persisted activity"));
    assert!(errors[1].contains("terminal status SUCCESS"));
    assert!(errors[2].contains("deleted"));
    assert!(errors[3].contains("Deep submission ended"));
    assert_eq!(errors[4], "Existing error");
    assert!(!reconcile(&mut tx).await?.iter().any(|id| ids.contains(id)));
    tx.rollback().await?;
    Ok(())
}
