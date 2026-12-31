use super::*;
use crate::{
    app::inference::{
        contracts::{ModelParameters, PromptMessage},
        structured_output::StructuredOutputSpec,
    },
    core::{database, settings::Settings},
};
use serde_json::json;
use sqlx::Acquire;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_forced_execution_needs_both_attempts_and_the_exact_driver()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let fixture = Uuid::new_v4().simple();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("forced-exec-{fixture}@example.invalid"))
    .fetch_one(&mut *tx)
    .await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label,gender) VALUES ('Synthetic','F') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    let agent_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name,agent_driver)
         VALUES($1,$2,$3,'Synthetic','Agent','claude_embedded') RETURNING id",
    )
    .bind(format!("forced-exec-{fixture}"))
    .bind(user)
    .bind(title)
    .fetch_one(&mut *tx)
    .await?;
    let claim = WorkClaim {
        work_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        agent_id,
        model_id: 7,
        model_code: "synthetic-standard".into(),
        reasoning_effort: None,
        executor_profile_effort: Some("standard".into()),
        request_limit: Some(5),
        driver: WorkDriver::ClaudeEmbedded,
    };
    let inference_id = Uuid::new_v4();
    let lease = Uuid::new_v4();
    let identity = json!({
        "schema_version":"galaris.agent-run-identity/v1",
        "native_exec_forced":true,"effort":"high","execution_inference_id":inference_id,
        "work_id":claim.work_id,"attempt_id":claim.attempt_id,"request_run_id":claim.run_id,
        "driver_code":claim.driver,"model_id":claim.model_id,"model_code":claim.model_code,
        "reasoning_effort":null,"executor_profile_effort":"standard","request_limit":5,
    });
    let decision = json!({
        "success":true,"driver_code":claim.driver,"cost":0,"decision_inference":null,
        "decision":{"route":"EXEC","effort":"high","organization":"direct","clarification_questions":[]},
    });
    sqlx::query(
        "INSERT INTO public.work
            (id,label,status,effort,forced_route,forced_effort,ai,cost,agent_id,requester_user_id,
             attempt_count,lease_owner,lease_token,lease_expires_at,dispatch_result,data)
         VALUES($1,'Synthetic forced execution','EXEC','high','EXEC','high',false,0,$2,$3,2,$4,$5,
                clock_timestamp()+interval '10 minutes',$6,$7)",
    )
    .bind(claim.work_id)
    .bind(agent_id)
    .bind(user)
    .bind(NATIVE_TEXT_WORKER)
    .bind(lease)
    .bind(&decision)
    .bind(json!({"_agent_run_identity":identity}))
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.work_attempts
            (id,work_id,attempt_number,phase,status,worker_id,lease_token,finished_at,data)
         VALUES($1,$2,1,'CREATE','SUCCESS',$3,$4,clock_timestamp(),'{"native_exec_forced":true}'),
               ($5,$2,2,'DISPATCH','CLAIMED',$3,$6,NULL,$7)"#,
    )
    .bind(Uuid::new_v4())
    .bind(claim.work_id)
    .bind(NATIVE_TEXT_WORKER)
    .bind(Uuid::new_v4())
    .bind(claim.attempt_id)
    .bind(lease)
    .bind(json!({"native_exec_forced":true,"agent_run":identity}))
    .execute(&mut *tx)
    .await?;
    let active = authorize_work(&mut tx, &claim)
        .await
        .expect("exact forced high with standard fallback");
    assert_eq!(active.phase_inference_id, Some(inference_id));

    for invalid in [
        json!({"driver_code":"internal"}),
        json!({"decision_inference":{}}),
    ] {
        let mut forged = tx.begin().await?;
        sqlx::query("UPDATE public.work SET dispatch_result=dispatch_result||$2 WHERE id=$1")
            .bind(claim.work_id)
            .bind(invalid)
            .execute(&mut *forged)
            .await?;
        assert!(matches!(
            authorize_work(&mut forged, &claim).await,
            Err(InferenceError::Forbidden)
        ));
        forged.rollback().await?;
    }
    let mut forged = tx.begin().await?;
    sqlx::query("UPDATE public.work_attempts SET data=data-'native_exec_forced' WHERE id=$1")
        .bind(claim.attempt_id)
        .execute(&mut *forged)
        .await?;
    assert!(matches!(
        authorize_work(&mut forged, &claim).await,
        Err(InferenceError::Forbidden)
    ));
    forged.rollback().await?;
    sqlx::query("UPDATE public.work SET forced_effort='standard' WHERE id=$1")
        .bind(claim.work_id)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        authorize_work(&mut tx, &claim).await,
        Err(InferenceError::Forbidden)
    ));
    tx.rollback().await?;
    Ok(())
}

