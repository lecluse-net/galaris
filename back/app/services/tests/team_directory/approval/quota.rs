use std::time::Duration;

use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_team_list_serializes_approvals_without_rejecting_the_201st_request()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let encryption =
        Encryption::from_master_key(Some("synthetic approval quota fixture master key"), false)?;
    let unique = Uuid::new_v4().simple().to_string();
    let mut setup = pool.begin().await?;
    let owner: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password, is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("quota-{unique}@example.invalid"))
    .fetch_one(&mut *setup)
    .await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label, gender) VALUES ('Fixture', 'N') RETURNING id",
    )
    .fetch_one(&mut *setup)
    .await?;
    let agents: Vec<i32> = sqlx::query_scalar(
        "INSERT INTO public.agents (code, user_id, title_id, first_name, last_name)
         SELECT $1 || n::text, $2, $3, 'Synthetic', 'Quota' FROM generate_series(1,6) n RETURNING id",
    ).bind(format!("quota-{unique}-")).bind(owner).bind(title).fetch_all(&mut *setup).await?;
    sqlx::query(
        "INSERT INTO public.services (code, label, description, connection_schema)
         VALUES ('agent','Agent','','{}') ON CONFLICT (code) DO NOTHING",
    )
    .execute(&mut *setup)
    .await?;
    let scope: Vec<(i32, i32, i32)> = sqlx::query_as(
        "INSERT INTO public.connections (service_id, agent_id, active)
         SELECT service.id, candidate.agent_id, true FROM public.services service
         CROSS JOIN unnest($1::int[]) AS candidate(agent_id)
         WHERE service.code = 'agent' RETURNING agent_id, service_id, id",
    )
    .bind(&agents[..2])
    .fetch_all(&mut *setup)
    .await?;
    let mut candidates = Vec::new();
    for (agent_id, service_id, connection_id) in scope {
        sqlx::query(
            "INSERT INTO public.connection_function_state (connection_id, function_name, enabled, state)
             VALUES ($1,'team_list',true,'ask')",
        ).bind(connection_id).execute(&mut *setup).await?;
        candidates.push(DirectoryApprovalProposal {
            agent_id,
            operation_id: Uuid::new_v4(),
            context: DeepContext {
                session_id: Uuid::new_v4(),
                submission_id: Uuid::new_v4(),
                room_id: Uuid::new_v4(),
                requester_user_id: owner,
            }
            .into(),
            scope: PolicyScope {
                service_id,
                connection_id,
            },
            arguments: DirectoryApprovalInput::List(TeamList::default()),
        });
    }
    // Four other agents of the same owner contribute 199 unsettled requests.
    // Both new operations must be accepted even when they take the total past 200.
    sqlx::query(
        "INSERT INTO public.service_action_authorizations (
            id, operation_key, agent_id, approver_user_id, source, capability_kind, capability_name,
            runtime, context_key, fingerprint, configuration_fingerprint,
            policy_source, mode, status, policy_version, preview
         ) SELECT gen_random_uuid(), lpad($1 || n::text,64,'a'), ($2::int[])[1 + ((n-1) % 4)], $3,
              'mcp','tool','team_list','internal','synthetic',repeat('b',64),repeat('c',64),
              'connection','ask','pending',0,'Synthetic pending quota fixture'
           FROM generate_series(1,199) n",
    )
    .bind(&unique)
    .bind(&agents[2..])
    .bind(owner)
    .execute(&mut *setup)
    .await?;
    setup.commit().await?;

    let mut reader = pool.begin().await?;
    sqlx::query("SELECT id FROM public.users WHERE id=$1 FOR SHARE")
        .bind(owner)
        .execute(&mut *reader)
        .await?;
    let mut first = pool.begin().await?;
    let reserved = tokio::time::timeout(
        Duration::from_secs(3),
        reserve(&mut first, &encryption, &candidates[0]),
    )
    .await??;
    assert_eq!(reserved.status, ApprovalStatus::Pending);

    let mut second = pool.begin().await?;
    {
        let competing = reserve(&mut second, &encryption, &candidates[1]);
        tokio::pin!(competing);
        assert!(
            tokio::time::timeout(Duration::from_millis(300), competing.as_mut())
                .await
                .is_err()
        );
        first.commit().await?;
        let next = tokio::time::timeout(Duration::from_secs(3), competing).await??;
        assert_eq!(next.status, ApprovalStatus::Pending);
        assert_ne!(reserved.id, next.id);
    }
    second.commit().await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM service_action_authorizations WHERE approver_user_id=$1 AND status='pending'",
    ).bind(owner).fetch_one(&mut *reader).await?;
    assert_eq!(count, 201);
    reader.rollback().await?;

    let mut cleanup = pool.begin().await?;
    sqlx::query("DELETE FROM public.service_action_authorizations WHERE approver_user_id = $1")
        .bind(owner)
        .execute(&mut *cleanup)
        .await?;
    sqlx::query("DELETE FROM public.connections WHERE agent_id = ANY($1)")
        .bind(&agents)
        .execute(&mut *cleanup)
        .await?;
    sqlx::query("DELETE FROM public.agents WHERE id = ANY($1)")
        .bind(&agents)
        .execute(&mut *cleanup)
        .await?;
    sqlx::query("DELETE FROM public.titles WHERE id = $1")
        .bind(title)
        .execute(&mut *cleanup)
        .await?;
    sqlx::query("DELETE FROM public.users WHERE id = $1")
        .bind(owner)
        .execute(&mut *cleanup)
        .await?;
    cleanup.commit().await?;
    Ok(())
}
