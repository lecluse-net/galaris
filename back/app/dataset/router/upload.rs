//! Attach an existing Service resource. The HTTP contract never accepts bytes.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Attach {
    uri: String,
    agent_id: i32,
    name: Option<String>,
}

pub(super) async fn attach(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    let Path(id) = path.map_err(|_| data::invalid("Invalid Dataset identifier"))?;
    let input: Attach = payload(&state, &actor, &headers, request).await?;
    if input.agent_id <= 0
        || input.uri.contains('\0')
        || input
            .name
            .as_ref()
            .is_some_and(|s| s.chars().count() > 512 || s.contains('\0'))
    {
        return Err(data::invalid("Invalid attachment reference"));
    }
    Ok(Json(
        data::upload::attach(
            &state,
            &actor,
            &headers,
            id,
            input.agent_id,
            input.uri.trim(),
            input.name.as_deref(),
        )
        .await?,
    ))
}

#[cfg(test)]
#[path = "../tests/router/upload/mod.rs"]
mod tests;
