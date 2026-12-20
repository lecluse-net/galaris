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
    id: Uuid,
    topic_id: Option<Uuid>,
    lock_version: i32,
    keywords: Json<Vec<String>>,
    can_write: bool,
}

async fn lock_candidates(
    db: &mut PgConnection,
    ids: &[Uuid],
    user: i32,
    global_agents: bool,
    kind: TopicResourceKind,
) -> Result<Vec<LockedCandidate>, TopicAssignmentError> {
    // Both resource kinds target canonical Documents. A legacy-only row
    // is not a writable Data document.
    let prelude = "SELECT d.id,d.topic_id,d.lock_version,d.keywords,d.document_format,
                d.owner_user_id,d.owner_agent_id,d.share_id,d.read_only,s.global_access,s.group_access,
                false AS orphan_process
         FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
         WHERE d.id=ANY($1) AND d.deleted_at IS NULL AND s.deleted_at IS NULL
           AND s.resource_kind='document'
           AND CASE WHEN $7 THEN d.document_format='data'
               ELSE d.document_format NOT IN ('dataset','process') END
         ORDER BY d.id FOR UPDATE OF d,s";
    let acl = live_acl::candidate_subquery();
    let sql = format!(
        "WITH candidate AS MATERIALIZED ({prelude})
         SELECT candidate.id,candidate.topic_id,candidate.lock_version,candidate.keywords,acl.can_write
         FROM candidate CROSS JOIN LATERAL ({acl}) acl ORDER BY candidate.id"
    );
    Ok(sqlx::query_as(&sql)
        .bind(ids)
        .bind(user)
        .bind(None::<i32>)
        .bind(false) // Processes are not assignable here.
        .bind(global_agents)
        .bind(true)
        .bind(kind == TopicResourceKind::Dataset)
        .fetch_all(db)
        .await?)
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
    write_assignments(db, user, global_agents, kind, vec![(id, change)])
        .await?
        .ok_or(TopicAssignmentError::Missing)
}

/// Topic validates the move and locks destination topics before entering here.
/// Check the entire ordered selection before any write or notification.
pub(crate) async fn change_topic_assignments(
    db: &mut PgConnection,
    user: i32,
    global_agents: bool,
    kind: TopicResourceKind,
    changes: Vec<(Uuid, TopicAssignment<'_>)>,
) -> Result<(), TopicAssignmentError> {
    write_assignments(db, user, global_agents, kind, changes).await?;
    Ok(())
}

async fn write_assignments(
    db: &mut PgConnection,
    user: i32,
    global_agents: bool,
    kind: TopicResourceKind,
    changes: Vec<(Uuid, TopicAssignment<'_>)>,
) -> Result<Option<i32>, TopicAssignmentError> {
    if changes.is_empty() {
        return Ok(None);
    }
    let ids: Vec<_> = changes.iter().map(|(id, _)| *id).collect();
    let mut locked = lock_candidates(db, &ids, user, global_agents, kind).await?.into_iter();
    let mut topics = Vec::with_capacity(ids.len());
    let mut keywords = Vec::with_capacity(ids.len());
    let mut notices = Vec::new();
    for (id, change) in changes {
        let row = locked.next().filter(|row| row.id == id && row.can_write)
            .ok_or(TopicAssignmentError::Missing)?;
        if row.topic_id != change.expected_topic_id || row.lock_version != change.expected_lock_version {
            return Err(TopicAssignmentError::Conflict);
        }
        topics.push(change.topic_id);
        keywords.push(if let Some(update) = change.keywords {
            notices.push(json!({"id":id,"node_kind":"document"}));
            Some(move_keywords(row.keywords.0, update)?)
        } else {
            None
        });
    }
    // Only the single-resource endpoint needs a new version. Never pair
    // unordered RETURNING rows with the batch's input order.
    let (count, version): (i64, Option<i32>) = sqlx::query_as(
        "WITH updated AS (
         UPDATE public.documents d SET topic_id=c.topic,
             metadata=jsonb_set(d.metadata,'{topic_assignment}',
                 jsonb_build_object('origin','manual','topic_id',c.topic)),
             lock_version=d.lock_version+1, keywords=COALESCE(c.words,d.keywords),
             updated_at=now(), updated_by=$4
         FROM unnest($1::uuid[],$2::uuid[],$3::jsonb[]) AS c(id,topic,words)
         WHERE d.id=c.id RETURNING d.lock_version)
         SELECT count(*), CASE WHEN count(*)=1 THEN max(lock_version) END FROM updated",
    )
    .bind(&ids)
    .bind(&topics)
    .bind(&keywords)
    .bind(user)
    .fetch_one(&mut *db)
    .await?;
    if count != ids.len() as i64 {
        return Err(TopicAssignmentError::Conflict);
    }
    if !notices.is_empty() {
        websocket::notify_many(db, "document.update", None, notices).await?;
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
