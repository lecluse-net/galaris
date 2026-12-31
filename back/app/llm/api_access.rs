use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};
use axum::http::{HeaderMap, StatusCode};

pub(crate) async fn require_llm_api(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    authorize::require_any(&state.pool, actor, headers, &["LLM_API_ACCESS"]).await
}

pub(crate) fn invalid_token(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        localized(
            headers,
            [
                "Invalid or missing LLM token",
                "Jeton LLM absent ou invalide",
                "Invalid or missing LLM token",
            ],
        ),
    )
}

pub(crate) fn runtime_required(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "Use the correlated runtime gateway for runtime work.",
                "Utilisez la passerelle du runtime pour les appels liés à une exécution.",
                "与执行关联的请求必须使用运行时网关。",
            ],
        ),
    )
}
