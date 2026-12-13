//! A synthetic Process dataset is a private Data document. No admission,
//! file download or simulation happens when storing a reference.
use super::*;
use uuid::Uuid;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid synthetic cases or invocation key.");
type Tx<'a> = Transaction<'a, Postgres>;

fn key(agent: i32, args: &Value) -> Result<String, InferenceError> {
    let value = args["invocation_key"].as_str().ok_or(INVALID)?.trim();
    if value.is_empty() {
        return Err(INVALID);
    }
    Ok(format!("lab-process-dataset:{agent}:{value}"))
}
fn content(args: &Value) -> Result<String, InferenceError> {
    let mut cases = args["cases"]
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or(INVALID)?
        .clone();
    for case in &mut cases {
        let fields = case.as_object_mut().ok_or(INVALID)?;
        fields.entry("expected").or_insert(Value::Null);
        fields.entry("responses").or_insert(json!({}));
        for file in fields
            .entry("files")
            .or_insert(json!([]))
            .as_array_mut()
            .ok_or(INVALID)?
        {
            let f = file.as_object_mut().ok_or(INVALID)?;
            f.entry("description").or_insert(json!(""));
            f.entry("slot").or_insert(Value::Null);
        }
        if fields.get("simulation_context").is_some_and(Value::is_null) {
            fields.remove("simulation_context");
        }
        if let Some(ctx) = fields
            .get_mut("simulation_context")
            .and_then(Value::as_object_mut)
        {
            for name in ["start_event_id", "expected_error"] {
                ctx.entry(name).or_insert(Value::Null);
            }
            for event in ctx
                .entry("events")
                .or_insert(json!({}))
                .as_object_mut()
                .ok_or(INVALID)?
                .values_mut()
            {
                event
                    .as_object_mut()
                    .ok_or(INVALID)?
                    .entry("boundary_id")
                    .or_insert(Value::Null);
            }
        }
    }
    Ok(operation::serialized(
        &json!({"synthetic":true,"cases":cases}),
    ))
}
pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
    prior: Option<&Value>,
) -> Result<Value, InferenceError> {
    let proof = destination(tx, agent, args, prior).await?;
    if prior.is_none() {
        content(args)?;
    }
    Ok(proof)
}

pub(super) async fn destination(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Value,
    prior: Option<&Value>,
) -> Result<Value, InferenceError> {
    let creation = key(agent, args)?;
    let saved:Option<(Uuid,i32,bool)>=sqlx::query_as("SELECT id,revision,coalesce(owner_agent_id=$2 AND owner_user_id IS NULL AND deleted_at IS NULL AND document_format='data',false) FROM documents WHERE creation_key=$1 FOR SHARE")
        .bind(&creation).bind(agent).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    match (saved, prior) {
        (Some((id, rev, true)), Some(p))
            if p["dataset_id"] == json!(id) && p["revision"] == rev =>
        {
            Ok(json!({"eligible":true,"id":id,"revision":rev}))
        }
        (None, None) => {
            if args["title"].as_str().is_none_or(|s| s.trim().is_empty()) {
                return Err(INVALID);
            }
            Ok(json!({"eligible":true}))
        }
        _ => Err(InferenceError::Forbidden),
    }
}
pub(super) async fn create(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Option<Uuid>,
    args: &Value,
) -> Result<Value, InferenceError> {
    let response = crate::app::document::work_files::data::create_synthetic(
        tx,
        agent,
        work,
        key(agent, args)?,
        &args["title"],
        content(args)?,
    )
    .await?;
    let uri = response["uri"].as_str().ok_or(InferenceError::Storage)?;
    Ok(
        json!({"dataset_id":uri.strip_prefix("data://").ok_or(InferenceError::Storage)?,"dataset_uri":uri,"revision":response["revision"]}),
    )
}
