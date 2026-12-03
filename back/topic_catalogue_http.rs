//! Authenticated HTTP projection of Topic references.

use axum::{
    Router,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
    routing::get,
};
use galaris_http::{ApplicationReads, query_fields, reject_method, secure_routes};
use galaris_task::recent_read::uuid;
use serde_json::{Value, json};

use crate::topic_catalogue_read::{self as catalogue, REFERENCES_ACCESS, REFERENCES_LIMIT};

pub fn router(api: ApplicationReads) -> Router {
    secure_routes(Router::new()
        .route("/api/topics/refs", get(refs).head(reject_method).fallback(reject_method))
        .with_state(api))
}

async fn refs(State(api): State<ApplicationReads>, headers: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    api.authorized_response(&headers, REFERENCES_ACCESS, move |db, _| Box::pin(async move {
        let ids = match reference_ids(raw.as_deref()) {
            Ok(ids) => ids,
            Err(errors) => return Ok((StatusCode::UNPROCESSABLE_ENTITY, Json(json!({"detail":errors}))).into_response()),
        };
        Ok(Json(catalogue::references(db, &ids).await?).into_response())
    })).await
}

fn reference_ids(raw: Option<&str>) -> Result<Vec<String>, Vec<Value>> {
    let values = raw.unwrap_or_default().split('&')
        .filter_map(|pair| query_fields(Some(pair)).remove("ids")).collect::<Vec<_>>();
    let mut ids = Vec::new();
    let mut errors = Vec::new();
    for (index, value) in values.iter().enumerate() {
        if let Some(id) = uuid(value) {
            ids.push(id);
        } else {
            errors.push(json!({"loc":["query","ids",index], "type":"uuid_parsing",
                "msg":"Input should be a valid UUID"}));
        }
    }
    if errors.is_empty() && values.len() > REFERENCES_LIMIT {
        let message = format!("List should have at most {REFERENCES_LIMIT} items after validation, not {}", values.len());
        errors.push(json!({"loc":["query","ids"],"type":"too_long","msg":message}));
    }
    if errors.is_empty() { Ok(ids) } else { Err(errors) }
}
