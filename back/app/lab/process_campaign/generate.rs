//! Generate synthetic inputs from the authorized saved graph. No process runs
//! or links to editor simulations are created by this endpoint.
use super::*;
use crate::app::{
    lab::{datasets::runs, worker},
    llm::profile_selection::{lock_current_profile_id, lock_tier},
    process,
};
use sqlx::{Connection, PgConnection};

#[cfg(test)]
mod tests;

pub(in crate::app::lab) mod delegated;

const SYSTEM: &str = "Generate entirely invented initial JSON data matching the workflow profile. For galaris.bpmn/v2, honor the root graph's variables registry: supply only names selected in the root Start node's inputs, never all declared variables, each as a {type, value} envelope, including nested array/object elements. Defaults apply at launch; omitted variables without defaults stay uninitialized. Do not invent reference identities or accessible files. Expected outputs contain only initialized selected process outputs using the same typed contract. For v1 use ordinary JSON. Never use production data, secrets or real identities. Expected outputs are optional human-reviewable exact checks, never claims of truth. Do not invent API responses or mocks.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::app::lab) struct Input {
    agent_id: i32,
    code: String,
    title: String,
    invocation_key: String,
    #[serde(default)]
    instructions: String,
    #[serde(default = "default_count")]
    count: usize,
}

fn default_count() -> usize {
    8
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

async fn profile(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    agent: i32,
) -> Result<Option<(Option<i32>, Option<String>)>, sqlx::Error> {
    let owner = (!global).then_some(user);
    let Some(profile) = crate::app::agent::lock_profile_in(db, agent, owner).await? else {
        return Ok(None);
    };
    let id = match profile {
        Some(id) => Some(id),
        None => lock_current_profile_id(db).await?,
    };
    Ok(Some(lock_tier(db, id, "high").await?))
}

/// Each physical admission and the final publication recheck both the
/// selected agent's model and the human's access to this exact revision.
pub(in crate::app::lab) async fn current(
    db: &mut PgConnection,
    user: i32,
    role: Option<i32>,
    (id, revision, agent): (i32, i32, i32),
    model: i32,
) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin().await?;
    let grants = authorize::lock_granted_codes_in(
        &mut tx,
        user,
        role,
        &["AGENT_MANAGE_ALL", "PROCESS_ADMIN"],
    )
    .await?;
    let global = grants.contains("AGENT_MANAGE_ALL");
    let admin = grants.contains("PROCESS_ADMIN");
    if !matches!(profile(&mut tx,user,global,agent).await?, Some((Some(selected),_)) if selected == model)
    {
        return Ok(false);
    }
    let visible = process::lock_visible_revision(&mut tx, user, global, admin, id, revision).await?;
    tx.commit().await?;
    Ok(visible)
}

fn schema() -> &'static Value {
    static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
        let contract = &crate::app::lab::catalogue::PROCESS_DATASET;
        json!({"$defs":contract["$defs"],"type":"object","required":["cases"],
            "properties":{"cases":contract["properties"]["cases"]}})
    });
    &SCHEMA
}

pub(in crate::app::lab) async fn generate(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Input>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let malformed = || invalid("Invalid synthetic Dataset request");
    let Json(input) = body.map_err(|_| malformed())?;
    if input.agent_id <= 0
        || !(1..=20).contains(&input.count)
        || !(1..=300).contains(&input.title.chars().count())
        || !(1..=200).contains(&input.invocation_key.chars().count())
        || input.instructions.chars().count() > 6000
        || input.invocation_key.contains('\0')
        || input.title.contains('\0')
        || input.code.contains('\0')
    {
        return Err(malformed());
    }
    let (mut tx, global) = editor_transaction(&state, &actor, &headers).await?;
    let (selected, effort) = profile(&mut tx, actor.user.id, global, input.agent_id)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                "Agent not found in the current management scope.",
            )
        })?;
    let (id, revision, xml) =
        process::lab_source(&mut tx, &actor, &input.code, global, false, true).await?;
    let source = (id, revision, input.agent_id);
    let selected = selected
        .ok_or_else(|| invalid("Configure a Lab model before generating synthetic inputs"))?;
    let model = runs::generation_model(&mut tx, Some(selected), &headers).await?;
    tx.commit().await?;
    let graph = tokio::task::spawn_blocking(move || process::compiled_definition(&xml))
        .await
        .map_err(|_| ApiError::internal())?
        .and_then(|mut data| data.get_mut("graph").map(Value::take))
        .filter(Value::is_object)
        .ok_or_else(|| invalid("Invalid process definition"))?;
    let prompt =
        json!({"count":input.count,"instructions":input.instructions,"graph":graph}).to_string();
    let effort = json!(effort);
    let (cases, _) = worker::generate_process(
        &state,
        &actor,
        &model,
        &effort,
        source,
        SYSTEM,
        &prompt,
        schema(),
        |mut output| {
            normalize_cases(output.get_mut("cases").map(Value::take).unwrap_or_default())
                .map(Value::Array)
                .map_err(|_| "Invalid synthetic cases".to_owned())
        },
    )
    .await?;
    let cases = cases
        .as_array()
        .filter(|v| v.len() == input.count)
        .ok_or_else(|| invalid("Synthetic generation did not return the requested case count"))?;
    let content = synthetic_content(cases);
    let (mut tx, _) = editor_transaction(&state, &actor, &headers).await?;
    if !current(&mut tx, actor.user.id, actor.role_id, source, selected).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Lab source changed during generation",
        ));
    }
    save(
        tx,
        &actor,
        input.agent_id,
        &input.invocation_key,
        &input.title,
        &content,
        None,
    )
    .await
}
