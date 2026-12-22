//! A visible principal must obtain one approval before enqueueing paid work.
use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    role: i32,
    session: &str,
    approvals: &str,
    remember: bool,
) -> Result<(), sqlx::Error> {
    let root = crate::core::storage::configured_file_root()
        .filter(|r| r.starts_with(std::env::temp_dir()))
        .expect("MCP generation approvals require the isolated test file store");
    let store:Uuid=sqlx::query_scalar("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id").fetch_one(pool).await?;
    std::fs::create_dir_all(&root)?;
    if !root.join(".store-uuid").exists() {
        std::fs::write(root.join(".store-uuid"), store.to_string())?;
    }
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('file_sharing','File Sharing','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await?;
    let files:i32=sqlx::query_scalar("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='file_sharing' RETURNING id")
        .bind(agent).fetch_one(pool).await?;
    let granted:Option<i32>=sqlx::query_scalar("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='FILE_EDIT' ON CONFLICT DO NOTHING RETURNING privilege_id").bind(role).fetch_optional(pool).await?;
    let old: Option<i32> = sqlx::query_scalar("SELECT profile_id FROM agents WHERE id=$1")
        .bind(agent)
        .fetch_one(pool)
        .await?;
    let marker = Uuid::new_v4().to_string();
    let provider:i32=sqlx::query_scalar("INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key,is_active)
        VALUES($1,'elevenlabs','elevenlabs','http://127.0.0.1:9/v1','synthetic-only',true) RETURNING id")
        .bind(&marker).fetch_one(pool).await?;
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,cost_per_input_token)
        VALUES($1,$2,'eleven_text_to_sound_v2','Synthetic sound','sound_generation',1) RETURNING id",
    )
    .bind(provider)
    .bind(&marker)
    .fetch_one(pool)
    .await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at,sound_generation_llm_id)
        VALUES($1,'Synthetic sound',now(),now(),$2) RETURNING id",
    )
    .bind(&marker)
    .bind(model)
    .fetch_one(pool)
    .await?;
    sqlx::query("UPDATE agents SET profile_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(profile)
        .execute(pool)
        .await?;
    let listed = response(
        modern(client, url, token, "tools/list", json!({})),
        StatusCode::OK,
    )
    .await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .any(|t| t["name"] == "sound_generate" && t["annotations"]["readOnlyHint"] == false)
    );
    assert!(
        !tools
            .iter()
            .any(|t| t["name"] == "video_generate" || t["name"] == "music_generate")
    );
    let retired = response(
        legacy(client, url, token, "tools/call", json!({
            "name":"video_generate",
            "arguments":{"prompt":"Synthetic sky","destination":"file://"}
        })),
        StatusCode::OK,
    )
    .await;
    assert_eq!(retired["result"]["isError"], true, "{retired}");
    assert!(retired["result"]["_meta"]["galaris.authorization/v1"].is_null());
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM service_action_authorizations
                       WHERE agent_id=$1 AND capability_name='video_generate')",
    )
    .bind(agent)
    .fetch_one(pool)
    .await?);
    let call = |args: Value, meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"sound_generate","arguments":args,"_meta":meta}),
        )
    };
    let args = json!({"prompt":"Distant thunder","destination":"file://","duration":5,"loop":true,"invocation_key":marker});
    for (field, bad) in [
        ("destination", json!("file://missing")),
        ("duration", json!(0)),
        ("model", json!("override")),
    ] {
        let mut invalid = args.clone();
        invalid[field] = bad;
        let result = response(call(invalid, json!({})), StatusCode::OK).await;
        assert_eq!(result["result"]["isError"], true, "{result}");
        assert!(result["result"]["_meta"]["galaris.authorization/v1"].is_null());
    }
    let pending = response(call(args.clone(), json!({})), StatusCode::OK).await;
    let meta = &pending["result"]["_meta"];
    assert_eq!(
        meta["galaris.authorization/v1"]["status"], "pending",
        "{pending}"
    );
    let ticket: Uuid =
        serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
    let retry = response(
        call(
            args.clone(),
            json!({"galaris.execution/v1":{"operation_id":Uuid::new_v4()}}),
        ),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        retry["result"]["_meta"]["galaris.authorization/v1"]["request_id"],
        json!(ticket)
    );
    let count = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM multimedia_generations WHERE agent_id=$1 AND idempotency_key=$2",
        )
        .bind(agent)
        .bind(format!("sound_generate:{marker}"))
        .fetch_one(pool)
    };
    assert_eq!(count().await?, 0);
    let approve = client
        .post(format!("{approvals}/{ticket}/answer"))
        .bearer_auth(session)
        .json(&json!({"approved":true,"remember":remember}));
    assert_eq!(response(approve, StatusCode::OK).await["accepted"], true);
    // The operator approved one provider binding and its current rates.
    sqlx::query("UPDATE llms SET cost_per_input_token=4 WHERE id=$1")
        .bind(model)
        .execute(pool)
        .await?;
    let repriced = response(call(args.clone(), meta.clone()), StatusCode::OK).await;
    assert_eq!(repriced["result"]["isError"], true, "{repriced}");
    assert_eq!(count().await?, 0);
    sqlx::query("UPDATE llms SET cost_per_input_token=1 WHERE id=$1")
        .bind(model)
        .execute(pool)
        .await?;
    let mut changed = args.clone();
    changed["duration"] = json!(7);
    assert_eq!(
        response(call(changed, meta.clone()), StatusCode::OK).await["result"]["isError"],
        true
    );
    assert_eq!(count().await?, 0);
    let queued = response(call(args.clone(), meta.clone()), StatusCode::OK).await;
    let receipt = &queued["result"]["structuredContent"];
    assert_eq!(receipt["status"], "queued", "{queued}");
    assert_eq!(receipt["generation_id"], receipt["run_id"]);
    assert!(receipt.get("callback_token").is_none());
    let run: Uuid = serde_json::from_value(receipt["run_id"].clone()).unwrap();
    for metadata in [meta.clone(), json!({})] {
        let replay = response(call(args.clone(), metadata), StatusCode::OK).await;
        assert_eq!(
            replay["result"]["structuredContent"]["run_id"],
            json!(run),
            "{replay}"
        );
    }
    assert_eq!(count().await?, 1);
    let valid:bool=sqlx::query_scalar("SELECT a.status='executing' AND a.dispatch_expected AND a.dispatch_claimed_at IS NULL
        AND a.deferred_payload_fingerprint IS NOT NULL AND g.dispatch->>'authorization_permit'=a.id::text
        AND g.input->'request'->>'model'='eleven_text_to_sound_v2' AND g.work_id IS NULL
        FROM service_action_authorizations a CROSS JOIN multimedia_generations g WHERE a.id=$1 AND g.id=$2")
        .bind(ticket).bind(run).fetch_one(pool).await?;
    assert!(valid);
    if remember {
        let mut next = args.clone();
        next["invocation_key"] = json!(Uuid::new_v4());
        let reply = response(call(next, json!({})), StatusCode::OK).await;
        let next_run = &reply["result"]["structuredContent"];
        assert_eq!(next_run["status"], "queued", "{reply}");
        let other: Uuid = serde_json::from_value(next_run["run_id"].clone()).unwrap();
        assert_ne!(other, run);
        let permit: Uuid = sqlx::query_scalar(
            "SELECT a.id FROM multimedia_generations g JOIN service_action_authorizations a
                ON g.dispatch->>'authorization_permit'=a.id::text
             WHERE g.id=$1 AND a.agent_id=$2 AND a.decision_source='policy'
               AND a.mode='enabled' AND a.policy_source='connection'
               AND a.interaction_id IS NULL AND a.dispatch_expected",
        )
        .bind(other)
        .bind(agent)
        .fetch_one(pool)
        .await?;
        sqlx::query("DELETE FROM multimedia_generations WHERE id=$1")
            .bind(other)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1")
            .bind(permit)
            .execute(pool)
            .await?;
    }
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(files)
        .execute(pool)
        .await?;
    let revoked = response(call(args, meta.clone()), StatusCode::OK).await;
    assert_eq!(revoked["result"]["isError"], true, "{revoked}");
    assert!(revoked["result"]["structuredContent"].is_null());
    assert_eq!(count().await?, 1);
    sqlx::query("DELETE FROM multimedia_generations WHERE id=$1")
        .bind(run)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1")
        .bind(ticket)
        .execute(pool)
        .await?;
    sqlx::query("UPDATE agents SET profile_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(old)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM llm_profiles WHERE id=$1")
        .bind(profile)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM llms WHERE id=$1")
        .bind(model)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM llm_providers WHERE id=$1")
        .bind(provider)
        .execute(pool)
        .await?;
    if let Some(grant) = granted {
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id=$2")
            .bind(role)
            .bind(grant)
            .execute(pool)
            .await?;
    }
    Ok(())
}
