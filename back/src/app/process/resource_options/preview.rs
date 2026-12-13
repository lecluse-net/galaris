//! An ordinary run preview uses the graph captured at admission. Its thumbnail
//! depicts the current definition, without changing the saved run revision.
use super::*;
use crate::app::process::{definition_detail, variable_history};
use serde_json::{Value, json};

pub(in crate::app::process) fn routes() -> Router<AppState> {
    Router::new().route("/api/processes/internal/resource-preview", get(read))
}

#[derive(Deserialize)]
struct Preview {
    uri: String,
    thumbnail: Option<String>,
    agent_id: Option<i32>,
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Expected an internal Process or run reference",
    )
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    input: Result<Query<Preview>, QueryRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    if !authorize::check_any_in(&mut *tx, &actor, READ).await? {
        return Err(authorize::missing_privileges(&headers, READ));
    }
    let Query(Preview {
        uri,
        thumbnail,
        agent_id,
    }) = input.map_err(|_| invalid())?;
    if uri.chars().count() > 4096 || agent_id.is_some_and(|id| id <= 0) {
        return Err(invalid());
    }
    let thumbnail = match thumbnail
        .as_deref()
        .unwrap_or("false")
        .to_ascii_lowercase()
        .as_str()
    {
        "true" | "1" | "on" | "t" | "yes" | "y" => true,
        "false" | "0" | "off" | "f" | "no" | "n" => false,
        _ => return Err(invalid()),
    };
    let reference = ProcessReference::parse(&uri).ok_or_else(invalid)?;
    let canonical = reference.uri();
    let (mut preview, xml) = match &reference {
        ProcessReference::Definition(code) => {
            let (global, admin) = scope(&mut tx, &actor, agent_id).await?;
            sqlx::query("SET LOCAL jit = off").execute(&mut *tx).await?;
            let delegation = crate::app::services::process_administration_sql().replace("$1", "$4");
            let (data,xml):(Option<Value>,Option<String>)=sqlx::query_as(&format!(
                "{PRINCIPALS}, permitted AS (
                    SELECT d.id,({NATIVE_ACL} OR ($4 IS NOT NULL AND permission.unambiguous AND permission.delegated)) AS allowed
                    FROM public.process_definitions d {SHARE_CONFIG}
                    CROSS JOIN LATERAL (SELECT d.agent_id AS launcher_agent_id) r
                    CROSS JOIN LATERAL ({delegation}) permission
                    WHERE d.code=$1 AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL
                 )
                 SELECT CASE WHEN p.allowed THEN jsonb_build_object('id',d.code,'title',d.label,
                       'description',d.description,'revision',d.revision) END,
                       CASE WHEN p.allowed THEN d.bpmn_xml END
                 FROM permitted p JOIN public.process_definitions d ON d.id=p.id"
            )).bind(code).bind(actor.user.id).bind(global).bind(agent_id).bind(admin)
                .fetch_optional(&mut *tx).await?.ok_or_else(||ApiError::new(StatusCode::NOT_FOUND,"Process not found"))?;
            let mut data = data.ok_or_else(|| {
                ApiError::new(StatusCode::FORBIDDEN, "Process edit access denied")
            })?;
            data["process_uri"] = json!(canonical);
            (data, xml)
        }
        ProcessReference::Run(id) => {
            variable_history::require_run(
                &mut tx,
                &actor,
                &headers,
                *id,
                agent_id,
                variable_history::Access::Read,
            )
            .await?;
            let (mut data,code,xml):(Value,String,Option<String>)=sqlx::query_as(
                "SELECT jsonb_build_object('id',r.id,'title',coalesce(nullif(r.launch_snapshot->>'process_label',''),d.label),
                    'description',NULL,'revision',r.launch_snapshot#>'{definition,revision}',
                    'graph',CASE WHEN NOT $2 THEN r.launch_snapshot#>'{definition,graph}' END),
                    d.code,CASE WHEN $2 THEN d.bpmn_xml END
                 FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
                 WHERE r.id=$1 AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL AND d.code IS NOT NULL"
            ).bind(id).bind(thumbnail).fetch_optional(&mut *tx).await?
              .ok_or_else(||ApiError::new(StatusCode::NOT_FOUND,"Process definition unavailable"))?;
            data["process_uri"] = json!(ProcessReference::Definition(code).uri());
            (data, xml)
        }
    };
    tx.commit().await?;
    if let Some(xml) = xml {
        preview["graph"] = tokio::task::spawn_blocking(move || {
            definition_detail::compiled(&xml).map(|mut result| result["graph"].take())
        })
        .await
        .map_err(|_| ApiError::internal())?
        .filter(|v| !v.is_null())
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Unsupported Process diagram",
            )
        })?;
    }
    if preview["graph"].is_null() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Run diagram unavailable",
        ));
    }
    preview["uri"] = json!(canonical);
    preview["kind"] = json!(reference.kind());
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(preview),
    ))
}
