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
    sqlx::query("INSERT INTO public.work(id,label,ai,cost,agent_id,status,created_at,updated_at)
        SELECT gen_random_uuid(),'Recent',true,0,$1,'SUCCESS',now()-interval '1 hour',now()-interval '1 hour'
        FROM generate_series(1,14)").bind(agent).execute(&mut *tx).await?;
    let (all, list) = tools("goal_retrospective_evidence", json!({}));
    let Outcome::Completed(window) = invoke(&mut tx, &ctx, &all, &list).await? else {
        panic!()
    };
    assert_eq!(window["sample_truncated"], false);
    assert_eq!(window["sources"].as_array().unwrap().len(), 15);
    assert_eq!(window["sources"][14], sample["sources"][0]);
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
                "operation":{"action":"REINFORCE","target_skill_id":package,"expected_revision":99,"code":"unused","label":"Keep unchanged","evidence_refs":[reference,reference],"rationale":format!("{} password=synthetic","x".repeat(1_201)),"confidence":0.95}
            }),
        )
    };
    let outcome = crate::app::skill::runtime::with_fixture(root.clone(), async {
        use crate::app::mcp::native::service_skill::{direct, prepare};
        let source_uri = format!("galaris://work/{source}");
        let judgement_ref = format!("goal-cycle:{judgement}");
        let code = format!("{}notes", sample["skill_code_prefix"].as_str().unwrap());
        let approved = format!("---\nname: {code}\ndescription: Check records\n---\n{}", "x".repeat(65_537));
        let path = root.join(format!(".personal/{agent}/{code}"));
        let create = || tools("goal_retrospective_learn", json!({
            "source_work_uri":source_uri,
            "operation":{"action":"CREATE","code":code,"label":"Checklist","markdown":approved,
                "evidence_refs":[judgement_ref,source_uri,judgement_ref],"rationale":"Validated.","confidence":0.95}
        }));
        let (binding, call) = create();
        assert!(direct(&binding, &call));
        let skills: i32 = sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active)
            SELECT $1,id,true FROM public.services WHERE code='skills' RETURNING id")
            .bind(agent).fetch_one(&mut *tx).await?;
        let mut stage = tx.begin().await?;
        let (result, guard) = prepare(&mut stage, &ctx, &binding, &call).await?;
        let Outcome::Completed(value) = result else { panic!("expected creation") };
        assert_eq!(value["changed"], 1);
        assert!(guard.is_some());
        assert_eq!(std::fs::read_to_string(path.join("SKILL.md"))?, approved);
        verify_receipt(&mut stage, &ctx, &binding, &call, &value).await?;
        let counts: (i32,i64) = sqlx::query_as(
            "SELECT s.learning_evidence_count,jsonb_array_length(e.evidence_refs)::bigint FROM public.skills s
             JOIN public.agent_skills a ON a.skill_id=s.id AND a.agent_id=s.owner_agent_id AND a.active
             JOIN public.skill_learning_evidences e ON e.skill_id=s.id
             WHERE s.code=$1 AND s.owner_agent_id=$2 AND e.operation='CREATE'"
        ).bind(&code).bind(agent).fetch_one(&mut *stage).await?;
        assert_eq!(counts, (1, 2));
        let (retry_binding, retry) = create();
        let (outcome, another) = prepare(&mut stage, &ctx, &retry_binding, &retry).await?;
        assert!(matches!(outcome, Outcome::Completed(v) if v["changed"] == 0));
        assert!(another.is_none());
        sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
            .bind(skills).execute(&mut *stage).await?;
        assert!(verify_receipt(&mut stage, &ctx, &binding, &call, &value).await.is_err());
        drop(guard);
        stage.rollback().await?;
        assert!(!path.exists());

        let original = std::fs::read_to_string(folder.join("SKILL.md"))?;
        let revised = format!("{original}\nUpdated.\n");
        std::fs::write(folder.join("notes.txt"), "Keep this")?;
        let revise = |revision: i32| tools("goal_retrospective_learn", json!({
            "source_work_uri":source_uri,
            "operation":{"action":"REVISE","target_skill_id":package,"expected_revision":revision,
                "markdown":revised,"evidence_refs":[source_uri,judgement_ref],"confidence":1.0}
        }));
        let mut stage = tx.begin().await?;
        for (revision, expected) in [(2, 0), (1, 1)] {
            let (binding, call) = revise(revision);
            let (result, guard) = prepare(&mut stage, &ctx, &binding, &call).await?;
            let Outcome::Completed(value) = result else { panic!("expected revision") };
            assert_eq!(value["changed"], expected);
            assert_eq!(guard.is_some(), expected == 1);
            let text = std::fs::read_to_string(folder.join("SKILL.md"))?;
            assert_eq!(&text, if expected == 1 { &revised } else { &original });
            assert_eq!(std::fs::read_to_string(folder.join("notes.txt"))?, "Keep this");
            verify_receipt(&mut stage, &ctx, &binding, &call, &value).await?;
            drop(guard);
        }
        stage.rollback().await?;
        assert_eq!(std::fs::read_to_string(folder.join("SKILL.md"))?, original);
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
            std::fs::write(folder.join("SKILL.md"), format!("{original}Edited by owner"))?;
            verify_receipt(&mut tx, &ctx, &binding, &accepted, &value).await?;
        }
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .await;
    std::fs::remove_dir_all(&root)?;
    outcome?;
    let totals:(i32,i64)=sqlx::query_as("SELECT learning_evidence_count,(SELECT count(*) FROM public.skill_learning_evidences WHERE skill_id=$1) FROM public.skills WHERE id=$1").bind(package).fetch_one(&mut *tx).await?;
    assert_eq!(totals, (1, 1));
    let reason: String = sqlx::query_scalar(
        "SELECT rationale FROM public.skill_learning_evidences WHERE skill_id=$1",
    )
    .bind(package)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(reason, format!("{} password=[redacted]", "x".repeat(1_201)));
    let (write, record) = tools(
        "goal_retrospective_record",
        json!({"expected_revision":sample["goal_revision"],"tracking_content":format!("<p>{}</p>", "x".repeat(8001))}),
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
