    use super::*;
    use serde_json::json;
    use uuid::Uuid;
    use crate::core::{database, settings::Settings};

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_work_planner_uses_the_effective_profile_high_model_without_fallback()
    -> Result<(), Box<dyn std::error::Error>> {
        let settings = Settings::from_env()?;
        assert_eq!(settings.app_env, "test");
        assert_eq!(settings.database.name, "rust_test");
        let pool = database::pool(&settings.database);
        let mut tx = pool.begin().await?;
        let key = Uuid::new_v4().simple();
        let requester: i32 = sqlx::query_scalar(
            "INSERT INTO public.users (email,hashed_password,is_active)
             VALUES ($1,'synthetic',true) RETURNING id",
        )
        .bind(format!("planner-catalog-{key}@example.invalid"))
        .fetch_one(&mut *tx)
        .await?;
        let title: i32 = sqlx::query_scalar(
            "INSERT INTO public.titles (label,gender) VALUES ('Synthetic','F') RETURNING id",
        )
        .fetch_one(&mut *tx)
        .await?;
        // Use model identifiers with reasoning profiles in Rig. The catalogue
        // only validates encodings against this closed loopback endpoint.
        let provider: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_providers (name,catalog_code,base_url,api_key,user_id)
             VALUES ($1,'openai-api','http://127.0.0.1:1/v1','synthetic-planner-key',$2)
             ON CONFLICT (catalog_code) WHERE deleted_at IS NULL AND catalog_code <> 'openai-codex' AND catalog_code <> 'openai-chatgpt' DO UPDATE SET
                provider_type=EXCLUDED.provider_type,base_url=EXCLUDED.base_url,
                api_key=EXCLUDED.api_key,user_id=EXCLUDED.user_id,oauth_credentials=NULL,is_active=true
             RETURNING id",
        )
        .bind(format!("planner-catalog-{key}"))
        .bind(requester)
        .fetch_one(&mut *tx)
        .await?;
        let standard_code = format!("planner-standard-{key}");
        let high_code = format!("planner-high-{key}");
        let models = sqlx::query_as::<_, (i32, String)>(
            "INSERT INTO public.llms (llm_provider_id,code,llm_name,label)
             VALUES ($1,$2,'gpt-5.4','Synthetic standard'),
                    ($1,$3,'gpt-5.5','Synthetic high') RETURNING id,code",
        )
        .bind(provider)
        .bind(&standard_code)
        .bind(&high_code)
        .fetch_all(&mut *tx)
        .await?;
        let model_id = |wanted: &str| models.iter().find(|(_, code)| code == wanted).unwrap().0;
        let standard = model_id(&standard_code);
        let high = model_id(&high_code);
        let global: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_profiles
                (code,label,created_at,updated_at,text_standard_llm_id,text_high_llm_id,text_high_reasoning_effort)
             VALUES ($1,'Global synthetic profile',now(),now(),$2,$3,'medium') RETURNING id",
        )
        .bind(format!("planner-global-{key}"))
        .bind(standard)
        .bind(high)
        .fetch_one(&mut *tx)
        .await?;
        let assigned: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_profiles
                (code,label,created_at,updated_at,text_standard_llm_id,decision_llm_id,
                 text_standard_reasoning_effort)
             VALUES ($1,'Assigned synthetic profile',now(),now(),$2,$2,'low') RETURNING id",
        )
        .bind(format!("planner-assigned-{key}"))
        .bind(standard)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.params (name,value)
             VALUES ('llm_profile_id',$1),('WORK_PLAN_MAX_DEPTH','2'),('WORK_PLAN_MAX_LEAVES','7')
             ON CONFLICT (name) DO UPDATE SET value=EXCLUDED.value",
        )
        .bind(global.to_string())
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.harness_execution_configurations (id, provider_code, revision, policy)
             VALUES ($1, 'internal', 1, $2)
             ON CONFLICT (provider_code) DO UPDATE SET policy = EXCLUDED.policy, deleted_at = NULL",
        )
        .bind(Uuid::new_v4())
        .bind(json!({"max_parallel_tasks": 3}))
        .execute(&mut *tx)
        .await?;
        let agent: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name,profile_id)
             VALUES ($1,$2,$3,'Synthetic','Planner',$4) RETURNING id",
        )
        .bind(format!("planner-agent-{key}"))
        .bind(requester)
        .bind(title)
        .bind(assigned)
        .fetch_one(&mut *tx)
        .await?;
        assert!(matches!(
            resolve_planner(&mut tx, agent, requester, None, None).await,
            Err(LaunchError::Inference(InferenceError::MissingModel(ModelSetting::High)))
        ));
        assert!(matches!(
            resolve_synthesis(&mut tx, agent, requester, None, None).await,
            Err(LaunchError::Inference(InferenceError::MissingModel(ModelSetting::High)))
        ));
        let fallback = resolve_execution(&mut tx, agent, requester, Effort::High, None, None)
            .await
            .expect("an absent high executor uses the assigned standard model");
        assert_eq!(fallback.model_id, standard);
        assert_eq!(fallback.executor_profile_effort, Effort::Standard);
        assert_eq!(fallback.reasoning_effort.as_deref(), Some("low"));

        sqlx::query("UPDATE public.llm_profiles SET text_standard_llm_id=NULL WHERE id=$1")
            .bind(assigned).execute(&mut *tx).await?;
        assert!(matches!(
            resolve(&mut tx, agent, requester, None, None).await,
            Err(LaunchError::Inference(InferenceError::MissingModel(ModelSetting::Standard)))
        ));
        sqlx::query("UPDATE public.llm_profiles SET text_standard_llm_id=$2 WHERE id=$1")
            .bind(assigned).bind(standard).execute(&mut *tx).await?;

        sqlx::query("UPDATE public.agents SET profile_id=NULL WHERE id=$1")
            .bind(agent)
            .execute(&mut *tx)
            .await?;
        let target = resolve_planner(&mut tx, agent, requester, None, None)
            .await
            .expect("the unassigned agent can use the current profile");
        assert_eq!(target.model_id, high);
        assert_eq!(target.model_code, high_code);
        assert_eq!(target.reasoning_effort.as_deref(), Some("medium"));
        assert_eq!((target.limits.max_depth, target.limits.max_leaves), (2, 7));
        let high_target = resolve_execution(&mut tx, agent, requester, Effort::High, None, None)
            .await
            .expect("the current profile's high executor");
        assert_eq!(high_target.model_id, high);
        assert_eq!(high_target.executor_profile_effort, Effort::High);
        assert_eq!(high_target.reasoning_effort.as_deref(), Some("medium"));
        let connection: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(service_id,agent_id,active)
             SELECT id,$1,true FROM public.services WHERE code='work' RETURNING id",
        ).bind(agent).fetch_one(&mut *tx).await?;
        sqlx::query("INSERT INTO params(name,value) VALUES
            ('ai.galaris-operating-prompt',''), ('ai.executor-system-prompt','Synthetic executor
{{#if service:work}}
Active Work connection
{{/if}}')
            ON CONFLICT(name) DO UPDATE SET value=excluded.value")
            .execute(&mut *tx).await?;
        let standard_target = resolve(&mut tx, agent, requester, None, None)
            .await
            .expect("the current profile's standard executor");
        assert_eq!(standard_target.model_id, standard);
        assert_eq!(standard_target.system_prompt.split_once("\n\nAgent:").unwrap().0,
            "Synthetic executor\nActive Work connection");
        let prompt = &[crate::app::orchestration::prompts::WORK];
        assert_eq!(crate::app::orchestration::prompts::render(&mut tx, -1, "work", prompt).await?,
            "Synthetic executor");
        sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
            .bind(connection).execute(&mut *tx).await?;
        assert_eq!(crate::app::orchestration::prompts::render(&mut tx, agent, "work", prompt).await?,
            "Synthetic executor");
        assert_eq!(standard_target.executor_profile_effort, Effort::Standard);
        assert_eq!(standard_target.parallel_work_items, Some(3));

        sqlx::query("UPDATE public.llms SET input_text=false WHERE id=$1")
            .bind(high)
            .execute(&mut *tx)
            .await?;
        assert!(matches!(
            resolve_execution(&mut tx, agent, requester, Effort::High, None, None).await,
            Err(LaunchError::Inference(InferenceError::ModelNotFound))
        ));
        sqlx::query("UPDATE public.llms SET input_text=true,deleted_at=now() WHERE id=$1")
            .bind(high)
            .execute(&mut *tx)
            .await?;
        let fallback =
            resolve_execution(&mut tx, agent, requester, Effort::High, Some("low"), None)
                .await
                .expect("a historized high model is not resolved");
        assert_eq!(fallback.model_id, standard);
        assert_eq!(fallback.executor_profile_effort, Effort::Standard);
        assert_eq!(fallback.reasoning_effort.as_deref(), Some("low"));

        let other_user: i32 = sqlx::query_scalar(
            "INSERT INTO public.users (email,hashed_password,is_active)
             VALUES ($1,'synthetic',true) RETURNING id",
        )
        .bind(format!("planner-private-{key}@example.invalid"))
        .fetch_one(&mut *tx)
        .await?;
        let private_provider: i32 = sqlx::query_scalar(
            "INSERT INTO public.llm_providers (name,base_url,api_key,user_id)
             VALUES ($1,'http://127.0.0.1:1/v1','synthetic-private-key',$2) RETURNING id",
        )
        .bind(format!("planner-private-{key}"))
        .bind(other_user)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("UPDATE public.llms SET llm_provider_id=$2,deleted_at=NULL WHERE id=$1")
            .bind(high)
            .bind(private_provider)
            .execute(&mut *tx)
            .await?;
        assert!(matches!(
            resolve_execution(&mut tx, agent, requester, Effort::High, None, None).await,
            Err(LaunchError::Inference(InferenceError::ModelNotFound))
        ));

        sqlx::query("UPDATE public.llm_profiles SET text_high_llm_id=$2 WHERE id=$1")
            .bind(assigned)
            .bind(standard)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE public.agents SET profile_id=$2 WHERE id=$1")
            .bind(agent)
            .bind(assigned)
            .execute(&mut *tx)
            .await?;
        let target = resolve_planner(&mut tx, agent, requester, Some("high"), None)
            .await
            .expect("the assigned high tier can coexist with a dedicated decision model");
        assert_eq!(target.model_id, standard);
        assert_eq!(target.reasoning_effort.as_deref(), Some("high"));
        let same_model =
            resolve_execution(&mut tx, agent, requester, Effort::High, Some("high"), None)
                .await
                .expect("both tiers may explicitly select the same model");
        assert_eq!(same_model.model_id, standard);
        assert_eq!(same_model.executor_profile_effort, Effort::High);
        assert_eq!(same_model.reasoning_effort.as_deref(), Some("high"));
        let synthesis = resolve_synthesis(&mut tx, agent, requester, Some("low"), None)
            .await
            .expect("synthesis uses the same profile high tier");
        assert_eq!(synthesis.model_id, standard);
        assert_eq!(synthesis.model_code, standard_code);
        assert_eq!(synthesis.reasoning_effort.as_deref(), Some("low"));
        assert_eq!(synthesis.parallel_work_items, Some(3));
        assert_eq!(synthesis.deadline_seconds, target.deadline_seconds);
        tx.rollback().await?;
        Ok(())
    }
