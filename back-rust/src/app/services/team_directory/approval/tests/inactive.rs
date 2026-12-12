use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_team_list_inactive_proof_binds_the_original_request_after_revocation()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let encryption =
        Encryption::from_master_key(Some("synthetic inactive approval fixture key"), false)?;
    let mut db = pool.begin().await?;
    let unique = Uuid::new_v4().simple().to_string();
    let (agent_id, owner): (i32, i32) = sqlx::query_as(
        "WITH owner AS (
           INSERT INTO public.users (email, hashed_password, is_active)
           VALUES ($1,'synthetic',true) RETURNING id
         ), title AS (INSERT INTO public.titles (label, gender) VALUES ('Fixture','N') RETURNING id)
         INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Fixture','Inactive' FROM owner CROSS JOIN title
         RETURNING id,user_id",
    )
    .bind(format!("inactive-{unique}@example.invalid"))
    .bind(format!("inactive-{unique}"))
    .fetch_one(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.services (code,label,description,connection_schema)
         VALUES ('agent','Agent','','{}') ON CONFLICT (code) DO NOTHING",
    )
    .execute(&mut *db)
    .await?;
    let (service_id, connection_id): (i32, i32) = sqlx::query_as(
        "INSERT INTO public.connections (service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='agent' RETURNING service_id,id",
    )
    .bind(agent_id)
    .fetch_one(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
         VALUES ($1,'team_list',true,'ask')",
    )
    .bind(connection_id)
    .execute(&mut *db)
    .await?;
    let proposal = DirectoryApprovalProposal {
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
        arguments: DirectoryApprovalInput::List(serde_json::from_value(
            json!({"search":"Équipe synthétique"}),
        )?),
    };
    let request = reserve(&mut db, &encryption, &proposal).await?;
    let proof = request.proof.expect("a backed proposal has a seal");
    assert_eq!(
        inactive_status(&mut db, &encryption, &proposal, request.id, proof).await?,
        None
    );

    sqlx::query(
        "UPDATE public.connection_function_state SET state='disabled' WHERE connection_id=$1",
    )
    .bind(connection_id)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE public.agents SET authorization_version=authorization_version+1 WHERE id=$1",
    )
    .bind(agent_id)
    .execute(&mut *db)
    .await?;
    assert_eq!(
        inspect(&mut db, &encryption, &proposal, request.id).await,
        Err(InferenceError::Forbidden)
    );
    assert_eq!(
        inactive_status(&mut db, &encryption, &proposal, request.id, proof).await?,
        None
    );

    sqlx::query("UPDATE public.service_action_authorizations SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1")
        .bind(request.id).execute(&mut *db).await?;
    assert_eq!(
        inactive_status(&mut db, &encryption, &proposal, request.id, proof).await?,
        Some(InactiveStatus::Expired)
    );
    let untouched: bool = sqlx::query_scalar(
        "SELECT status='pending' AND encrypted_arguments IS NOT NULL AND encrypted_receipt IS NULL
         FROM public.service_action_authorizations WHERE id=$1",
    )
    .bind(request.id)
    .fetch_one(&mut *db)
    .await?;
    assert!(untouched);

    sqlx::query(
        "UPDATE public.service_action_authorizations
         SET status='invalidated', encrypted_arguments=NULL, connection_id=NULL, service_id=NULL
         WHERE id=$1",
    )
    .bind(request.id)
    .execute(&mut *db)
    .await?;
    assert_eq!(
        inactive_status(&mut db, &encryption, &proposal, request.id, proof).await?,
        Some(InactiveStatus::Invalidated)
    );

    let mut different_room = proposal.clone();
    let ApprovalContext::Deep(ref mut deep) = different_room.context else {
        panic!()
    };
    deep.room_id = Uuid::new_v4();
    let mut different_args = proposal.clone();
    different_args.arguments = DirectoryApprovalInput::List(TeamList::default());
    let mut different_scope = proposal.clone();
    different_scope.scope.service_id += 1;
    for different in [different_room, different_args, different_scope] {
        assert_eq!(
            inactive_status(&mut db, &encryption, &different, request.id, proof).await,
            Err(InferenceError::Forbidden)
        );
    }
    assert_eq!(
        inactive_status(&mut db, &encryption, &proposal, Uuid::new_v4(), proof).await,
        Err(InferenceError::Forbidden)
    );
    assert_eq!(
        inactive_status(
            &mut db,
            &encryption,
            &proposal,
            request.id,
            ApprovalProof([0; 32])
        )
        .await,
        Err(InferenceError::Forbidden)
    );

    sqlx::query(
        "UPDATE public.service_action_authorizations SET encrypted_receipt='opaque' WHERE id=$1",
    )
    .bind(request.id)
    .execute(&mut *db)
    .await?;
    assert_eq!(
        inactive_status(&mut db, &encryption, &proposal, request.id, proof).await,
        Err(InferenceError::Forbidden)
    );
    sqlx::query("UPDATE public.service_action_authorizations SET encrypted_receipt=NULL, configuration_fingerprint=repeat('0',64) WHERE id=$1")
        .bind(request.id).execute(&mut *db).await?;
    assert_eq!(
        inactive_status(&mut db, &encryption, &proposal, request.id, proof).await,
        Err(InferenceError::Forbidden)
    );

    db.rollback().await?;
    Ok(())
}
