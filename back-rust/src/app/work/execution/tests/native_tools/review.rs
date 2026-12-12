use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_weekly_review_uses_the_bound_occurrence()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (claim, lease_token) = seed_work(&mut tx, WorkDriver::Internal).await?;
    let agent = claim.agent_id;
    let ctx = Context::Work {
        claim: claim.clone(),
        lease_token,
    };
    without_inherited_skills(&mut tx, &ctx, agent).await?;
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('goal','Goal','','{}') ON CONFLICT(code) DO NOTHING").execute(&mut *tx).await?;
    let account:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='goal' RETURNING id").bind(agent).fetch_one(&mut *tx).await?;
    let user = sqlx::query_scalar("SELECT user_id FROM public.agents WHERE id=$1")
        .bind(agent)
        .fetch_one(&mut *tx)
        .await?;
    let goal =
        crate::app::goal::initialize_retrospective(&mut tx, user, agent, &Default::default())
            .await
            .expect("weekly goal")
            .unwrap();
    let cycle = Uuid::new_v4();
    sqlx::query("UPDATE public.work SET goal_id=$2,data=data||jsonb_build_object('goal_cycle_id',$3::uuid,'native_goal_admission',$4::jsonb) WHERE id=$1")
        .bind(claim.work_id).bind(goal).bind(cycle).bind(json!({"schema_version":"galaris.goal-work-admission/v1","goal_id":goal,"cycle_id":cycle})).execute(&mut *tx).await?;
    assert!(
        catalogue(&mut tx, &ctx)
            .await?
            .iter()
            .all(|d| !d.name.starts_with("goal_retrospective"))
    );
    sqlx::query("INSERT INTO public.goal_cycles(id,goal_id,sequence,work_id,trigger_kind,status) VALUES($1,$2,1,$3,'TEMPORAL','RUNNING')")
        .bind(cycle).bind(goal).bind(claim.work_id).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.goal_occurrences(id,goal_id,cycle_id,scheduled_at,title,timezone,state,plan_id)
           SELECT gen_random_uuid(),goal_id,$1,clock_timestamp(),title,config->>'timezone','linked',id FROM public.goal_calendar_plans WHERE goal_id=$2")
        .bind(cycle).bind(goal).execute(&mut *tx).await?;
    let source = Uuid::new_v4();
    sqlx::query("INSERT INTO public.work(id,label,ai,cost,agent_id,status,created_at,updated_at)
        SELECT id,'Source',true,0,$1,'SUCCESS',at,at FROM (VALUES($2::uuid,statement_timestamp()-interval '1 day'),(gen_random_uuid(),statement_timestamp()-interval '8 days')) s(id,at)")
        .bind(agent).bind(source).execute(&mut *tx).await?;
    let prior = Uuid::new_v4();
    let tracking =
        crate::app::document::create_goal_tracking_as(&mut tx, user, prior, agent, "Earlier")
            .await
            .expect("tracking");
    sqlx::query("INSERT INTO public.goals(id,agent_id,title,description,tracking_document_id) VALUES($1,$2,'Earlier','<p>Verify</p>',$3)").bind(prior).bind(agent).bind(tracking).execute(&mut *tx).await?;
    sqlx::query("UPDATE public.work SET goal_id=$1 WHERE id=$2")
        .bind(prior)
        .bind(source)
        .execute(&mut *tx)
        .await?;
    let judgement = Uuid::new_v4();
    sqlx::query("INSERT INTO public.goal_cycles(id,goal_id,sequence,work_id,status,verdict,progress_changed) VALUES($1,$2,1,$3,'DECIDED','CONTINUE',true)")
        .bind(judgement).bind(prior).bind(source).execute(&mut *tx).await?;
    let defs = catalogue(&mut tx, &ctx).await?;
    assert!(
        defs.iter()
            .all(|d| d.name.starts_with("goal_retrospective_")
                || matches!(d.name.as_str(), "services_list" | "skills_list"))
    );
    let tools = |name: &str, args: Value| {
        let d = defs.iter().find(|d| d.name == name).expect("weekly tool");
        (
            d.binding.clone(),
            EffectCall {
                turn_id: Uuid::new_v4(),
                operation_id: Uuid::new_v4(),
                tool_call_id: Uuid::new_v4().to_string(),
                tool_name: d.name.clone(),
                policy: d.policy,
                arguments: serde_json::from_value(args).unwrap(),
            },
        )
    };
    let (read, request) = tools("goal_retrospective_evidence", json!({}));
    let Outcome::Completed(sample) = invoke(&mut tx, &ctx, &read, &request).await? else {
        panic!()
    };
    assert_eq!(
        sample["sources"],
        json!([{"work_uri":format!("galaris://work/{source}"),"status":"SUCCESS"}])
    );
    let root = std::env::temp_dir().join(format!("goal-review-{cycle}"));
    let folder = root.join(format!(".personal/{agent}/learned-review"));
    std::fs::create_dir_all(&folder)?;
    std::fs::write(
        folder.join("SKILL.md"),
        "---\nname: learned-review\ndescription: Review checklist\n---\n# Procedure\n",
    )?;
    let package:i32=sqlx::query_scalar("INSERT INTO public.skills(code,label,owner_agent_id,learning_key) VALUES('learned-review','Review',$1,gen_random_uuid()) RETURNING id").bind(agent).fetch_one(&mut *tx).await?;
    let lesson = |reference: String| {
        tools(
            "goal_retrospective_learn",
            json!({
                "source_work_uri":format!("galaris://work/{source}"),
                "operation":{"action":"REINFORCE","target_skill_id":package,"expected_revision":1,"evidence_refs":[reference],"rationale":"Verified by judgement.","confidence":0.95}
            }),
        )
    };
    let outcome = crate::app::skill::runtime::with_fixture(root.clone(), async {
        let (binding, fake) = lesson(format!("goal-cycle:{cycle}"));
        assert!(matches!(
            invoke(&mut tx, &ctx, &binding, &fake).await?,
            Outcome::Rejected(_)
        ));
        for expected in [1, 0] {
            let (binding, accepted) = lesson(format!("goal-cycle:{judgement}"));
            let Outcome::Completed(value) = invoke(&mut tx, &ctx, &binding, &accepted).await?
            else {
                panic!()
            };
            assert_eq!(value["changed"], expected);
            verify_receipt(&mut tx, &ctx, &binding, &accepted, &value).await?;
        }
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .await;
    std::fs::remove_dir_all(&root)?;
    outcome?;
    let totals:(i32,i64)=sqlx::query_as("SELECT learning_evidence_count,(SELECT count(*) FROM public.skill_learning_evidences WHERE skill_id=$1) FROM public.skills WHERE id=$1").bind(package).fetch_one(&mut *tx).await?;
    assert_eq!(totals, (1, 1));
    let (write, record) = tools(
        "goal_retrospective_record",
        json!({"expected_revision":sample["goal_revision"],"tracking_content":"<p>First review.</p>"}),
    );
    let Outcome::Completed(stored) = invoke(&mut tx, &ctx, &write, &record).await? else {
        panic!()
    };
    assert_eq!(
        stored["goal_revision"].as_i64(),
        Some(sample["goal_revision"].as_i64().unwrap() + 1)
    );
    verify_receipt(&mut tx, &ctx, &write, &record, &stored).await?;
    verify_receipt(&mut tx, &ctx, &read, &request, &sample).await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(&mut *tx)
        .await?;
    assert!(
        verify_receipt(&mut tx, &ctx, &write, &record, &stored)
            .await
            .is_err()
    );
    tx.rollback().await?;
    Ok(())
}
