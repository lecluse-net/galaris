use caseless::Caseless;
use serde_json::json;
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use super::live_acl;
use crate::core::websocket;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TopicResourceKind {
    Document,
    Dataset,
}

pub(crate) struct TopicAssignment<'a> {
    pub(crate) topic_id: Option<Uuid>,
    pub(crate) expected_topic_id: Option<Uuid>,
    pub(crate) expected_lock_version: i32,
    pub(crate) keywords: Option<TopicKeywordMove<'a>>,
}

pub(crate) struct TopicKeywordMove<'a> {
    pub(crate) from: Option<&'a str>,
    pub(crate) to: Option<&'a str>,
    pub(crate) clear: bool,
}

pub(crate) enum TopicAssignmentError {
    Missing,
    Conflict,
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for TopicAssignmentError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

#[derive(sqlx::FromRow)]
struct LockedCandidate {
    topic_id: Option<Uuid>,
    lock_version: i32,
    keywords: Json<Vec<String>>,
    can_write: bool,
}

async fn lock_candidate(
    db: &mut PgConnection,
    id: Uuid,
    user: i32,
    global_agents: bool,
    kind: TopicResourceKind,
) -> Result<LockedCandidate, TopicAssignmentError> {
    // Both resource kinds target canonical Documents. A legacy-only row
    // is not a writable Data document.
    let prelude = "SELECT d.id,d.topic_id,d.lock_version,d.keywords,d.document_format,
                d.owner_user_id,d.owner_agent_id,d.share_id,d.read_only,s.global_access,s.group_access,
                false AS orphan_process
         FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
         WHERE d.id=$1 AND d.deleted_at IS NULL AND s.deleted_at IS NULL
           AND s.resource_kind='document'
           AND CASE WHEN $7 THEN d.document_format='data'
               ELSE d.document_format NOT IN ('dataset','process') END
         FOR UPDATE OF d,s";
    let acl = live_acl::candidate_subquery();
    let sql = format!(
        "WITH candidate AS MATERIALIZED ({prelude})
         SELECT candidate.topic_id,candidate.lock_version,candidate.keywords,acl.can_write
         FROM candidate CROSS JOIN LATERAL ({acl}) acl"
    );
    let locked: LockedCandidate = sqlx::query_as(&sql)
        .bind(id)
        .bind(user)
        .bind(None::<i32>)
        .bind(false) // Processes are not assignable here.
        .bind(global_agents)
        .bind(true)
        .bind(kind == TopicResourceKind::Dataset)
        .fetch_optional(db)
        .await?
        .ok_or(TopicAssignmentError::Missing)?;
    if !locked.can_write {
        return Err(TopicAssignmentError::Missing);
    }
    Ok(locked)
}

fn move_keywords(
    mut words: Vec<String>,
    change: TopicKeywordMove<'_>,
) -> Result<Json<Vec<String>>, TopicAssignmentError> {
    let fold = |word: &str| word.chars().default_case_fold().collect::<String>();
    let source = change.from.map(fold);
    if change.clear {
        words.clear();
    } else if let Some(source) = source {
        words.retain(|word| fold(word) != source);
    }
    if let Some(target) = change.to {
        let folded_target = fold(target);
        let mut existing = false;
        for word in &mut words {
            if fold(word) == folded_target {
                existing = true;
                *word = target.to_owned();
            }
        }
        if !existing {
            words.push(target.to_owned());
        }
    }
    if words.len() > 50 {
        return Err(TopicAssignmentError::Conflict);
    }
    Ok(Json(words))
}

/// Caller holds target Topic locks first and batches resources in UUID order.
/// The live grant, lock version and previous association are checked under
/// the same resource lock used for the change.
pub(crate) async fn change_topic_assignment(
    db: &mut PgConnection,
    id: Uuid,
    user: i32,
    global_agents: bool,
    kind: TopicResourceKind,
    change: TopicAssignment<'_>,
) -> Result<i32, TopicAssignmentError> {
    let locked = lock_candidate(db, id, user, global_agents, kind).await?;
    if locked.topic_id != change.expected_topic_id
        || locked.lock_version != change.expected_lock_version
    {
        return Err(TopicAssignmentError::Conflict);
    }
    let library_move = change.keywords.is_some();
    let words = change
        .keywords
        .map(|keyword_move| move_keywords(locked.keywords.0, keyword_move))
        .transpose()?;
    let assignment = json!({"origin":"manual","topic_id":change.topic_id});
    let version = sqlx::query_scalar(
            "UPDATE public.documents SET topic_id=$2, metadata=jsonb_set(metadata,'{topic_assignment}',$3),
               lock_version=lock_version+1, keywords=COALESCE($4,keywords),
               updated_at=now(), updated_by=$5
             WHERE id=$1 RETURNING lock_version",
        )
        .bind(id)
        .bind(change.topic_id)
        .bind(assignment)
        .bind(words)
        .bind(user)
        .fetch_one(&mut *db)
        .await?;
    if library_move {
        websocket::notify(
            db,
            "document.update",
            None,
            json!({"id":id,"node_kind":"document"}),
        )
        .await?;
    }
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_keyword_can_be_removed_or_replaced_case_insensitively() {
        let words = vec!["Straße".to_owned(), "keep".to_owned(), "EXTRA".to_owned()];
        let updated = move_keywords(
            words.clone(),
            TopicKeywordMove {
                from: Some("STRASSE"),
                to: Some("Extra"),
                clear: false,
            },
        )
        .ok()
        .unwrap();
        assert_eq!(updated.0, ["keep", "Extra"]);
        let cleared = move_keywords(
            words,
            TopicKeywordMove {
                from: None,
                to: None,
                clear: true,
            },
        )
        .ok()
        .unwrap();
        assert!(cleared.0.is_empty());
    }
}

/// Resolve a displayed assignment under the same live rights as the topic
/// catalogue. A changed assignment and an inaccessible resource are indistinguishable.
pub(crate) async fn topic_assignment_manual(
    db: &mut PgConnection,
    id: Uuid,
    topic: Uuid,
    user: i32,
    global_agents: bool,
    kind: TopicResourceKind,
) -> Result<Option<bool>, sqlx::Error> {
    let sql = format!(
        "WITH candidate AS (
            SELECT d.id,d.document_format,d.owner_user_id,d.owner_agent_id,d.share_id,
                   d.read_only,s.global_access,s.group_access,false AS orphan_process,
                   d.metadata->'topic_assignment' AS assignment
            FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
            WHERE d.id=$1 AND d.topic_id=$7 AND d.deleted_at IS NULL AND s.deleted_at IS NULL
              AND s.resource_kind='document' AND CASE WHEN $8 THEN d.document_format='data'
                ELSE d.document_format NOT IN ('dataset','process') END
         )
         SELECT coalesce(candidate.assignment=jsonb_build_object('origin','manual','topic_id',$7::uuid),false)
         FROM candidate JOIN LATERAL ({}) acl ON acl.allowed",
        live_acl::candidate_subquery()
    );
    sqlx::query_scalar(&sql)
        .bind(id)
        .bind(user)
        .bind(None::<i32>)
        .bind(false)
        .bind(global_agents)
        .bind(true)
        .bind(topic)
        .bind(kind == TopicResourceKind::Dataset)
        .fetch_optional(db)
        .await
}
