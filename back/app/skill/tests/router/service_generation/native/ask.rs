use crate::{
    app::{
        orchestration::checkpoint::effects::EffectCall,
        mcp::native::{self, Context, Outcome},
        services::authorization_read::{self, Scope},
        orchestration::work::execution::WaitingTool,
    },
    core::{
        crypto::Encryption,
        user::{Actor, Profile},
    },
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(super) async fn exercise(
    pool: &PgPool,
    context: &Context,
    key: &Encryption,
    connection: i32,
    target: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let Context::Work { claim, lease_token } = context else {
        panic!("expected a Work")
    };
    let mut tx = pool.begin().await?;
    let (owner, role):(i32,i32)=sqlx::query_as(
        "SELECT requester_user_id,(data#>>'{native_service_skill,role_id}')::integer FROM public.work WHERE id=$1")
        .bind(claim.work_id).fetch_one(&mut *tx).await?;
    let state = "UPDATE public.connection_function_state SET state=$2 WHERE connection_id=$1 AND function_name='file_create'";
    assert_eq!(
        sqlx::query(state)
            .bind(connection)
            .bind("ask")
            .execute(&mut *tx)
            .await?
            .rows_affected(),
        1
    );
    let list = Box::pin(native::catalogue_with_key(&mut tx, context, Some(key))).await?;
    assert!(
        list.iter()
            .all(|d| matches!(d.name.as_str(), "search_web" | "file_create"))
    );
    let definition = list
        .iter()
        .find(|def| def.name == "file_create")
        .expect("skill approval");
    assert_eq!(
        definition.schema["properties"]["path"]["enum"],
        json!([target])
    );
    let binding = &definition.binding;
    let code = target
        .strip_prefix("galaris://skill/")
        .unwrap()
        .strip_suffix("/SKILL.md")
        .unwrap();
    let content = format!(
        "---\nname: {code}\ndescription: Help use the synthetic accounts API.\n---\n\n# Accounts\n\nConsult its documentation.\n"
    );
    let call = EffectCall {
        turn_id: Uuid::new_v4(),
        operation_id: Uuid::new_v4(),
        tool_call_id: "create-approved".into(),
        tool_name: "file_create".into(),
        arguments: json!({"path":target,"content":content})
            .as_object()
            .unwrap()
            .clone(),
        policy: definition.policy,
    };
    let mut wrong = call.clone();
    wrong.arguments.insert("path".into(), json!("data://"));
    assert!(
        Box::pin(native::invoke_with_approval(
            &mut tx, context, binding, &wrong, key
        ))
        .await
        .is_err()
    );
    let Outcome::ApprovalRequired(ticket) = Box::pin(native::invoke_with_approval(
        &mut tx, context, binding, &call, key,
    ))
    .await?
    else {
        panic!("missing skill approval")
    };
    let held = WaitingTool {
        claim: claim.clone(),
        lease_token: *lease_token,
        inference_id: Uuid::new_v4(),
        request_id: ticket,
        requester: owner,
        binding: binding.clone(),
        call: call.clone(),
        continuation: Value::Null,
    };
    let record = key.encrypt(&serde_json::to_string(&held)?);
    sqlx::query("UPDATE public.work_attempts SET data=data||$2 WHERE id=$1")
        .bind(claim.attempt_id)
        .bind(json!({"native_wait":{"request_id":ticket,"record":record}}))
        .execute(&mut *tx)
        .await?;
    assert!(
        Box::pin(native::prepare_dispatch(
            &mut tx, context, binding, &call, ticket, key
        ))
        .await?
        .is_none()
    );
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM public.skills WHERE code=$1)")
            .bind(code)
            .fetch_one(&mut *tx)
            .await?
    );
    tx.commit().await?;
    let actor = Actor {
        user: Profile {
            id: owner,
            email: "skill-approval@example.invalid".into(),
            display_name: None,
            language: None,
            document_open_mode: "default".into(),
            document_library_mode: "default".into(),
            is_active: true,
            invitation_pending: false,
            avatar_url: None,
            created_at: chrono::Utc::now(),
        },
        role_id: Some(role),
        web_session: true,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    };
    // Both choices refer to the same sealed file. Only a remembered
    // decision should change the local rule for subsequent calls.
    for remember in [false, true] {
        let mut tx = pool.begin().await?;
        assert_eq!(
            Box::pin(authorization_read::answer(
                &mut tx,
                Some(key),
                Scope {
                    viewer: owner,
                    manage_all: false
                },
                &actor,
                ticket,
                true,
                remember
            ))
            .await?,
            Some(true)
        );
        let effective: String = sqlx::query_scalar(
            "SELECT state FROM connection_function_state
             WHERE connection_id=$1 AND function_name='file_create' AND capability_kind='tool'",
        )
        .bind(connection)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(effective, if remember { "enabled" } else { "ask" });
        if remember {
            tx.commit().await?;
        } else {
            tx.rollback().await?;
        }
    }
    let mut tx = pool.begin().await?;
    let mut changed = call.clone();
    changed.arguments.insert(
        "content".into(),
        json!(format!("{content}\nUnapproved addition.\n")),
    );
    assert!(
        Box::pin(native::prepare_dispatch(
            &mut tx, context, binding, &changed, ticket, key
        ))
        .await
        .is_err()
    );
    tx.rollback().await?;
    let mut tx = pool.begin().await?;
    let job = Box::pin(native::prepare_dispatch(
        &mut tx, context, binding, &call, ticket, key,
    ))
    .await?
    .expect("approved skill");
    tx.commit().await?;
    let result = Box::pin(job.execute(pool, key, CancellationToken::new())).await?;
    let receipt: Value = serde_json::from_str(result.as_str().unwrap())?;
    assert_eq!(receipt["uri"], target);
    assert_eq!(receipt["revision"], 1);
    for _ in 0..2 {
        let mut tx = pool.begin().await?;
        assert!(
            Box::pin(native::prepare_dispatch(
                &mut tx, context, binding, &call, ticket, key
            ))
            .await?
            .is_none()
        );
        let Outcome::Completed(value) = Box::pin(native::resume(
            &mut tx, context, binding, &call, ticket, key,
        ))
        .await?
        else {
            panic!("lost skill receipt")
        };
        assert_eq!(value, result);
        Box::pin(native::verify_approved_receipt(
            &mut tx, context, binding, &call, ticket, key, &value,
        ))
        .await?;
        tx.commit().await?;
    }
    let mut tx = pool.begin().await?;
    assert_eq!(
        sqlx::query("UPDATE public.skills SET revision=2 WHERE code=$1 AND revision=1")
            .bind(code)
            .execute(&mut *tx)
            .await?
            .rows_affected(),
        1
    );
    // Editing the package after commit does not undo the authorized creation.
    Box::pin(native::verify_approved_receipt(
        &mut tx, context, binding, &call, ticket, key, &result,
    ))
    .await?;
    let forged = json!("{\"uri\":\"galaris://skill/service-other/SKILL.md\"}");
    assert!(
        Box::pin(native::verify_approved_receipt(
            &mut tx, context, binding, &call, ticket, key, &forged,
        ))
        .await
        .is_err()
    );
    tx.rollback().await?;
    sqlx::query(state)
        .bind(connection)
        .bind("enabled")
        .execute(pool)
        .await?;
    Ok(())
}
