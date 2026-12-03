//! Private download of a native Document's unmodified source bytes.

use axum::{
    Router,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_agent::authorization::managed_for_read;
use galaris_document::{
    standalone_read::ReadFault,
    standalone_source::{self, Source},
};
use galaris_http::{ApplicationReads, query_fields, reject_method};
use galaris_params::memory_resource_max_bytes;
use galaris_storage::legacy_read::native_resource_id;
use serde_json::json;

const READ: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];

pub(super) fn router(api: ApplicationReads) -> Router {
    Router::new()
        .route(
            "/api/documents/{id}/source",
            get(source).head(reject_method).fallback(reject_method),
        )
        .with_state(api)
}

async fn source(
    State(api): State<ApplicationReads>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let mut response = api
        .authorized_response(&headers, READ, move |db, caller| {
            Box::pin(async move {
                let Ok(id) = native_resource_id(&raw) else {
                    return Ok(invalid("Input should be a valid UUID"));
                };
                let params = query_fields(query.as_deref());
                let number = |name: &str| {
                    params
                        .get(name)
                        .map(|value| {
                            value
                                .trim()
                                .parse::<i32>()
                                .ok()
                                .filter(|id| *id > 0)
                                .ok_or(())
                        })
                        .transpose()
                };
                let Ok(revision) = number("revision") else {
                    return Ok(invalid("A positive Document revision is required"));
                };
                let Ok(agent) = number("agent_id") else {
                    return Ok(invalid("An active agent identifier is required"));
                };
                let user = caller.identity.user_id;
                if let Some(agent) = agent
                    && !managed_for_read(db, agent, user, &caller.codes).await?
                {
                    return Ok(problem(ReadFault::AgentMissing));
                }
                let conversion = params.get("export_format");
                if conversion.is_some_and(|format| format.is_empty() || format.chars().count() > 32)
                {
                    return Ok(invalid("Invalid Document export format"));
                }
                let maximum =
                    usize::try_from(memory_resource_max_bytes(db).await?).unwrap_or(usize::MAX);
                Ok(
                    match standalone_source::read(
                        db,
                        user,
                        agent,
                        &id,
                        revision,
                        maximum,
                        conversion.is_some(),
                    )
                    .await?
                    {
                        Ok(content) => download(content),
                        Err(fault) => problem(fault),
                    },
                )
            })
        })
        .await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

fn download(source: Source) -> Response {
    let mut media = source.media_type;
    if media.starts_with("text/") && !media.to_ascii_lowercase().contains("charset=") {
        media.push_str("; charset=utf-8");
    }
    let Ok(media) = HeaderValue::from_str(&media) else {
        return problem(ReadFault::ContentChanged);
    };
    let mut response = source.bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, media);
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"document-source\""),
    );
    response
}

fn problem(fault: ReadFault) -> Response {
    let (status, detail) = match fault {
        ReadFault::Denied | ReadFault::SummaryDenied => {
            (StatusCode::FORBIDDEN, "Document access denied")
        }
        ReadFault::AgentMissing => (StatusCode::NOT_FOUND, "Agent not found"),
        ReadFault::RevisionMissing => (StatusCode::NOT_FOUND, "Document revision not found"),
        ReadFault::ContentMissing => (StatusCode::NOT_FOUND, "Document content not found"),
        ReadFault::ContentChanged => (
            StatusCode::CONFLICT,
            "Document content does not match its resource",
        ),
        ReadFault::TooLarge => (
            StatusCode::PAYLOAD_TOO_LARGE,
            "Document content exceeds its byte limit",
        ),
        ReadFault::Unsupported => (
            StatusCode::NOT_IMPLEMENTED,
            "The requested Document source is not available here",
        ),
        ReadFault::DocumentMissing
        | ReadFault::DatasetMissing
        | ReadFault::DatasetRevisionMissing => (StatusCode::NOT_FOUND, "Document not found"),
    };
    (status, Json(json!({"detail":detail}))).into_response()
}

fn invalid(detail: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":detail})),
    )
        .into_response()
}