#[test]
fn a_native_plan_leaf_requires_the_exact_parent_link_and_scope() {
    let parent_id = Uuid::new_v4();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let current = Uuid::new_v4();
    let evidence = PlanningEvidence {
        work_id: parent_id,
        attempt_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        inference_id: Uuid::new_v4(),
    };
    let mut proof = json!(evidence);
    proof["plan_step"] = json!(2);
    proof["parent_revision"] = json!(6);
    let mut link = ParentLink {
        delegation: None,
        parent_id,
        agent_id: Some(23),
        proof: Some(proof.clone()),
    };
    let parsed = parse_parent_proof(&link).unwrap();
    assert_eq!(
        parsed,
        ParentProof {
            evidence,
            revision: 6,
            ordinal: 2,
        }
    );
    link.parent_id = Uuid::new_v4();
    assert_eq!(parse_parent_proof(&link), Err(InferenceError::Forbidden));
    link.parent_id = parent_id;

    let mut later_leaf = proof.clone();
    later_leaf["plan_step"] = json!(MAX_PUBLISHED_LEAVES);
    let wrong_step = ParentLink {
        delegation: None,
        parent_id,
        agent_id: Some(23),
        proof: Some(later_leaf),
    };
    assert_eq!(
        parse_parent_proof(&wrong_step),
        Err(InferenceError::Forbidden)
    );

    let scope = json!({"version":1,"grants":[]});
    let completed = [first, second].map(|leaf_id| {
        json!({
            "leaf_id":leaf_id,
            "attempt_id":Uuid::new_v4(),
            "run_id":Uuid::new_v4(),
            "inference_id":Uuid::new_v4(),
            "lease_token":Uuid::new_v4(),
        })
    });
    let mut parked = ParkedPlanParent {
        tracked_leaf: false,
        catalogue: None,
        selected_tools: json!([]),
        requester_user_id: 17,
        execution_scope: scope.clone(),
        chat_linked: false,
        position: PlanPosition {
            plan_cursor: Some(json!(2)),
            plan_step_count: Some(3),
        },
        archived: ArchivedPlanning {
            archived_lease_token: evidence.lease_token,
            archived_identity: Some(json!({
                "schema_version":"galaris.agent-run-identity/v1",
                "work_step":"planning",
                "driver_code":"internal",
                "work_id":evidence.work_id,
                "attempt_id":evidence.attempt_id,
                "request_run_id":evidence.run_id,
                "planning_inference_id":evidence.inference_id,
                "planning_limits":{"max_depth":3,"max_leaves":3},
                "execution_scope":scope,
            })),
            archived_publication: Some(json!({
                "schema_version":RECEIPT_VERSION,
                "evidence":evidence,
                "children":[first,second,current],
                "parent_revision":4,
            })),
            archived_progress: Some(json!({
                "schema_version":"galaris.native-task-plan-progress/v1",
                "publication":evidence,
                "completed":completed,
            })),
        },
    };
    assert!(parked.names_current_leaf(current, parsed));
    assert!(!parked.names_current_leaf(first, parsed));
    parked.archived.archived_identity.as_mut().unwrap()["planning_limits"]["max_leaves"] =
        json!(2);
    assert!(!parked.names_current_leaf(current, parsed));
    parked.archived.archived_identity.as_mut().unwrap()["planning_limits"]["max_leaves"] =
        json!(3);
    parked.archived.archived_progress.as_mut().unwrap()["completed"][0]["leaf_id"] =
        json!(current);
    assert!(!parked.names_current_leaf(current, parsed));
    parked.archived.archived_publication.as_mut().unwrap()["children"][0] = json!(current);
    assert!(!parked.names_current_leaf(current, parsed));
    parked.archived.archived_publication.as_mut().unwrap()["children"][0] = json!(first);
    parked.archived.archived_progress = None;
    assert!(!parked.names_current_leaf(current, parsed));
    let original = ParentProof {
        ordinal: 0,
        revision: 4,
        ..parsed
    };
    parked.position.plan_cursor = Some(json!(0));
    assert!(parked.names_current_leaf(first, original));
    assert!(!parked.names_current_leaf(current, parsed));

    let mut child = ChildScope {
        agent_id: Some(23),
        requester_user_id: Some(17),
        parent_id: Some(parent_id),
        lease_owner: Some(NATIVE_TEXT_WORKER.to_owned()),
        plan_step: Some(json!(2)),
        execution_scope: Some(scope),
        parent_proof: Some(proof),
    };
    let parked = (parked, parsed);
    assert!(matches_plan_parent(&child, Some((&link, &parked))));
    child.plan_step = Some(json!(0));
    assert!(!matches_plan_parent(&child, Some((&link, &parked))));
    child.plan_step = Some(json!(2));
    child.execution_scope = Some(json!({"version":2,"grants":[]}));
    assert!(!matches_plan_parent(&child, Some((&link, &parked))));
    child.parent_proof = None;
    assert!(!matches_plan_parent(&child, None));
    child.lease_owner = None;
    assert!(matches_plan_parent(&child, None));
}

