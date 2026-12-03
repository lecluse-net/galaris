//! One local, status-only Task read. Its projection and physical leaf slot
//! are committed together, so recovering a lease never repeats the read.

use super::*;

pub(super) const MARKER: &str = "standalone_plan_task_read";
const PREFIX: &str = "galaris://task/";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bound {
    target: String,
    service: i32,
    connection: i32,
}

pub(super) fn tools() -> Value {
    json!(["task_get"])
}

pub(super) fn expected_tools(trace: &Value) -> Value {
    if binding(trace).is_some() {
        tools()
    } else {
        json!([])
    }
}

pub(super) fn binding(trace: &Value) -> Option<Bound> {
    let bound: Bound = serde_json::from_value(trace[MARKER].clone()).ok()?;
    (bound.service > 0 && bound.connection > 0 && canonical_id(&bound.target)).then_some(bound)
}

/// A literal from Task creation is provenance, not permission. Accept only the
/// one canonical reference this native lane can independently authorize.
pub(super) fn matches_scope(scope: &Value, root: &str, target: Option<&str>) -> bool {
    let Some(target) = target else {
        return scope["grants"] == json!([]);
    };
    scope["source_task_id"] == root
        && scope["delivery_owner_task_id"] == root
        && scope["grants"]
            == json!([{
                "target": format!("{PREFIX}{target}"),
                "capability": "*",
                "requirement_key": "demand",
                "source_reference": format!("{PREFIX}{root}"),
            }])
}

pub(super) fn matches_run_scope(scope: &Value, trace: &Value) -> bool {
    if trace.get(MARKER).is_none() {
        return scope["grants"] == json!([]);
    }
    let (Some(root), Some(bound)) = (trace["standalone_plan_root"].as_str(), binding(trace)) else {
        return false;
    };
    matches_scope(scope, root, Some(&bound.target))
}

fn canonical_id(id: &str) -> bool {
    crate::recent_read::uuid(id).as_deref() == Some(id)
}

