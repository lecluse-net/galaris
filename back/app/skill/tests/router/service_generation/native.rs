use super::*;
use crate::{
    app::{
        connection::runtime::MANAGEMENT_SCOPE,
        skill::execution_port::checkpoint::effects::EffectCall, inference::contracts::InferenceError,
        skill::mcp_port::native::{Context, Outcome, catalogue_with_key, service_skill, verify_receipt},
        skill::runtime::with_fixture,
        inference::work_calls::WorkClaim, skill::execution_port::work::skill_admission,
    },
    core::crypto::Encryption,
};

#[path = "native/ask.rs"]
mod ask;

async fn configure(pool: &PgPool, assistant: i32, encryption: &Encryption) -> i32 {
    let code = format!("skill-{}", Uuid::new_v4().simple());
    sqlx::query(
        "WITH provider AS (
            INSERT INTO public.llm_providers(name,catalog_code,base_url,api_key)
            VALUES($1,'anthropic-api','https://synthetic.invalid/v1',$3) RETURNING id
        ), model AS (
            INSERT INTO public.llms(llm_provider_id,code,llm_name,label)
            SELECT id,$1,'synthetic-model','Synthetic skill' FROM provider RETURNING id
        ), profile AS (
            INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_standard_llm_id)
            SELECT $1,'Synthetic skill',now(),now(),id FROM model RETURNING id
        ) UPDATE public.agents SET profile_id=profile.id,agent_driver='internal'
          FROM profile WHERE agents.id=$2",
    )
    .bind(code)
    .bind(assistant)
    .bind(encryption.encrypt("synthetic-skill-provider"))
    .execute(pool)
    .await
    .unwrap();
    let mut connections = vec![];
    for service in ["skills", "file_sharing"] {
        sqlx::query(
            "INSERT INTO public.services(code,label,description,connection_schema)
           VALUES($1,$1,'','{}') ON CONFLICT(code) DO NOTHING",
        )
        .bind(service)
        .execute(pool)
        .await
        .unwrap();
        connections.push(
            sqlx::query_scalar::<_, i32>(
                "INSERT INTO public.connections(agent_id,service_id,active)
             SELECT $1,id,true FROM public.services WHERE code=$2 RETURNING id",
            )
            .bind(assistant)
            .bind(service)
            .fetch_one(pool)
            .await
            .unwrap(),
        );
    }
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,$2,'all')")
        .bind(connections[0]).bind(MANAGEMENT_SCOPE).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
       VALUES($1,'file_create',true,'enabled')",
    )
    .bind(connections[1])
    .execute(pool)
    .await
    .unwrap();
    connections[1]
}

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    base: &str,
    jwt: &str,
    assistant: i32,
    service: i32,
    code: &str,
    manager: i32,
    encryption: &Encryption,
) {
    let connection = configure(pool, assistant, encryption).await;
    let fixture = Fixture::new();
    let other = format!("accounts-{}", Uuid::new_v4().simple());
    let other_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema,rest_config)
         VALUES($1,'Accounts','','{}',$2) RETURNING id",
    )
    .bind(&other)
    .bind(json!({"base_url":"https://accounts.example.invalid/"}))
    .fetch_one(pool)
    .await
    .unwrap();
    for (id, service_code) in [(service, code), (other_id, other.as_str())] {
        let target = format!("galaris://skill/service-{service_code}/SKILL.md");
        let url = format!("{base}/{id}/generate-skill");
        let operation = Uuid::new_v4();
        let body = json!({"operation_id":operation});
        let (first, second) = tokio::join!(
            call(client, Method::POST, &url, Some(jwt), Some(body.clone())),
            call(client, Method::POST, &url, Some(jwt), Some(body.clone()))
        );
        let identity = format!("galaris:work:{assistant}:service-skill:{id}:{manager}:{operation}");
        let work = Uuid::new_v5(&Uuid::NAMESPACE_URL, identity.as_bytes());
        assert_eq!(first, (StatusCode::ACCEPTED, json!({"work_id":work})));
        assert_eq!(first, second);
        let (scope,claim,lease_token,inference,request,count):(Value,Value,Uuid,Uuid,Value,i64)=sqlx::query_as(
            "SELECT w.data->'execution_scope',a.data#>'{native_text,claim}',w.lease_token,
                    i.id,i.request,(SELECT count(*) FROM public.work_attempts WHERE work_id=w.id)
             FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.lease_token=w.lease_token
             JOIN public.llm_inferences i ON to_jsonb(i.id)=a.data#>'{native_text,inference_id}'
             WHERE w.id=$1 AND w.status='EXEC' AND NOT w.auto_approve AND a.status='CLAIMED'")
            .bind(work).fetch_one(pool).await.unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            scope["grants"],
            json!([{"target":target,"capability":"file_create",
            "requirement_key":"demand","source_reference":format!("galaris://work/{work}")}])
        );
        let request = crate::app::inference::store::hydrate_input(inference, request).await.unwrap();
        assert!(request["prompt"].as_str().unwrap().contains(&target));
        for secret in ["synthetic-secret", "private-path"] {
            assert!(!request.to_string().contains(secret));
        }
        let claim: WorkClaim = serde_json::from_value(claim).unwrap();
        let context = Context::Work { claim, lease_token };
        if id == other_id {
            with_fixture(
                fixture.path().to_owned(),
                Box::pin(ask::exercise(
                    pool, &context, encryption, connection, &target,
                )),
            )
            .await
            .unwrap();
            continue;
        }
        let content = format!(
            "---\nname: service-{service_code}\ndescription: Help use the synthetic service.\n---\n\n# Synthetic API\n\nConsult its documentation.\n"
        );
        with_fixture(
            fixture.path().to_owned(),
            Box::pin(create(
                pool, &context, work, assistant, encryption, &target, &content,
            )),
        )
        .await;
        let path = fixture
            .path()
            .join(format!("service-{service_code}/SKILL.md"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), content);
        assert_eq!(
            call(client, Method::POST, &url, Some(jwt), Some(body)).await,
            first
        );
        // Release the single Claude slot before testing a second service.
        let stop = format!("{}/work/{work}/force-terminate", base.strip_suffix("/services").unwrap());
        let (status, stopped) = call(
            client, Method::POST, &stop, Some(jwt), Some(json!({"expected_revision":1})),
        ).await;
        assert_eq!(status, StatusCode::OK, "{stopped}");
        assert_eq!(stopped["status"], "ERROR");
    }
}

