use super::*;
use sha2::{Digest, Sha256};

pub(in crate::app::lab) mod delegated;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::app::lab) struct CampaignStart {
    agent_id: i32,
    code: String,
    #[serde(alias = "dataset_document_id")]
    dataset_id: Uuid,
    title: String,
    invocation_key: String,
    #[serde(default)]
    mode: Mode,
}

#[derive(Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Live,
    Simulation,
}

fn invalid(message: &str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

pub(super) async fn managed(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
) -> Result<(), ApiError> {
    let global =
        authorize::lock_any(tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    sqlx::query(
        "SELECT id FROM agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE",
    )
    .bind(agent)
    .bind(actor.user.id)
    .bind(global)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "Agent not found in the current management scope.",
        )
    })?;
    Ok(())
}

pub(in crate::app::lab) async fn start<const SCHEDULED: bool>(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<CampaignStart>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut tx = state.pool.begin().await?;
    crate::core::user::lock_account_sharing(&mut tx).await?;
    actor
        .lock_grant(&mut tx, &headers, &["PROCESS_EVALUATION_EDIT"])
        .await?;
    let launch = &["PROCESS_LAUNCH", "PROCESS_ADMIN"];
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, launch).await? {
        return Err(authorize::missing_privileges(&headers, launch));
    }
    let Json(input) = body.map_err(|_| invalid("Invalid campaign"))?;
    if input.agent_id <= 0
        || !(1..=300).contains(&input.title.chars().count())
        || !(1..=200).contains(&input.invocation_key.chars().count())
        || [&input.code, &input.title, &input.invocation_key]
            .iter()
            .any(|s| s.contains('\0'))
    {
        return Err(invalid("Invalid campaign"));
    }
    managed(&mut tx, &actor, input.agent_id).await?;
    let content = crate::app::document::data_lifecycle::source_content(
        &mut tx,
        &actor,
        input.dataset_id,
        true,
    )
    .await?;
    let revision: i32 = sqlx::query_scalar("SELECT revision FROM documents WHERE id=$1")
        .bind(input.dataset_id)
        .fetch_one(&mut *tx)
        .await?;
    let snapshot = prepare(&input, &content, revision)?;
    let id = admit::<SCHEDULED>(&mut tx, &actor, &input, snapshot, false).await?;
    let response = report(&mut tx, id, input.agent_id, 1, 50, 0).await?;
    tx.commit().await?;
    Ok((StatusCode::ACCEPTED, Json(response)))
}

fn prepare(input: &CampaignStart, content: &str, revision: i32) -> Result<Value, ApiError> {
    let mut cases = synthetic_cases(content)?;
    // The historical digest omits empty responses and the default live mode.
    for case in &mut cases {
        if case["responses"].as_object().is_some_and(|r| r.is_empty()) {
            case.as_object_mut()
                .expect("normalized case")
                .remove("responses");
        }
        if input.mode == Mode::Simulation && case["files"] != json!([]) {
            return Err(invalid(
                "A simulated case uses synthetic values in responses instead of live files",
            ));
        }
        if input.mode == Mode::Live
            && (!case["responses"].is_null() || !case["simulation_context"].is_null())
        {
            return Err(invalid(
                "Synthetic activity responses require simulation mode",
            ));
        }
    }
    let mut snapshot = json!({"code":input.code,"dataset":input.dataset_id,"revision":revision});
    snapshot["cases"] = Value::Array(cases);
    if input.mode == Mode::Simulation {
        snapshot["mode"] = json!("simulation");
    }
    Ok(snapshot)
}

async fn admit<const SCHEDULED: bool>(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    input: &CampaignStart,
    snapshot: Value,
    delegated: bool,
) -> Result<Uuid, ApiError> {
    let mode = snapshot["mode"].as_str().unwrap_or("live");
    let digest = crate::app::lab::datasets::commands::restore::fingerprint(&snapshot);
    let key = Sha256::digest(format!(
        "lab-process:{}:{}",
        input.agent_id, input.invocation_key
    ));
    let lock = i64::from_be_bytes(key[..8].try_into().expect("digest prefix"));
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock)
        .execute(&mut **tx)
        .await?;
    let existing: Option<(Uuid, String, bool)> = sqlx::query_as(
        "SELECT id,fingerprint,deleted_at IS NULL FROM lab_process_campaigns
         WHERE owner_agent_id=$1 AND invocation_key=$2 FOR SHARE",
    )
    .bind(input.agent_id)
    .bind(&input.invocation_key)
    .fetch_optional(&mut **tx)
    .await?;
    let id = if let Some((id, previous, active)) = existing {
        if previous != digest || !active {
            return Err(invalid(
                "This invocation key belongs to different campaign inputs",
            ));
        }
        id
    } else {
        if !SCHEDULED {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Lab scheduler unavailable",
            ));
        }
        if input.mode == Mode::Live
            && snapshot["cases"]
                .as_array()
                .is_some_and(|cases| cases.iter().any(|case| case["files"] != json!([])))
        {
            return Err(invalid(
                "Live campaign file inputs are unavailable on this server",
            ));
        }
        Box::pin(crate::app::process::lab_definition(
            tx,
            actor,
            &input.code,
        ))
        .await?;
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO lab_process_campaigns
            (id,owner_agent_id,owner_user_id,dataset_document_id,process_code,title,invocation_key,
             fingerprint,execution_profile,created_by,updated_by)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$3,$3)",
        )
        .bind(id)
        .bind(input.agent_id)
        .bind(actor.user.id)
        .bind(input.dataset_id)
        .bind(&input.code)
        .bind(&input.title)
        .bind(&input.invocation_key)
        .bind(digest)
        .bind(json!({"mode":mode,"http_role_id":actor.role_id,"delegated":delegated}))
        .execute(&mut **tx)
        .await?;
        sqlx::query("INSERT INTO lab_process_cases
            (id,campaign_id,position,input,expected,files,responses,simulation_context,created_by,updated_by)
            SELECT gen_random_uuid(),$1,ordinality-1,c->'input',c->'expected',c->'files',
             coalesce(c->'responses','{}'::jsonb),c->'simulation_context',$2,$2
            FROM jsonb_array_elements($3) WITH ORDINALITY AS cases(c,ordinality)")
            .bind(id).bind(actor.user.id).bind(&snapshot["cases"]).execute(&mut **tx).await?;
        crate::core::websocket::notify(tx, crate::app::lab::scheduler::CAMPAIGNS, None, json!({"id": id})).await?;
        id
    };
    Ok(id)
}
