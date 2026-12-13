//! Campaigns are visible to the owning user or a current manager of the owning agent.
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::sync::LazyLock;
use uuid::Uuid;
pub(super) mod generate;
pub(super) use generate::{current, generate};
pub(super) mod start;
pub(super) mod worker;
pub(super) use start::start;

#[derive(Deserialize)]
pub(super) struct Pagination {
    page: Option<i64>,
    page_size: Option<i64>,
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Lab process campaign not found")
}

async fn access(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Transaction<'static, Postgres>, Option<i32>), ApiError> {
    let lab = &["PROCESS_EVALUATION_ACCESS", "PROCESS_EVALUATION_EDIT"];
    let process = &["PROCESS_READ", "PROCESS_ADMIN"];
    let (mut tx, owner) = super::work::read_scope(state, actor, headers, lab).await?;
    if !authorize::check_any_in(&mut *tx, actor, process).await? {
        return Err(authorize::missing_privileges(headers, process));
    }
    Ok((tx, owner))
}

#[derive(Deserialize)]
pub(super) struct TestsQuery {
    code: String,
    page: Option<i64>,
    page_size: Option<i64>,
}

pub(super) async fn editor_tests(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<TestsQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, owner) = access(&state, &actor, &headers).await?;
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid Lab test query");
    let Query(params) = query.map_err(|_| invalid())?;
    let page = params.page.unwrap_or(1);
    let limit = params.page_size.unwrap_or(50);
    if page < 1 || !(1..=500).contains(&limit) {
        return Err(invalid());
    }
    let offset = (page - 1).checked_mul(limit).ok_or_else(invalid)?;
    let id = definition(&mut tx, &actor, &params.code, owner.is_none(), false).await?;
    let result = sqlx::query_scalar::<_, Value>(&format!(
        "WITH visible AS MATERIALIZED (
             SELECT candidate.id,candidate.title FROM (
                 SELECT d.id,d.title,d.document_format,d.owner_user_id,d.owner_agent_id,d.share_id,
                        d.read_only,s.global_access,s.group_access,false AS orphan_process
                 FROM public.lab_process_tests t JOIN public.documents d ON d.id=t.dataset_document_id
                 JOIN public.share_configs s ON s.id=d.share_id
                 WHERE t.process_id=$1 AND d.deleted_at IS NULL AND d.document_format='data'
                   AND d.content IS NOT NULL AND s.deleted_at IS NULL AND s.resource_kind='document'
             ) candidate JOIN LATERAL ({}) acl ON acl.allowed
         )
         SELECT jsonb_build_object('total',(SELECT count(*) FROM visible),
            'items',coalesce((SELECT jsonb_agg(p ORDER BY lower(p.title),p.id)
                             FROM (SELECT id,title FROM visible ORDER BY lower(title),id
                                   LIMIT $7 OFFSET $8) p),'[]'::jsonb))",
        crate::app::document::candidate_read_sql()
    ))
    .bind(id)
    .bind(actor.user.id)
    .bind(None::<i32>)
    .bind(false)
    .bind(owner.is_none())
    .bind(true)
    .bind(limit)
    .bind(offset)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(result))
}

async fn definition(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    code: &str,
    global: bool,
    write: bool,
) -> Result<i32, ApiError> {
    let admin = if write {
        authorize::lock_any(tx, actor.user.id, actor.role_id, &["PROCESS_ADMIN"]).await?
    } else {
        authorize::check_any_in(&mut **tx, actor, &["PROCESS_ADMIN"]).await?
    };
    if write {
        // Wait for concurrent definition and sharing changes before deciding access.
        sqlx::query(
            "SELECT d.id FROM public.process_definitions d
             JOIN public.share_configs c ON c.id=d.share_id
             WHERE d.code=$1 AND d.deleted_at IS NULL FOR SHARE OF d,c",
        )
        .bind(code)
        .fetch_optional(&mut **tx)
        .await?;
    }
    let (id, xml, writable): (i32, Option<String>, bool) = sqlx::query_as(&format!(
        "SELECT d.id,v.bpmn_xml,coalesce(v.can_write,false) FROM public.process_definitions d
         LEFT JOIN ({}) v ON v.id=d.id
         WHERE d.code=$1 AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL",
        crate::app::process::definition_read_sql()
    ))
    .bind(code)
    .bind(actor.user.id)
    .bind(global)
    .bind(None::<i32>)
    .bind(admin)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Process not found"))?;
    let xml =
        xml.ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "Process edit access denied"))?;
    // Validate the envelope here. Executable graph compilation belongs to Process.
    let ns = "http://www.omg.org/spec/BPMN/20100524/MODEL";
    if !roxmltree::Document::parse(&xml).is_ok_and(|doc| {
        let root = doc.root_element();
        root.has_tag_name((ns, "definitions"))
            && root
                .children()
                .any(|child| child.has_tag_name((ns, "process")))
    }) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid BPMN definition",
        ));
    }
    if write && !writable {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Process write access is required to link a test",
        ));
    }
    Ok(id)
}