#[test]
fn work_binding_uses_the_admitted_run_driver_and_reasoning_effort() {
    let claim = WorkClaim {
        work_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        agent_id: 1,
        model_id: 2,
        model_code: "synthetic-claude".into(),
        reasoning_effort: Some("high".into()),
        executor_profile_effort: Some("standard".into()),
        request_limit: Some(5),
        driver: WorkDriver::ClaudeEmbedded,
    };
    let mut identity = json!({
        "request_run_id": claim.run_id,
        "driver_code": "claude_embedded",
        "model_id": 2,
        "model_code": "synthetic-claude",
        "reasoning_effort": "high",
        "executor_profile_effort": "standard",
        "request_limit": 5,
    });
    assert!(matches_binding(&claim, &identity));
    identity["request_limit"] = json!(6);
    assert!(!matches_binding(&claim, &identity));
    identity.as_object_mut().unwrap().remove("request_limit");
    assert!(matches_binding(&claim, &identity));
    identity["driver_code"] = json!("internal");
    assert!(!matches_binding(&claim, &identity));
    assert!(checkpoint_blocks(
        &claim,
        Some(&json!({
            "request_run_id": claim.run_id,
            "status": "waiting_for_authorization",
        }))
    ));
    assert!(!checkpoint_blocks(
        &claim,
        Some(&json!({
            "request_run_id": Uuid::new_v4(),
            "status": "waiting_for_authorization",
        }))
    ));
}

#[test]
fn work_dispatch_is_bound_to_its_registered_tool_output_and_phase() {
    let claim = WorkClaim {
        work_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        agent_id: 1,
        model_id: 2,
        model_code: "synthetic-dispatcher".into(),
        reasoning_effort: None,
        executor_profile_effort: None,
        request_limit: Some(DISPATCH_REQUEST_LIMIT),
        driver: WorkDriver::Internal,
    };
    let spec = StructuredOutputSpec::specification(
        "galaris.dispatcher.active/v5",
        StructuredMode::Tool,
        Default::default(),
    )
    .unwrap();
    let mut request = InferenceRequest {
        run_id: claim.run_id,
        llm_id: claim.model_id,
        origin: claim.origin(),
        prompt: "Choose the synthetic work route".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters {
            temperature: Some(0.0),
            max_output_tokens: Some(256),
            ..Default::default()
        },
        output: Output::Registered { spec: spec.clone() },
        purpose: "agent.dispatch".into(),
        deadline_seconds: None,
    };
    assert!(claim.permits_step(&request, WorkStep::Dispatch));
    assert!(!claim.permits(&request));
    let mut forged = spec;
    forged.mode = StructuredMode::Prompted;
    let correct_output =
        std::mem::replace(&mut request.output, Output::Registered { spec: forged });
    assert!(!claim.permits_step(&request, WorkStep::Dispatch));
    request.output = correct_output;
    request.history.push(PromptMessage {
        role: PromptRole::OutputRetryFeedback,
        content: "synthetic retry".into(),
    });
    assert!(!claim.permits_step(&request, WorkStep::Dispatch));

    let mut identity = json!({
        "work_step": "dispatch", "work_id": claim.work_id,
        "attempt_id": claim.attempt_id, "request_limit": DISPATCH_REQUEST_LIMIT,
    });
    assert!(step_matches_identity(&claim, &identity, WorkStep::Dispatch));
    assert!(!step_matches_identity(&claim, &identity, WorkStep::Execute));
    identity["attempt_id"] = json!(Uuid::new_v4());
    assert!(!step_matches_identity(
        &claim,
        &identity,
        WorkStep::Dispatch
    ));
}