async fn create(
    pool: &PgPool,
    context: &Context,
    work: Uuid,
    agent: i32,
    encryption: &Encryption,
    target: &str,
    content: &str,
) {
    let mut tx = pool.begin().await.unwrap();
    let definitions = Box::pin(catalogue_with_key(&mut tx, context, Some(encryption)))
        .await
        .unwrap();
    assert!(
        definitions
            .iter()
            .all(|d| matches!(d.name.as_str(), "search_web" | "file_create"))
    );
    let definition = definitions
        .iter()
        .find(|d| d.name == "file_create")
        .expect("file_create");
    assert_eq!(
        definition.schema["properties"]["path"]["enum"],
        json!([target])
    );
    let mut call = EffectCall {
        turn_id: Uuid::new_v4(),
        operation_id: Uuid::new_v4(),
        tool_call_id: "create-skill".into(),
        tool_name: "file_create".into(),
        arguments: json!({"path":"galaris://skill/service-other/SKILL.md",
        "content":content})
        .as_object()
        .unwrap()
        .clone(),
        policy: definition.policy,
    };
    assert!(matches!(
        Box::pin(service_skill::prepare(
            &mut tx,
            context,
            &definition.binding,
            &call
        ))
        .await,
        Err(InferenceError::Forbidden)
    ));
    call.arguments.insert("path".into(), json!(target));
    let (outcome, pending) = Box::pin(service_skill::prepare(
        &mut tx,
        context,
        &definition.binding,
        &call,
    ))
    .await
    .unwrap();
    let Outcome::Completed(value) = outcome else {
        panic!("creation failed")
    };
    pending.unwrap().commit(tx, pool).await.unwrap();
    let mut check = pool.begin().await.unwrap();
    Box::pin(verify_receipt(
        &mut check,
        context,
        &definition.binding,
        &call,
        &value,
    ))
    .await
    .unwrap();
    assert!(matches!(
        Box::pin(service_skill::prepare(
            &mut check,
            context,
            &definition.binding,
            &call
        ))
        .await,
        Err(InferenceError::Forbidden)
    ));
    check.rollback().await.unwrap();
    // A changed scope, deleted marker or withdrawn original role must deny
    // both the operation and disclosure of a previously valid receipt.
    for sql in [
        "UPDATE public.work SET data=jsonb_set(data,'{execution_scope,grants,0,capability}',to_jsonb('*'::text)) WHERE id=$1",
        "UPDATE public.work SET data=data-'native_service_skill' WHERE id=$1",
        "UPDATE public.services SET rest_config='{}' WHERE id=(SELECT
           (data#>>'{native_service_skill,service_id}')::integer FROM public.work WHERE id=$1)",
        "DELETE FROM public.role_privileges WHERE role_id=(SELECT (data#>>'{native_service_skill,role_id}')::integer FROM public.work WHERE id=$1)
           AND privilege_id=(SELECT id FROM public.privileges WHERE code='SKILL_EDIT')",
    ]{
        let mut denied=pool.begin().await.unwrap();
        assert_eq!(sqlx::query(sql).bind(work).execute(&mut *denied).await.unwrap().rows_affected(),1);
        assert!(matches!(skill_admission::authorized(&mut denied,agent,work).await,Err(InferenceError::Forbidden)));
        assert!(matches!(Box::pin(verify_receipt(&mut denied,context,&definition.binding,&call,&value)).await,Err(InferenceError::Forbidden)));
        denied.rollback().await.unwrap();
    }
}