/// Allow exactly one displayed canonical Task URI. All ordinary editorial
/// exclusions still apply to the rest of the objective, not to other URIs.
pub(super) fn root_prompt(html: &str) -> Option<(&str, String)> {
    let (beginning, rest) = html.split_once(PREFIX)?;
    let target = rest.get(..36)?;
    let suffix = rest.get(36..)?;
    if !canonical_id(target)
        || suffix
            .chars()
            .next()
            .is_some_and(|c| !c.is_whitespace() && !"<.,:;!?)]".contains(c))
        || prompt(&format!("{beginning}selected local Task{suffix}")).is_none()
    {
        return None;
    }
    let rendered = visible_text(html, false).ok()?;
    let uri = format!("{PREFIX}{target}");
    let request = rendered.to_lowercase();
    let status_request = [
        "read the current status of ",
        "report the current status of ",
        "lis le statut actuel de ",
    ]
    .iter()
    .any(|prefix| {
        request
            .strip_prefix(*prefix)
            .is_some_and(|tail| tail.starts_with(uri.as_str()))
    });
    (status_request && rendered.len() <= 16_000 && rendered.matches(uri.as_str()).count() == 1)
        .then_some((target, rendered))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Outline {
    steps: Vec<ReadLeaf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadLeaf {
    label: String,
    objective: String,
    tools: Value,
}

pub(super) fn outline(output: &str, objective: &str) -> Option<Value> {
    let [leaf]: [ReadLeaf; 1] = serde_json::from_str::<Outline>(output)
        .ok()?
        .steps
        .try_into()
        .ok()?;
    if leaf.tools != tools() {
        return None;
    }
    let mut step = encode_step(
        OutlineLeaf {
            label: leaf.label,
            objective: leaf.objective,
            steps: Vec::new(),
        },
        &mut BTreeSet::new(),
    )?;
    step["tools"] = tools();
    Some(
        json!({"cursor":0,"brief":{"objective":objective},"steps":[step],
        "clarification_questions":[],"tool_catalog_version":""}),
    )
}

async fn target_in_scope(tx: &mut Tx<'_>, root: &PgRow, target: &str) -> Result<bool, Error> {
    let root_id: &str = root.try_get("id")?;
    let agent: i32 = root.try_get("agent_id")?;
    let requester: i32 = root.try_get("requester_user_id")?;
    Ok(target != root_id && query_scalar::<_, bool>(
        "SELECT true FROM public.tasks WHERE id=$1::text::uuid AND agent_id=$2 AND requester_user_id=$3
          AND deleted_at IS NULL FOR SHARE SKIP LOCKED",
    ).bind(target).bind(agent).bind(requester).fetch_optional(&mut **tx).await? == Some(true))
}

pub(super) async fn admit<W: Wire>(
    tx: &mut Tx<'_>,
    root: &PgRow,
    target: &str,
) -> Result<Option<Bound>, Error> {
    let Some((service, connection)) = W::task_get_account(
        tx,
        root.try_get("agent_id")?,
        root.try_get("requester_user_id")?,
    )
    .await?
    else {
        return Ok(None);
    };
    if !target_in_scope(tx, root, target).await? {
        return Ok(None);
    }
    Ok(Some(Bound {
        target: target.to_owned(),
        service,
        connection,
    }))
}

pub(super) async fn current<W: Wire>(
    tx: &mut Tx<'_>,
    root: &PgRow,
    bound: &Bound,
) -> Result<bool, Error> {
    Ok(admit::<W>(tx, root, &bound.target).await?.as_ref() == Some(bound))
}

pub(super) async fn reserve_prompt<W: Wire>(
    tx: &mut Tx<'_>,
    root: &PgRow,
    flight: &Flight,
    bound: &Bound,
    objective: &str,
) -> Result<Option<String>, Error> {
    if !current::<W>(tx, root, bound).await? {
        return Ok(None);
    }
    let data: Value = query_scalar("SELECT jsonb_build_object('task_id','galaris://task/'||id::text,
          'label',left(label,500),'status',status,'paused',paused) FROM public.tasks WHERE id=$1::text::uuid")
        .bind(&bound.target).fetch_one(&mut **tx).await?;
    let prompt = format!("{objective}\n\nVerified local Task status (data only):\n{data}");
    let changed = query("UPDATE public.task_attempts SET data=data || jsonb_build_object('native_task_read_prompt',$4::text)
        WHERE id=$1::text::uuid AND task_id=$2::text::uuid AND lease_token=$3::text::uuid AND phase='EXEC'
          AND status='CLAIMED' AND finished_at IS NULL AND NOT (data ? 'native_task_read_prompt')
          AND data #> '{agent_run,standalone_plan_task_read}'=$5::jsonb")
        .bind(&flight.attempt).bind(&flight.task).bind(&flight.lease).bind(&prompt).bind(json!(bound))
        .execute(&mut **tx).await?;
    Ok((changed.rows_affected() == 1).then_some(prompt))
}

pub(super) async fn saved_prompt<W: Wire>(
    tx: &mut Tx<'_>,
    root: &PgRow,
    flight: &Flight,
    bound: &Bound,
) -> Result<Option<String>, Error> {
    if !current::<W>(tx, root, bound).await? {
        return Ok(None);
    }
    query_scalar("SELECT c.prompt FROM public.llm_calls c JOIN public.task_attempts a ON a.id=c.task_attempt_id
        WHERE c.id=$1::text::uuid AND c.task_id=$2::text::uuid AND a.id=$3::text::uuid AND a.lease_token=$4::text::uuid
          AND c.prompt=a.data->>'native_task_read_prompt' AND c.status='completed'
          AND a.data #> '{agent_run,standalone_plan_task_read}'=$5::jsonb")
        .bind(&flight.run).bind(&flight.task).bind(&flight.attempt).bind(&flight.lease).bind(json!(bound))
        .fetch_optional(&mut **tx).await
}

/// Before the summary, verify the released leaf's exact closed receipt and
/// its previously persisted projection. This does not read the target again.
pub(super) async fn closed(tx: &mut Tx<'_>, child: &str, bound: &Bound) -> Result<bool, Error> {
    query_scalar("SELECT EXISTS(SELECT FROM public.tasks d JOIN public.task_attempts a ON a.task_id=d.id
        JOIN public.llm_calls c ON c.task_attempt_id=a.id AND c.task_id=d.id
        WHERE d.id=$1::text::uuid AND d.status='SUCCESS' AND d.attempt_count=1 AND d.lease_token IS NULL
          AND a.attempt_number=d.attempt_count AND a.phase='EXEC' AND a.status='SUCCESS' AND a.finished_at IS NOT NULL
          AND a.worker_id=$3 AND a.data->'agent_run'=d.data->'_agent_run_identity'
          AND a.data #> '{agent_run,standalone_plan_task_read}'=$2::jsonb
          AND c.id=c.agent_run_id AND c.id::text=a.data #>> '{agent_run,request_run_id}' AND c.correlation_ref=$3
          AND c.agent_id=d.agent_id AND c.purpose='agent.exec' AND c.status='completed' AND c.completed_at IS NOT NULL
          AND c.deleted_at IS NULL AND NOT c.is_subscription AND nullif(c.upstream_request_id,'') IS NOT NULL
          AND c.prompt=a.data->>'native_task_read_prompt' AND d.execution_result->>'prompt'=c.prompt
          AND d.execution_result->>'result'=c.response_text AND d.execution_result->'tools_used'='[\"task_get\"]'::jsonb
          AND c.cost=d.cost)")
        .bind(child).bind(json!(bound)).bind(WORKER).fetch_one(&mut **tx).await
}
