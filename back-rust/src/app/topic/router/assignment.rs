use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

use super::{EDIT, global_scope, granted, not_found, transaction};
use crate::{
    app::{
        document::{
            TopicAssignment, TopicAssignmentError, TopicKeywordMove, TopicResourceKind,
            change_topic_assignment,
        },
        topic::lock_existing,
    },
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};

const DOCUMENT_EDIT: &[&str] = &["DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const DATASET_EDIT: &[&str] = &["DATASET_EDIT", "DATASET_ADMIN"];

fn nullable<'de, D: Deserializer<'de>>(value: D) -> Result<Option<Uuid>, D::Error> {
    Option::deserialize(value)
}

fn present<'de, D: Deserializer<'de>>(value: D) -> Result<Option<Option<Uuid>>, D::Error> {
    Option::deserialize(value).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResourceWrite {
    topic_id: Uuid,
    #[serde(deserialize_with = "nullable")]
    expected_topic_id: Option<Uuid>,
    expected_lock_version: i32,
}

#[derive(Serialize)]
pub(super) struct ResourceAssigned {
    topic_id: Uuid,
    lock_version: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LibraryMove {
    #[serde(default, deserialize_with = "present")]
    id: Option<Option<Uuid>>,
    #[serde(deserialize_with = "nullable")]
    topic_id: Option<Uuid>,
    #[serde(deserialize_with = "nullable")]
    expected_topic_id: Option<Uuid>,
    expected_lock_version: i32,
    source_keyword: Option<String>,
    keyword: Option<String>,
    #[serde(default)]
    clear_keywords: bool,
}

impl LibraryMove {
    fn assignment(&self) -> Result<TopicAssignment<'_>, ApiError> {
        fn keyword(value: Option<&str>) -> Result<Option<&str>, ApiError> {
            value
                .map(|word| {
                    let normalized = word.trim();
                    if normalized.is_empty() || word.chars().count() > 100 || word.contains('\0') {
                        return Err(invalid());
                    }
                    Ok(normalized)
                })
                .transpose()
        }
        if self.expected_lock_version < 1 {
            return Err(invalid());
        }
        Ok(TopicAssignment {
            topic_id: self.topic_id,
            expected_topic_id: self.expected_topic_id,
            expected_lock_version: self.expected_lock_version,
            keywords: Some(TopicKeywordMove {
                from: keyword(self.source_keyword.as_deref())?,
                to: keyword(self.keyword.as_deref())?,
                clear: self.clear_keywords,
            }),
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LibraryBatch {
    documents: Vec<LibraryMove>,
}

fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid Topic assignment")
}

fn assignment_error(error: TopicAssignmentError) -> ApiError {
    match error {
        TopicAssignmentError::Missing => {
            ApiError::new(StatusCode::NOT_FOUND, "Resource not found or unavailable")
        }
        TopicAssignmentError::Conflict => {
            ApiError::new(StatusCode::CONFLICT, "Resource changed; reload and retry")
        }
        TopicAssignmentError::Storage(error) => error.into(),
    }
}

pub(super) async fn change_resource(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((kind, id)): Path<(String, Uuid)>,
    Json(data): Json<ResourceWrite>,
) -> Result<Json<ResourceAssigned>, ApiError> {
    let (kind, privileges) = match kind.as_str() {
        "document" => (TopicResourceKind::Document, DOCUMENT_EDIT),
        "dataset" => (TopicResourceKind::Dataset, DATASET_EDIT),
        _ => return Err(invalid()),
    };
    if data.expected_lock_version < 1 {
        return Err(invalid());
    }
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    if !granted(&mut db, &actor, privileges).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Resource editing is required",
        ));
    }
    let global = global_scope(&mut db, &actor).await?;
    if !lock_existing(&mut db, data.topic_id).await? {
        return Err(not_found(&headers));
    }
    let assignment = TopicAssignment {
        topic_id: Some(data.topic_id),
        expected_topic_id: data.expected_topic_id,
        expected_lock_version: data.expected_lock_version,
        keywords: None,
    };
    let lock_version =
        change_topic_assignment(&mut db, id, actor.user.id, global, kind, assignment)
            .await
            .map_err(assignment_error)?;
    db.commit().await?;
    Ok(Json(ResourceAssigned {
        topic_id: data.topic_id,
        lock_version,
    }))
}

async fn move_library(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    mut documents: Vec<(Uuid, TopicAssignment<'_>)>,
) -> Result<StatusCode, ApiError> {
    let mut db = transaction(state, actor, headers, EDIT, false).await?;
    if !granted(&mut db, actor, DOCUMENT_EDIT).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Document editing is required",
        ));
    }
    let global = global_scope(&mut db, actor).await?;
    let mut topics: Vec<_> = documents
        .iter()
        .filter_map(|(_, data)| data.topic_id)
        .collect();
    topics.sort_unstable();
    topics.dedup();
    for topic in topics {
        if !lock_existing(&mut db, topic).await? {
            return Err(not_found(headers));
        }
    }
    documents.sort_unstable_by_key(|(id, _)| *id);
    if documents
        .windows(2)
        .any(|entries| entries[0].0 == entries[1].0)
    {
        return Err(invalid());
    }
    for (id, assignment) in documents {
        change_topic_assignment(
            &mut db,
            id,
            actor.user.id,
            global,
            TopicResourceKind::Document,
            assignment,
        )
        .await
        .map_err(assignment_error)?;
    }
    db.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn move_document(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(data): Json<LibraryMove>,
) -> Result<StatusCode, ApiError> {
    if data.id.is_some() {
        return Err(invalid());
    }
    move_library(&state, &actor, &headers, vec![(id, data.assignment()?)]).await
}

pub(super) async fn move_documents(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(data): Json<LibraryBatch>,
) -> Result<StatusCode, ApiError> {
    if !(1..=5_000).contains(&data.documents.len()) {
        return Err(invalid());
    }
    let documents = data
        .documents
        .iter()
        .map(|document| {
            Ok((
                document.id.flatten().ok_or_else(invalid)?,
                document.assignment()?,
            ))
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    move_library(&state, &actor, &headers, documents).await
}
