//! Agent generation uses the same model selection and validation as the editor.
use super::*;
use crate::app::harness::contracts::InferenceError;
type Tx<'a> = Transaction<'a, Postgres>;
const DENY: InferenceError = InferenceError::Forbidden;
fn error(e: ApiError) -> InferenceError {
    if e.status().is_client_error() {
        DENY
    } else {
        InferenceError::Storage
    }
}

pub(crate) struct Plan {
    user: i32,
    input: Input,
    source: (i32, i32, i32),
    model: Value,
    effort: Value,
    xml: String,
}

pub(in crate::app::lab) async fn visible(
    db: &mut PgConnection,
    agent: i32,
    id: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT EXISTS(SELECT FROM ({}) v WHERE v.id=$1 AND v.bpmn_xml IS NOT NULL)",
        process::definition_read_sql()
    ))
    .bind(id)
    .bind(None::<i32>)
    .bind(false)
    .bind(agent)
    .bind(false)
    .fetch_one(db)
    .await
}

pub(in crate::app::lab) async fn prepare(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    args: &Value,
) -> Result<Plan, InferenceError> {
    let mut args = args.clone();
    args["agent_id"] = json!(agent);
    let input: Input = serde_json::from_value(args).map_err(|_| DENY)?;
    if !(1..=20).contains(&input.count)
        || input.title.trim().is_empty()
        || input.instructions.chars().count() > 6000
    {
        return Err(DENY);
    }
    if !authorize::lock_any(tx, user, None, &["PROCESS_READ", "PROCESS_ADMIN"])
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return Err(DENY);
    }
    let (selected, effort) = profile(tx, user, false, agent)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(DENY)?;
    let (id, revision, xml): (i32, i32, String) = sqlx::query_as(
        "SELECT id,revision,bpmn_xml FROM public.process_definitions
        WHERE code=$1 AND deleted_at IS NULL AND bpmn_xml IS NOT NULL AND NOT archived FOR SHARE",
    )
    .bind(&input.code)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(DENY)?;
    let source = (id, revision, agent);
    let selected = selected.ok_or(DENY)?;
    if !visible(tx, agent, id)
        .await
        .map_err(|_| InferenceError::Storage)?
        || !current(tx, user, None, source, selected)
            .await
            .map_err(|_| InferenceError::Storage)?
    {
        return Err(DENY);
    }
    let model = runs::generation_model(tx, Some(selected), &HeaderMap::new())
        .await
        .map_err(error)?;
    Ok(Plan {
        user,
        input,
        source,
        model,
        effort: json!(normalized_profile_effort(effort.as_deref())),
        xml,
    })
}

impl Plan {
    pub(in crate::app::lab) fn proof(&self) -> Value {
        json!({"eligible":true,"manager":self.user,"source":self.source,"effort":self.effort,
            "model":crate::app::lab::datasets::commands::restore::fingerprint(&self.model)})
    }
    pub(crate) async fn execute(
        self,
        state: &AppState,
        approval: Uuid,
    ) -> Result<Value, InferenceError> {
        let graph = tokio::task::spawn_blocking(move || process::compiled_definition(&self.xml))
            .await
            .map_err(|_| InferenceError::Storage)?
            .and_then(|mut data| data.get_mut("graph").map(Value::take))
            .filter(Value::is_object)
            .ok_or(DENY)?;
        let prompt =
            json!({"count":self.input.count,"instructions":self.input.instructions,"graph":graph})
                .to_string();
        let cases = worker::interactive::delegated_process(
            state,
            self.user,
            approval,
            &self.model,
            &self.effort,
            self.source,
            SYSTEM,
            &prompt,
            &schema(),
            |mut output| {
                normalize_cases(output.get_mut("cases").map(Value::take).unwrap_or_default())
                    .map(Value::Array)
                    .map_err(|_| "Invalid synthetic cases".to_owned())
            },
        )
        .await
        .map_err(error)?;
        if cases
            .as_array()
            .is_none_or(|items| items.len() != self.input.count)
        {
            return Err(DENY);
        }
        Ok(cases)
    }
}
