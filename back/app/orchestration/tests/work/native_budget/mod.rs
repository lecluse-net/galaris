use super::*;
use crate::core::{database, settings::Settings};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_budget_counts_archived_usage_and_only_unexpired_phase_reservations()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let root = Uuid::new_v4();
    let child = Uuid::new_v4();
    let continuation = Uuid::new_v4();
    sqlx::query("INSERT INTO public.work (id,label,status,ai,cost,created_at,deleted_at)
                 VALUES ($1,'Synthetic budget root','SUCCESS',false,8,now()-interval '2 hours',now())")
        .bind(root).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.work (id,label,ai,cost,parent_id,source_work_id,lease_token,lease_expires_at)
                 VALUES ($1,'Synthetic budget child',false,7,$3,NULL,$4,now()+interval '1 minute'),
                        ($2,'Synthetic budget continuation',false,9,NULL,$3,NULL,NULL)")
        .bind(child).bind(continuation).bind(root).bind(Uuid::new_v4()).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.llm_calls (id,work_id,provider_name,requested_model,effective_model,status,
        stream,request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,input_tokens,output_tokens,
        total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,duration,started_at,created_at,updated_at,deleted_at,cost)
        VALUES ($1,$2,'synthetic','test','test','completed',false,'[]','','','','','[]','{}',500,100,
                600,0,0,0,0,now(),now(),now(),now(),0.2)")
        .bind(Uuid::new_v4()).bind(root).execute(&mut *tx).await?;
    for (name, value) in [
        (params::WORK_ROOT_RESERVE_TOKENS, "300"),
        (params::WORK_ROOT_RESERVE_COST, "0.3"),
        (params::WORK_ROOT_MAX_SECONDS, "0"),
    ] {
        sqlx::query("UPDATE public.params SET value=$2 WHERE name=$1")
            .bind(name)
            .bind(value)
            .execute(&mut *tx)
            .await?;
    }
    // Each limit must independently reject an additional lease. Otherwise a
    // working monetary cap can conceal a missing token reservation (or vice versa).
    for (tokens, cost) in [(1000, 0.0), (0, 0.6), (1000, 0.6)] {
        for (name, value) in [
            (params::WORK_ROOT_MAX_TOKENS, tokens.to_string()),
            (params::WORK_ROOT_MAX_COST, cost.to_string()),
        ] {
            sqlx::query("UPDATE public.params SET value=$2 WHERE name=$1")
                .bind(name)
                .bind(value)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("UPDATE public.work SET lease_expires_at=now()+interval '1 hour' WHERE id=$1")
            .bind(child)
            .execute(&mut *tx)
            .await?;
        let budget = inspect(&mut tx, continuation).await.unwrap();
        assert_eq!(budget.scope, "work_tree");
        assert_eq!(budget.recorded_tokens, 600);
        assert_eq!(budget.recorded_cost, 0.2);
        assert_eq!(budget.active_phases, 1);
        assert_eq!(budget.reserved_tokens, if tokens > 0 { 300 } else { 0 });
        assert_eq!(budget.remaining_tokens, (tokens > 0).then_some(100));
        assert_eq!(budget.reserved_cost, if cost > 0.0 { 0.3 } else { 0.0 });
        if cost > 0.0 {
            assert!((budget.remaining_cost.unwrap() - 0.1).abs() < 0.00001);
        } else {
            assert_eq!(budget.remaining_cost, None);
        }
        assert!(!budget.provider_hard_cap);
        assert!(
            matches!(
                admit(&mut tx, continuation).await,
                Err(LaunchError::Inference(InferenceError::BudgetExhausted))
            ),
            "additional lease admitted with token limit {tokens} and cost limit {cost}"
        );
        // Replacing the same phase must not double-count its old lease.
        assert!(admit(&mut tx, child).await.is_ok());
        sqlx::query(
            "UPDATE public.work SET lease_expires_at=now()-interval '1 second' WHERE id=$1",
        )
        .bind(child)
        .execute(&mut *tx)
        .await?;
        assert!(admit(&mut tx, continuation).await.is_ok());
        let released = inspect(&mut tx, continuation).await.unwrap();
        assert_eq!(released.active_phases, 0);
        assert_eq!(released.reserved_tokens, 0);
        assert_eq!(released.reserved_cost, 0.0);
    }
    sqlx::query("UPDATE public.params SET value='3600' WHERE name=$1")
        .bind(params::WORK_ROOT_MAX_SECONDS)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        admit(&mut tx, continuation).await,
        Err(LaunchError::Inference(InferenceError::BudgetExhausted))
    ));
    sqlx::query("UPDATE public.work SET source_work_id=$2 WHERE id=$1")
        .bind(root)
        .bind(continuation)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        admit(&mut tx, continuation).await,
        Err(LaunchError::Conflict)
    ));
    tx.rollback().await?;
    Ok(())
}