#[derive(Deserialize)]
pub(super) struct EditorTestLink {
    code: String,
    dataset_id: Uuid,
}

pub(super) async fn link_test(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<EditorTestLink>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, global) = editor_transaction(&state, &actor, &headers).await?;
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Process test link",
        )
    };
    let Json(input) = body.map_err(|_| invalid())?;
    if !(1..=255).contains(&input.code.chars().count()) {
        return Err(invalid());
    }
    let id = definition(&mut tx, &actor, &input.code, global, true).await?;
    let content = crate::app::document::data_lifecycle::source_content(
        &mut tx,
        &actor,
        input.dataset_id,
        true,
    )
    .await?;
    simulations(&content)?;
    attach(&mut tx, id, input.dataset_id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn editor_transaction(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Transaction<'static, Postgres>, bool), ApiError> {
    let mut tx = state.pool.begin().await?;
    crate::core::user::lock_account_sharing(&mut tx).await?;
    actor
        .lock_grant(&mut tx, headers, &["PROCESS_EVALUATION_EDIT"])
        .await?;
    let process = &["PROCESS_READ", "PROCESS_ADMIN"];
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, process).await? {
        return Err(authorize::missing_privileges(headers, process));
    }
    let global =
        authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    Ok((tx, global))
}

async fn attach(
    tx: &mut Transaction<'_, Postgres>,
    process: i32,
    dataset: Uuid,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO public.lab_process_tests(process_id,dataset_document_id) VALUES($1,$2)
         ON CONFLICT(process_id,dataset_document_id) DO NOTHING",
    )
    .bind(process)
    .bind(dataset)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SyntheticInputs {
    agent_id: i32,
    title: String,
    invocation_key: String,
    cases: Value,
    process_code: Option<String>,
}

pub(super) async fn create_dataset(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<SyntheticInputs>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid synthetic Dataset",
        )
    };
    let Json(input) = body.map_err(|_| invalid())?;
    if input.agent_id <= 0
        || !(1..=300).contains(&input.title.chars().count())
        || !(1..=200).contains(&input.invocation_key.chars().count())
        || input.invocation_key.contains('\0')
        || input
            .process_code
            .as_ref()
            .is_some_and(|s| s.contains('\0') || !(1..=255).contains(&s.chars().count()))
    {
        return Err(invalid());
    }
    let cases = normalize_cases(input.cases)?;
    let all_saved = cases
        .iter()
        .all(|case| !case["simulation_context"].is_null());
    let content = synthetic_content(&cases);
    drop(cases);
    let (mut tx, global) = editor_transaction(&state, &actor, &headers).await?;
    sqlx::query(
        "SELECT id FROM public.agents
         WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3) FOR SHARE",
    )
    .bind(input.agent_id)
    .bind(actor.user.id)
    .bind(global)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "Agent not found in the current management scope.",
        )
    })?;
    let process = if let Some(code) = input.process_code {
        let process = definition(&mut tx, &actor, &code, global, true).await?;
        if !all_saved {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Only saved editor simulations can be linked as process tests",
            ));
        }
        Some(process)
    } else {
        None
    };
    save(tx, &actor, input.agent_id, &input.invocation_key, &input.title, &content, process).await
}

