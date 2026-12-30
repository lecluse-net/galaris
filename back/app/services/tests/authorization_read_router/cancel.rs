use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_deep_permissions_cancel_requires_the_selected_management_role_and_exact_lineage()
{
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let marker = Uuid::new_v4();
    let owner = user(&pool, &format!("cancel-owner-{marker}")).await;
    let manager = user(&pool, &format!("cancel-manager-{marker}")).await;
    let decider = role(
        &pool,
        &format!("cancel-decide-{marker}"),
        &["PERMISSION_DECIDE"],
    )
    .await;
    let revoke = role(
        &pool,
        &format!("cancel-revoke-{marker}"),
        &["PERMISSION_REVOKE"],
    )
    .await;
    let manage = role(
        &pool,
        &format!("cancel-manage-{marker}"),
        &["PERMISSION_ACCESS", "AGENT_MANAGE_ALL"],
    )
    .await;
    let global = role(
        &pool,
        &format!("cancel-global-{marker}"),
        &["PERMISSION_REVOKE", "AGENT_MANAGE_ALL"],
    )
    .await;
    sqlx::query(
        "INSERT INTO public.assignments (user_id,role_id,is_default)
                 VALUES($1,$2,true),($1,$3,false),($4,$3,true),($4,$5,false),($4,$6,false)",
    )
    .bind(owner.id)
    .bind(decider)
    .bind(revoke)
    .bind(manager.id)
    .bind(manage)
    .bind(global)
    .execute(&pool)
    .await
    .unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let runtime_token = format!("ut_synthetic_permissions_cancel_{marker}");
    sqlx::query(
        "INSERT INTO public.user_tokens(user_id,label,token_encrypted,token_hash,enabled)
         VALUES($1,'Synthetic user token','fixture',$2,true)",
    )
    .bind(owner.id)
    .bind(hex::encode(Sha256::digest(runtime_token.as_bytes())))
    .execute(&pool)
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/services/action-authorizations",
        listener.local_addr().unwrap()
    );
    let routes = routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();

    for (actor, role) in [(&owner, revoke), (&manager, global)] {
        let (claim, _) = seed_deep(&pool, owner.id, Uuid::new_v4()).await;
        let mut db = pool.begin().await.unwrap();
        let request = reserve_and_park(
            &mut db,
            &encryption,
            &claim,
            TeamListCall {
                provider_id: "toolu_synthetic_permissions_cancel".into(),
                arguments: json!({"search":"Synthetic Team"})
                    .as_object()
                    .unwrap()
                    .clone(),
            },
        )
        .await
        .unwrap();
        db.commit().await.unwrap();
        let foreign = duplicate(&pool, request, "team_list").await;
        let uri = format!("{base}/{request}");
        let action = format!("{uri}/cancel");
        let token = actor.token(role, &key);
        for (blocked, expected) in [
            (runtime_token.clone(), StatusCode::FORBIDDEN),
            (owner.token(decider, &key), StatusCode::FORBIDDEN),
            (manager.token(manage, &key), StatusCode::FORBIDDEN),
            (manager.token(revoke, &key), StatusCode::NOT_FOUND),
        ] {
            assert_eq!(
                client
                    .post(&action)
                    .bearer_auth(blocked)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                expected
            );
        }
        assert_eq!(
            client
                .post(format!("{base}/{foreign}/cancel"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        let (status, before) = get(client, &uri, &token).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(before["can_cancel"], true);
        assert_eq!(before["can_answer"], false);

        let fingerprint: String = sqlx::query_scalar(
            "SELECT configuration_fingerprint FROM public.service_action_authorizations WHERE id=$1",
        )
        .bind(request)
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE public.service_action_authorizations SET configuration_fingerprint='corrupt-fixture' WHERE id=$1",
        )
        .bind(request)
        .execute(&pool)
        .await
        .unwrap();
        let (status, invalid) = get(client, &uri, &token).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(invalid["can_cancel"], false);
        assert_eq!(
            client
                .post(&action)
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        sqlx::query(
            "UPDATE public.service_action_authorizations SET configuration_fingerprint=$2 WHERE id=$1",
        )
        .bind(request)
        .bind(fingerprint)
        .execute(&pool)
        .await
        .unwrap();

        let cancel = || client.post(&action).bearer_auth(&token).send();
        let (first, second) = tokio::join!(cancel(), cancel());
        let (first, second) = (first.unwrap(), second.unwrap());
        let (response, replay) = if first.status() == StatusCode::OK {
            (first, second)
        } else {
            (second, first)
        };
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(replay.status(), StatusCode::CONFLICT);
        assert_eq!(
            response.json::<Value>().await.unwrap(),
            json!({"cancelled":true})
        );
        let (status, after) = get(client, &uri, &token).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(after["status"], "invalidated");
        assert_eq!(after["can_cancel"], false);
        assert_eq!(after["selected_option_id"], Value::Null);
        assert!(after.get("arguments").is_none());
        let list = get(
            client,
            &format!("{base}?status=invalidated&agent_id={}", claim.agent_id),
            &token,
        )
        .await;
        assert_eq!(list.0, StatusCode::OK);
        assert_eq!(list.1["total"], 1);
        assert_eq!(list.1["items"][0]["id"], json!(request));
        assert_eq!(
            client
                .post(&action)
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        let audited: bool = sqlx::query_scalar(
            "SELECT status='invalidated' AND cancelled_by_user_id=$2 AND cancelled_at=finished_at AND cancelled_at=wake_due_at
                AND encrypted_arguments IS NULL AND encrypted_receipt IS NULL AND notification_due_at IS NULL
                AND claimed_at IS NULL AND decision_source IS NULL FROM public.service_action_authorizations WHERE id=$1",
        ).bind(request).bind(actor.id).fetch_one(&pool).await.unwrap();
        assert!(audited);
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT status FROM public.service_action_authorizations WHERE id=$1"
            )
            .bind(foreign)
            .fetch_one(&pool)
            .await
            .unwrap(),
            "pending"
        );
    }
    server.abort();
}
