use super::*;
use crate::app::orchestration::checkpoint::effects::EffectPolicy;
use crate::app::orchestration::work::native_text::WORKER;

pub(super) async fn exercise(
    db: &mut Transaction<'_, Postgres>,
    ctx: &Context,
    manager: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut tx = db.begin().await?;
    let Context::Work { claim, .. } = ctx else {
        panic!()
    };
    // The enclosing regression revoked Work to prove that old read and
    // update receipts stopped being usable. Restore it only in this savepoint.
    sqlx::query("UPDATE public.connections SET active=true WHERE agent_id=$1 AND service_id=(SELECT id FROM public.services WHERE code='work')")
        .bind(claim.agent_id).execute(&mut *tx).await?;
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.work(id,label,ai,cost,agent_id,requester_user_id,status,lease_owner,data,paused)
        VALUES($1,'Synthetic queue',false,0,$2,$3,'CREATE',$4,$5,true)").bind(id).bind(claim.agent_id).bind(manager).bind(WORKER)
        .bind(json!({"pause_reasons":["user"]})).execute(&mut *tx).await?;
    let definitions = catalogue(&mut tx, ctx).await?;
    let binding = |name: &str| {
        &definitions
            .iter()
            .find(|item| item.name == name)
            .expect("work control")
            .binding
    };
    let call = |name: &str, target: Uuid| EffectCall {
        turn_id: Uuid::new_v4(),
        operation_id: Uuid::new_v4(),
        tool_call_id: name.into(),
        tool_name: name.into(),
        policy: EffectPolicy::NonIdempotent,
        arguments: json!({"work_id":format!("galaris://work/{target}")})
            .as_object()
            .unwrap()
            .clone(),
    };
    for name in ["work_pause", "work_resume", "work_cancel"] {
        assert!(matches!(
            invoke(&mut tx, ctx, binding(name), &call(name, claim.work_id)).await?,
            Outcome::Rejected(_)
        ));
    }
    for (name, expected) in [
        ("work_pause", "paused"),
        ("work_resume", "resumed"),
        ("work_resume", "unchanged"),
        ("work_cancel", "stopped"),
        ("work_cancel", "terminal"),
    ] {
        let request = call(name, id);
        let Outcome::Completed(value) = invoke(&mut tx, ctx, binding(name), &request).await? else {
            panic!("rejected {name}")
        };
        let body: Value = serde_json::from_str(value.as_str().unwrap())?;
        if name == "work_cancel" {
            assert_eq!(body["stopped"], expected == "stopped");
        } else {
            assert_eq!(body["action"], expected);
            assert_eq!(body["paused"], true);
            let holds: Value =
                sqlx::query_scalar("SELECT data->'pause_reasons' FROM public.work WHERE id=$1")
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await?;
            assert_eq!(holds[0], "user");
            assert_eq!(
                holds.as_array().unwrap().len(),
                if expected == "paused" { 2 } else { 1 }
            );
        }
        verify_receipt(&mut tx, ctx, binding(name), &request, &value).await?;
        assert!(invoke(&mut tx, ctx, binding(name), &request).await.is_err());
    }
    let status: String = sqlx::query_scalar("SELECT status::text FROM public.work WHERE id=$1")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    assert_eq!(status, "ERROR");
    tx.rollback().await?;
    Ok(())
}