async fn save(
    mut tx: Transaction<'_, Postgres>,
    actor: &Actor,
    agent_id: i32,
    invocation_key: &str,
    title: &str,
    content: &str,
    process: Option<i32>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    // The agent scopes the request key. The signed-in human owns the Data.
    let key = format!("lab-process-dataset:{agent_id}:{invocation_key}");
    let (dataset, revision) = crate::app::document::data_lifecycle::create_personal_source(
        &mut tx,
        actor,
        title,
        content,
        &key,
    )
    .await?;
    if let Some(process) = process {
        attach(&mut tx, process, dataset).await?;
    }
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "dataset_id":dataset, "dataset_uri":format!("data://{dataset}"), "revision":revision,
        })),
    ))
}

pub(super) async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(identity): Path<String>,
    query: Result<Query<Pagination>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, owner) = access(&state, &actor, &headers).await?;
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Lab campaign or page",
        )
    };
    let id = identity.parse::<Uuid>().map_err(|_| invalid())?;
    let Query(params) = query.map_err(|_| invalid())?;
    let page = params.page.unwrap_or(1);
    let limit = params.page_size.unwrap_or(50);
    if page < 1 || !(1..=500).contains(&limit) {
        return Err(invalid());
    }
    let offset = (page - 1).checked_mul(limit).ok_or_else(invalid)?;
    let (agent, visible): (i32, bool) = sqlx::query_as(
        "SELECT c.owner_agent_id, $2::integer IS NULL OR c.owner_user_id IS NOT DISTINCT FROM $2
            OR EXISTS (SELECT FROM agents a
                WHERE a.id=c.owner_agent_id AND a.user_id=$2 AND a.deleted_at IS NULL)
         FROM lab_process_campaigns c WHERE c.id=$1 AND c.deleted_at IS NULL",
    )
    .bind(id)
    .bind(owner)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(missing)?;
    if !visible {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Campaign access denied",
        ));
    }
    let response = report(&mut tx, id, agent, page, limit, offset).await?;
    tx.commit().await?;
    Ok(Json(response))
}

async fn report(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    agent: i32,
    page: i64,
    limit: i64,
    offset: i64,
) -> Result<Value, ApiError> {
    let mut report: Value = sqlx::query_scalar(include_str!("process_campaign.sql"))
        .bind(id)
        .bind(agent)
        .bind(limit)
        .bind(offset)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(missing)?;
    report["page"] = json!(page);
    report["page_size"] = json!(limit);
    Ok(report)
}

pub(super) async fn cancel<const COEXIST: bool>(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(identity): Path<String>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut tx = state.pool.begin().await?;
    actor
        .lock_grant(&mut tx, &headers, &["PROCESS_EVALUATION_EDIT"])
        .await?;
    let launch = &["PROCESS_LAUNCH", "PROCESS_ADMIN"];
    if !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, launch).await? {
        return Err(authorize::missing_privileges(&headers, launch));
    }
    let id = identity.parse::<Uuid>().map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Lab campaign identifier",
        )
    })?;
    let (agent, owner, status, leased): (i32, Option<i32>, String, bool) = sqlx::query_as(
        "SELECT owner_agent_id,owner_user_id,status,
                coalesce(lease_until>clock_timestamp(),false)
         FROM lab_process_campaigns
         WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(missing)?;
    if owner != Some(actor.user.id)
        && !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"])
            .await?
    {
        let managed = sqlx::query(
            "SELECT id FROM agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR SHARE",
        )
        .bind(agent)
        .bind(actor.user.id)
        .fetch_optional(&mut *tx)
        .await?;
        if managed.is_none() {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Campaign access denied",
            ));
        }
    }
    if COEXIST {
        // The Python worker owns admissions and completion. Preserve its
        // lease and all evidence until it confirms the physical stop.
        sqlx::query(
            "UPDATE lab_process_campaigns SET status='cancelling',updated_at=now(),updated_by=$2
             WHERE id=$1 AND status NOT IN ('completed','cancelled','cancelling')
               AND (status<>'failed' OR EXISTS (
                   SELECT FROM lab_process_cases WHERE campaign_id=$1 AND deleted_at IS NULL
                     AND status='running' AND run_id IS NOT NULL))",
        )
        .bind(id)
        .bind(actor.user.id)
        .execute(&mut *tx)
        .await?;
    } else if !matches!(status.as_str(), "completed" | "cancelled") {
        cancel_local(&mut tx, &actor, id, agent, &status, leased).await?;
    }
    let response = report(&mut tx, id, agent, 1, 50, 0).await?;
    tx.commit().await?;
    Ok((StatusCode::ACCEPTED, Json(response)))
}

