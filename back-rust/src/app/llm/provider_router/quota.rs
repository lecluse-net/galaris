//! Quota readers receive provider authentication failures separately from
//! application authentication. Never return a provider error body or URL.
use super::provider_failure as failure;
use super::*;
use crate::core::http::localized;

type Reply = (StatusCode, Json<Value>);

pub(super) async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Reply, ApiError> {
    require(&state, &actor, &headers, PROVIDER_READ).await?;
    let Some(provider) = provider_admin::find(&state.pool, id).await? else {
        return Ok(failure(
            StatusCode::NOT_FOUND,
            "provider_not_found",
            &provider_admin::missing_message(&headers, id),
            false,
        ));
    };
    let Some(profile) = provider
        .legacy_profile()
        .filter(|p| provider_specialized::has_quota(p.code))
    else {
        return Ok(failure(
            StatusCode::BAD_REQUEST,
            "provider_quota_unsupported",
            localized(
                &headers,
                [
                    "This provider does not expose readable quotas or credits.",
                    "Ce fournisseur n’expose pas de quotas ou de crédits consultables.",
                    "该提供商不支持查询配额或余额。",
                ],
            ),
            false,
        ));
    };
    let codex = profile.code == CODEX;
    if codex
        && provider
            .oauth_credentials
            .as_deref()
            .is_none_or(str::is_empty)
    {
        return Ok(failure(
            StatusCode::UNAUTHORIZED,
            "codex_not_connected",
            localized(
                &headers,
                [
                    "This Codex provider is not connected. Connect it with ChatGPT.",
                    "Ce fournisseur Codex n’est pas connecté. Connectez-le avec ChatGPT.",
                    "请先连接 ChatGPT。",
                ],
            ),
            true,
        ));
    }
    let err = match provider_specialized::quota(&state, &provider).await {
        Ok(report) => {
            confirm_read(&state, &actor, &headers, PROVIDER_READ, &provider).await?;
            return Ok((StatusCode::OK, Json(report)));
        }
        Err(err) => err,
    };
    let status = err.status();
    if !matches!(
        status,
        StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::TOO_MANY_REQUESTS
            | StatusCode::BAD_GATEWAY
    ) {
        return Err(err);
    }
    if codex {
        Ok(failure(
            status,
            "codex_quota_unavailable",
            localized(
                &headers,
                [
                    "ChatGPT usage limits are temporarily unavailable.",
                    "Les limites d’usage ChatGPT sont temporairement indisponibles.",
                    "暂时无法获取 ChatGPT 使用限额。",
                ],
            ),
            status == StatusCode::UNAUTHORIZED,
        ))
    } else {
        Ok(failure(
            status,
            "provider_quota_unavailable",
            localized(
                &headers,
                [
                    "Usage unavailable. Check the connection and API key permissions.",
                    "Consommation indisponible. Vérifiez la connexion et les droits de la clé API.",
                    "无法获取用量，请检查连接和 API 密钥权限。",
                ],
            ),
            false,
        ))
    }
}
