//! Serve the immutable signed model consumed by the ordinary Plugin card.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Response},
    routing::get,
};
use galaris_http::{ApplicationReads, reject_method};
use galaris_plugin::{
    admin::{CatalogueRevocations, Rejection, valid_plugin_code},
    data_template_projection::prepare_download,
    document_projection::HostPolicy,
};

use super::rejection;

const PRIVILEGES: &[&str] = &["PLUGIN_ACCESS", "PLUGIN_EDIT"];

#[derive(Clone)]
struct Context {
    api: ApplicationReads,
    policy: HostPolicy,
    revocations: CatalogueRevocations,
}

pub(super) fn router(
    api: ApplicationReads,
    policy: HostPolicy,
    revocations: CatalogueRevocations,
) -> Router {
    Router::new()
        .route(
            "/api/plugins/{code}/templates/{template_code}",
            get(download).head(reject_method).fallback(reject_method),
        )
        .with_state(Context {
            api,
            policy,
            revocations,
        })
}

async fn download(
    State(context): State<Context>,
    Path((code, template)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Err(denial) = context.api.authorize(&headers, PRIVILEGES).await {
        return denial;
    }
    if !valid_plugin_code(&code) || !valid_plugin_code(&template) {
        return rejection(Rejection::Invalid("invalid_confirmation"));
    }
    let selected = match prepare_download(
        context.api.pool(),
        &context.policy,
        &context.revocations,
        &code,
        &template,
    )
    .await
    {
        Ok(selected) => selected,
        Err(error) => return rejection(error),
    };
    let Ok(disposition) =
        HeaderValue::from_str(&format!("attachment; filename=\"{template}.json\""))
    else {
        return rejection(Rejection::Internal("encode Data template attachment name"));
    };
    context
        .api
        .authorized_response(&headers, PRIVILEGES, move |connection, _| {
            Box::pin(async move {
                if !selected
                    .still_selected(connection, &context.revocations)
                    .await?
                {
                    return Ok(rejection(Rejection::Conflict("not_found")));
                }
                Ok((
                    [
                        (
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("application/json"),
                        ),
                        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                        (header::CONTENT_DISPOSITION, disposition),
                    ],
                    selected.into_bytes(),
                )
                    .into_response())
            })
        })
        .await
}