// The standalone server has no Python campaign worker. Resolve the whole
// cancellation under the campaign lock, including admitted Process runs.
async fn cancel_local(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
    agent: i32,
    status: &str,
    leased: bool,
) -> Result<(), ApiError> {
    let cases: Vec<(Uuid, String, Uuid)> = sqlx::query_as(
        "SELECT id,status,run_id FROM lab_process_cases
         WHERE campaign_id=$1 AND deleted_at IS NULL AND run_id IS NOT NULL
           AND status IN ('queued','running')
         ORDER BY run_id,id FOR UPDATE",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    // A failed observation can leave an admitted Process running.
    if status == "failed" && !cases.iter().any(|(_, state, _)| state == "running") {
        return Ok(());
    }
    if leased {
        return Err(ApiError::new(StatusCode::CONFLICT, "Campaign is still leased"));
    }
    for (case, _, run) in cases {
        let receipt = Box::pin(crate::app::process::cancel_lab_run(tx, actor, run, agent)).await?;
        let Some(state @ ("cancelled" | "success" | "error")) = receipt["status"].as_str() else {
            return Err(ApiError::new(StatusCode::CONFLICT, "Process stop not confirmed"));
        };
        sqlx::query(
            "UPDATE lab_process_cases SET status=$2,evidence=evidence || $3::jsonb,
             updated_by=$4,updated_at=now() WHERE id=$1",
        )
        .bind(case)
        .bind(state)
        .bind(&receipt)
        .bind(actor.user.id)
        .execute(&mut **tx)
        .await?;
    }
    sqlx::query(
        "UPDATE lab_process_cases SET status='cancelled',updated_by=$2,updated_at=now()
         WHERE campaign_id=$1 AND deleted_at IS NULL AND run_id IS NULL
           AND status IN ('queued','running')",
    )
    .bind(id)
    .bind(actor.user.id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE lab_process_campaigns SET status='cancelled',lease_token=NULL,lease_until=NULL,
         updated_at=now(),updated_by=$2 WHERE id=$1",
    )
    .bind(id)
    .bind(actor.user.id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(super) async fn dataset(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(identity): Path<String>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let (mut tx, _) = access(&state, &actor, &headers).await?;
    let id = identity.parse::<Uuid>().map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Dataset identifier",
        )
    })?;
    let content =
        crate::app::document::data_lifecycle::source_content(&mut tx, &actor, id, false).await?;
    tx.commit().await?;
    Ok(Json(simulations(&content)?))
}

fn synthetic_cases(content: &str) -> Result<Vec<Value>, ApiError> {
    let mut source: Value = serde_json::from_str(content)
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid synthetic cases"))?;
    if source["synthetic"] != true {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Use a Dataset explicitly containing synthetic cases",
        ));
    }
    normalize_cases(source["cases"].take())
}

fn simulations(content: &str) -> Result<Vec<Value>, ApiError> {
    let mut cases = synthetic_cases(content)?;
    cases.retain(|case| !case["simulation_context"].is_null());
    if cases.is_empty() {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This Dataset contains no saved editor simulations",
        ));
    }
    Ok(cases)
}

