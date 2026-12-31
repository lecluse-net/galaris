use super::*;
use crate::{app::mcp::system, core::crypto::Encryption};
use std::sync::Arc;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL initialized by Rust DbAdmin"]
async fn postgres_mcp_managed_runtime_is_serialized_and_revocable()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_agent_events();
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let tag = Uuid::new_v4().simple().to_string();
    let code = format!("mcp-rt-{tag}");
    let key = Arc::new(Encryption::from_master_key(
        Some("synthetic runtime test encryption"),
        false,
    )?);
    let agent:i32=sqlx::query_scalar("WITH owner AS (
        INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id
    ), title AS (INSERT INTO public.titles(label,gender) VALUES('Runtime','N') RETURNING id)
    INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
    SELECT $2,owner.id,title.id,'Managed','Agent' FROM owner,title RETURNING id")
        .bind(format!("{tag}@example.invalid")).bind(&code).fetch_one(&pool).await?;
    let visible = format!("visible-{tag}");
    sqlx::query(
        "INSERT INTO public.agent_mcp_tokens(agent_id,token_encrypted,token_hash,enabled,hidden)
        VALUES($1,$2,$3,true,false)",
    )
    .bind(agent)
    .bind(key.encrypt(&visible))
    .bind(hex::encode(Sha256::digest(visible.as_bytes())))
    .execute(&pool)
    .await?;
    let first = futures_util::future::join_all(
        (0..8).map(|_| system::ensure_system_token(&pool, agent, &key)),
    )
    .await;
    let token = first[0].as_ref().unwrap();
    assert!(
        token.starts_with("mcp_")
            && first
                .iter()
                .all(|result| result.as_ref().is_ok_and(|value| value == token))
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.agent_mcp_tokens WHERE agent_id=$1 AND hidden"
        )
        .bind(agent)
        .fetch_one(&pool)
        .await?,
        1
    );
    let (client, base, server) =
        listener_with_encryption(pool.clone(), None, Some(key.clone())).await;
    let url = format!("{base}/{code}");
    let list = |bearer: &str| modern(&client, &url, bearer, "tools/list", json!({}));
    assert_eq!(list(token).send().await?.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(list(&visible).send().await?.status(), StatusCode::OK);
    let mut tx = pool.begin().await?;
    let (owner, token_id) = system::authenticate(&mut tx, token).await?.unwrap();
    assert_eq!(owner, agent);
    assert!(system::authenticate(&mut tx, &visible).await?.is_none());
    let endpoint = Uuid::new_v4();
    let assignment = Uuid::new_v4();
    let run = Uuid::new_v4();
    let context = key.encrypt(&format!("runtime-run:{run}:{}", Uuid::new_v4()));
    sqlx::query("INSERT INTO public.harnesses
        (id,name,provider_code,driver_code,enabled,model,base_url)
        VALUES ($1,$2,'openai_messages','openai_messages',true,'synthetic','https://synthetic.invalid/v1')")
        .bind(endpoint).bind(format!("Synthetic {endpoint}")).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.agent_harnesses(id,agent_id,harness_id,provider_code,lifecycle_status)
        VALUES($1,$2,$3,'openai_messages','ready')",
    )
    .bind(assignment)
    .bind(agent)
    .bind(endpoint)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE public.agents SET agent_driver='openai_messages',work_harness_id=$2 WHERE id=$1",
    )
    .bind(agent)
    .bind(endpoint)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('agent','Agent','','{}')
        ON CONFLICT(code) DO NOTHING").execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='agent'")
        .bind(agent).execute(&mut *tx).await?;
    let sign = |text: &str| hex::encode(key.authenticate(b"galaris-action-v1:", text.as_bytes()));
    let hash = sign(&serde_json::to_string(&context)?);
    let initial = sign(r#"{"configuration":{},"context":{}}"#);
    sqlx::query("INSERT INTO public.runtime_run_grants
        (id,agent_id,token_id,credential_hash,actor_key,context_fingerprint,runtime,context_key,run_key,target_ref,target_revision,expires_at)
        VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,'openai_messages',$6,$7,$8,'1',now()+interval '10 minutes')")
        .bind(agent).bind(token_id).bind(hash).bind(hex::encode(Sha256::digest(context.as_bytes())))
        .bind(initial).bind(format!("principal:runtime:{run}")).bind(run).bind(format!("harness:{assignment}"))
        .execute(&mut *tx).await?;
    tx.commit().await?;
    let header = "X-Galaris-Run-Context";
    let granted = || list(token).header(header, &context);
    let listed = response(granted(), StatusCode::OK).await;
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 4);
    let public_call = || {
        modern(
            &client,
            &url,
            token,
            "tools/call",
            json!({"name":"agent_get","arguments":{"agent_id":agent}}),
        )
        .header(header, &context)
    };
    assert_eq!(
        response(public_call(), StatusCode::OK).await["result"]["isError"],
        false
    );
    assert_eq!(
        list(&visible)
            .header(header, &context)
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        list(token)
            .header(header, "synthetic-forgery")
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        granted().header(header, &context).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE public.agent_harnesses SET revision=revision+1 WHERE id=$1")
        .bind(assignment)
        .execute(&pool)
        .await?;
    assert_eq!(public_call().send().await?.status(), StatusCode::FORBIDDEN);
    sqlx::query("UPDATE public.agent_harnesses SET revision=1 WHERE id=$1")
        .bind(assignment)
        .execute(&pool)
        .await?;
    // The external runtime may retain its HTTP client after its work changes.
    // Re-read the current objective, attempt and lease on each tool request.
    let work = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    let lease = Uuid::new_v4();
    sqlx::query("INSERT INTO public.work
        (id,label,objective,ai,cost,agent_id,status,lease_owner,lease_token,lease_expires_at)
        VALUES ($1,'Synthetic','Réunion',true,0,$2,'EXEC','synthetic-worker',$3,now()+interval '10 minutes')")
        .bind(work).bind(agent).bind(lease).execute(&pool).await?;
    sqlx::query(
        "INSERT INTO public.work_attempts
        (id,work_id,attempt_number,phase,status,worker_id,lease_token)
        VALUES ($1,$2,1,'EXEC','CLAIMED','synthetic-worker',$3)",
    )
    .bind(attempt)
    .bind(work)
    .bind(lease)
    .execute(&pool)
    .await?;
    let signature = sign(&format!(
        r#"{{"configuration":{{}},"context":{{"effort":"standard","objective":"Réunion","work_id":"{work}"}}}}"#
    ));
    sqlx::query("UPDATE public.runtime_run_grants SET context_key=$1,attempt_key=$2,context_fingerprint=$3 WHERE run_key=$4")
        .bind(format!("work:{work}")).bind(attempt).bind(signature).bind(run).execute(&pool).await?;
    assert_eq!(
        response(public_call(), StatusCode::OK).await["result"]["isError"],
        false
    );
    let mut tx = pool.begin().await?;
    let requester:i32=sqlx::query_scalar("UPDATE public.work w SET requester_user_id=a.user_id FROM public.agents a WHERE w.id=$1 AND w.agent_id=a.id RETURNING a.user_id").bind(work).fetch_one(&mut *tx).await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("rt-{}", &tag[..12]))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(requester)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='DOCUMENT_ACCESS'").bind(role).execute(&mut *tx).await?;
    let files:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='file_sharing' RETURNING id").bind(agent).fetch_one(&mut *tx).await?;
    let mut uris = vec![];
    let other_work = Uuid::new_v4();
    sqlx::query("INSERT INTO public.work(id,label,objective,ai,cost,agent_id,status) VALUES ($1,'Other','Separate',true,0,$2,'EXEC')")
        .bind(other_work).bind(agent).execute(&mut *tx).await?;
    for (task, entry) in [(work, "Local"), (other_work, "Other")] {
        let (data, _) = crate::app::document::work_files::data::create(
            &mut tx,
            agent,
            task,
            Uuid::new_v4(),
            json!({"path":"data://","name":entry,"content":json!([entry]).to_string()}),
        )
        .await?;
        uris.push(data["uri"].clone());
    }
    tx.commit().await?;
    let read = |uri: &Value| {
        modern(
            &client,
            &url,
            token,
            "tools/call",
            json!({"name":"file_read","arguments":{"uri":uri}}),
        )
        .header(header, &context)
    };
    let menu = response(granted(), StatusCode::OK).await;
    assert!(
        menu["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["name"] == "file_read"),
        "{menu}"
    );
    let unrelated = json!(format!("galaris://work/{other_work}"));
    let denied = response(read(&unrelated), StatusCode::OK).await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    let file = response(read(&uris[0]), StatusCode::OK).await;
    assert_eq!(file["result"]["isError"], false, "{file}");
    assert!(
        file["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Local"),
        "{file}"
    );
    let other = response(read(&uris[1]), StatusCode::OK).await;
    assert_eq!(other["result"]["isError"], true, "{other}");
    assert!(!other.to_string().contains("Other"));
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&pool)
        .await?;
    assert_eq!(
        response(read(&uris[0]), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='DOCUMENT_ACCESS'").bind(role).execute(&pool).await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(files)
        .execute(&pool)
        .await?;
    assert_eq!(
        response(read(&uris[0]), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("UPDATE public.work SET objective='changed' WHERE id=$1")
        .bind(work)
        .execute(&pool)
        .await?;
    assert_eq!(public_call().send().await?.status(), StatusCode::FORBIDDEN);
    sqlx::query("UPDATE public.work SET objective='Réunion',lease_expires_at=now()-interval '1 second' WHERE id=$1")
        .bind(work).execute(&pool).await?;
    assert_eq!(public_call().send().await?.status(), StatusCode::FORBIDDEN);
    sqlx::query("UPDATE public.work SET lease_expires_at=now()+interval '10 minutes' WHERE id=$1")
        .bind(work)
        .execute(&pool)
        .await?;
    assert_eq!(granted().send().await?.status(), StatusCode::OK);
    sqlx::query(
        "UPDATE public.runtime_run_grants SET context_fingerprint='changed' WHERE run_key=$1",
    )
    .bind(run)
    .execute(&pool)
    .await?;
    assert_eq!(granted().send().await?.status(), StatusCode::FORBIDDEN);
    let changed = system::rotate_system_token(&pool, agent, &key)
        .await
        .unwrap();
    assert!(token != &changed);
    assert_eq!(list(token).send().await?.status(), StatusCode::UNAUTHORIZED);
    sqlx::query(
        "UPDATE public.agent_mcp_tokens SET token_encrypted=$2 WHERE agent_id=$1 AND hidden",
    )
    .bind(agent)
    .bind(key.encrypt("wrong-secret"))
    .execute(&pool)
    .await?;
    assert!(
        system::ensure_system_token(&pool, agent, &key)
            .await
            .is_err()
    );
    assert_eq!(system::revoke_system_tokens(&pool, agent).await.unwrap(), 1);
    assert_eq!(system::revoke_system_tokens(&pool, agent).await.unwrap(), 0);
    assert_eq!(
        list(&changed).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(list(&visible).send().await?.status(), StatusCode::OK);
    server.abort();
    Ok(())
}