fn normalize_cases(cases: Value) -> Result<Vec<Value>, ApiError> {
    // Validate every case before filtering out non-editor inputs, including
    // nested event and file contracts shared with the synthetic dataset writer.
    static CASES: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
        let schema: Value = serde_json::from_str(include_str!("mcp/process_dataset.json"))
            .expect("Process dataset schema");
        jsonschema::validator_for(&json!({
            "$defs": schema["$defs"], "type": "array", "minItems": 1,
            "items": schema["properties"]["cases"]["items"],
        }))
        .expect("Process case inputs")
    });
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid synthetic cases");
    if !CASES.is_valid(&cases) {
        return Err(invalid());
    }
    let Value::Array(mut cases) = cases else {
        return Err(invalid());
    };
    for case in &mut cases {
        let fields = case.as_object_mut().ok_or_else(invalid)?;
        if fields.get("simulation_context").is_some_and(Value::is_null) {
            fields.remove("simulation_context");
        }
        if let Some(context) = fields
            .get_mut("simulation_context")
            .and_then(Value::as_object_mut)
        {
            context.entry("start_event_id").or_insert(Value::Null);
            if context.get("expected_error").is_some_and(Value::is_null) {
                context.remove("expected_error");
            }
            if let Some(events) = context.get_mut("events").and_then(Value::as_object_mut) {
                if events.is_empty() {
                    context.remove("events");
                } else {
                    for event in events.values_mut() {
                        event
                            .as_object_mut()
                            .ok_or_else(invalid)?
                            .entry("boundary_id")
                            .or_insert(Value::Null);
                    }
                }
            }
        }
        fields.entry("expected").or_insert(Value::Null);
        fields.entry("responses").or_insert(json!({}));
        let files = fields.entry("files").or_insert(json!([]));
        for file in files.as_array_mut().ok_or_else(invalid)? {
            // ProcessFileInput ignores additional properties on import.
            let file = file.as_object_mut().ok_or_else(invalid)?;
            file.retain(|key, _| matches!(key.as_str(), "uri" | "description" | "slot"));
            file.entry("description").or_insert(json!(""));
            file.entry("slot").or_insert(Value::Null);
        }
    }
    Ok(cases)
}

/// Data creation keys include the exact JSON source. Preserve the Python
/// model field order, separators, and ASCII escapes across the transition.
fn synthetic_content(cases: &[Value]) -> String {
    use super::mcp::operation::spaced_json;
    use std::fmt::Write;

    fn object(fields: &[(&str, String)]) -> String {
        let entries = fields
            .iter()
            .map(|(key, value)| format!("{}: {value}", json!(key)))
            .collect::<Vec<_>>();
        format!("{{{}}}", entries.join(", "))
    }

    fn scalar(value: &Value) -> String {
        spaced_json(value, false)
    }

    let mut encoded = Vec::with_capacity(cases.len());
    for case in cases {
        let files = case["files"]
            .as_array()
            .expect("normalized files")
            .iter()
            .map(|file| {
                object(&[
                    ("uri", scalar(&file["uri"])),
                    ("description", scalar(&file["description"])),
                    ("slot", scalar(&file["slot"])),
                ])
            })
            .collect::<Vec<_>>();
        let mut fields = vec![
            ("input", scalar(&case["input"])),
            ("expected", scalar(&case["expected"])),
            ("files", format!("[{}]", files.join(", "))),
            ("responses", scalar(&case["responses"])),
        ];
        if let Some(ctx) = case["simulation_context"].as_object() {
            let mut context = vec![("start_event_id", scalar(&ctx["start_event_id"]))];
            if let Some(events) = ctx.get("events").and_then(Value::as_object) {
                let entries = events
                    .iter()
                    .map(|(key, event)| {
                        (
                            key.as_str(),
                            object(&[
                                ("kind", scalar(&event["kind"])),
                                ("boundary_id", scalar(&event["boundary_id"])),
                            ]),
                        )
                    })
                    .collect::<Vec<_>>();
                context.push(("events", object(&entries)));
            }
            if let Some(error) = ctx.get("expected_error") {
                context.push(("expected_error", scalar(error)));
            }
            fields.push(("simulation_context", object(&context)));
        }
        encoded.push(object(&fields));
    }
    let raw = object(&[
        ("synthetic", "true".into()),
        ("cases", format!("[{}]", encoded.join(", "))),
    ]);
    let mut ascii = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch < '\u{7f}' {
            ascii.push(ch);
        } else {
            for word in ch.encode_utf16(&mut [0; 2]) {
                write!(ascii, "\\u{word:04x}").expect("String");
            }
        }
    }
    ascii
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_source_replays_python_creation_keys() {
        let cases = normalize_cases(json!([
            {"input":{"n":"é"},"simulation_context":{"events":{},"expected_error":null}},
            {"input":{},"files":[{"uri":"test://file"}],"simulation_context":null}
        ]))
        .unwrap();
        assert_eq!(
            synthetic_content(&cases),
            concat!(
                r#"{"synthetic": true, "cases": [{"input": {"n": "\u00e9"}, "expected": null, "files": [], "responses": {}, "simulation_context": {"start_event_id": null}}, "#,
                r#"{"input": {}, "expected": null, "files": [{"uri": "test://file", "description": "", "slot": null}], "responses": {}}]}"#,
            )
        );
    }
}
