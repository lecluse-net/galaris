//! Maintenance evidence is read and proposed inside the caller's transaction.
//! Findings are durable, tied to the exact item revisions and never cached.
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgConnection, QueryBuilder};
use uuid::Uuid;

use super::projection::digest;

mod files;
mod merge;
mod resolution;
pub(super) use resolution::Target;

#[derive(Serialize, sqlx::FromRow)]
pub(super) struct Finding {
    pub(super) id: Uuid,
    pub(super) kind: String,
    primary_item_id: Uuid,
    related_item_id: Option<Uuid>,
    pub(super) primary_revision: i32,
    pub(super) related_revision: Option<i32>,
    score: Option<f64>,
    pub(super) threshold: f64,
    proposed_action: String,
    pub(super) status: String,
    pub(super) details: Value,
    detected_at: DateTime<Utc>,
    resolved_at: Option<DateTime<Utc>>,
}

pub(super) struct Policy {
    pub(super) similarity: f64,
    pub(super) aging_days: i32,
    pub(super) aging: bool,
    pub(super) contradiction: bool,
}

pub(super) async fn list(
    db: &mut PgConnection,
    agent: i32,
    status: &str,
    item: Option<Uuid>,
    limit: i64,
    policy: Policy,
) -> Result<Vec<Finding>, sqlx::Error> {
    // Take item locks before finding locks, in the same order as Memory edits
    // and forgetting. Reopening must use the revisions committed by those writers.
    let items = sqlx::query_scalar::<_, Uuid>(include_str!("library_state/lock_finding_items.sql"))
        .bind(agent)
        .fetch_all(&mut *db)
        .await?;
    sqlx::query(include_str!("library_state/reconcile_findings.sql"))
        .bind(agent)
        .bind(policy.similarity)
        .bind(policy.aging_days)
        .bind(policy.aging)
        .bind(policy.contradiction)
        .bind(items)
        .execute(&mut *db)
        .await?;
    sqlx::query_as::<_, Finding>(
        "SELECT f.id, f.kind, f.primary_item_id, f.related_item_id, f.primary_revision,
                f.related_revision, f.score, f.threshold, f.proposed_action, f.status,
                f.details, f.detected_at, f.resolved_at
         FROM public.memory_findings f
         JOIN public.memory_items primary_item ON primary_item.id = f.primary_item_id
         LEFT JOIN public.memory_items related_item ON related_item.id = f.related_item_id
         WHERE primary_item.owner_agent_id = $1 AND primary_item.deleted_at IS NULL
           AND f.status = $2
           AND (f.related_item_id IS NULL OR related_item.owner_agent_id = $1)
           AND ($3::uuid IS NULL OR $3 IN (f.primary_item_id, f.related_item_id))
         ORDER BY f.detected_at DESC, f.id
         LIMIT $4",
    )
    .bind(agent)
    .bind(status)
    .bind(item)
    .bind(limit)
    .fetch_all(db)
    .await
}

#[derive(sqlx::FromRow)]
pub(crate) struct FindingCandidate {
    pub(crate) id: Uuid,
    pub(crate) revision: i32,
    pub(crate) title: String,
    pub(crate) search_text: String,
    pub(crate) temporal: Option<Value>,
    pub(crate) fact: Option<Value>,
    pub(crate) managed_source_kind: Option<String>,
    pub(crate) backed: bool,
    pub(crate) meaningful_at: DateTime<Utc>,
    pub(crate) old: bool,
    pub(crate) score: Option<f64>,
    pub(crate) contact: Option<Uuid>,
    pub(crate) topics: Vec<Uuid>,
}

pub(crate) async fn finding_candidates(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
    key: Option<String>,
    threshold: f64,
) -> Result<Vec<FindingCandidate>, sqlx::Error> {
    // Lock the inspected item first. Only the matching revision's vectors can
    // supply evidence, and every related item belongs to the same agent.
    let fingerprint: String = sqlx::query_scalar(
        "SELECT semantic_fingerprint FROM public.memory_items
         WHERE id=$1 AND owner_agent_id=$2 AND node_kind='memory'
           AND NOT source_managed AND deleted_at IS NULL FOR SHARE",
    )
    .bind(id)
    .bind(agent)
    .fetch_one(&mut *db)
    .await?;
    sqlx::query_as(include_str!("findings.sql"))
        .bind(id)
        .bind(key)
        .bind(fingerprint)
        .bind(agent)
        .bind(threshold)
        .fetch_all(db)
        .await
}

pub(crate) struct ProposedFinding {
    pub(crate) kind: &'static str,
    pub(crate) primary: (Uuid, i32),
    pub(crate) related: Option<(Uuid, i32)>,
    pub(crate) score: Option<f64>,
    pub(crate) threshold: f64,
    pub(crate) action: &'static str,
    pub(crate) details: Value,
}

impl ProposedFinding {
    fn fingerprint(&self) -> String {
        let mut keys = vec![format!("{}@{}", self.primary.0, self.primary.1)];
        if let Some((id, revision)) = self.related {
            keys.push(format!("{id}@{revision}"));
            keys.sort();
        }
        digest(&format!("{}:{}", self.kind, keys.join(":")))
    }
}

pub(crate) async fn propose_findings(
    db: &mut PgConnection,
    proposals: &[ProposedFinding],
) -> Result<u64, sqlx::Error> {
    let mut inserted = 0;
    for batch in proposals.chunks(250) {
        let mut write = QueryBuilder::new(
            "INSERT INTO public.memory_findings
             (id,kind,primary_item_id,related_item_id,primary_revision,related_revision,
              score,threshold,proposed_action,fingerprint,details) ",
        );
        write.push_values(batch, |mut row, proposal| {
            row.push("gen_random_uuid()")
                .push_bind(proposal.kind)
                .push_bind(proposal.primary.0)
                .push_bind(proposal.related.map(|(id, _)| id))
                .push_bind(proposal.primary.1)
                .push_bind(proposal.related.map(|(_, revision)| revision))
                .push_bind(proposal.score)
                .push_bind(proposal.threshold)
                .push_bind(proposal.action)
                .push_bind(proposal.fingerprint())
                .push_bind(&proposal.details);
        });
        write.push(" ON CONFLICT(fingerprint) DO NOTHING");
        inserted += write.build().execute(&mut *db).await?.rows_affected();
    }
    Ok(inserted)
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_findings_keep_all_candidates_above_threshold()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        app::memory::router::tests::seed_agent,
        core::{database, settings::Settings},
    };
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, _, _) = seed_agent(&mut tx).await?;
    let (peer, _, _) = seed_agent(&mut tx).await?;
    let mut eligible = [(); 12].map(|_| Uuid::new_v4());
    eligible.sort();
    let [foreign, stale, below] = [(); 3].map(|_| Uuid::new_v4());
    let mut ids = eligible.to_vec();
    ids.extend([foreign, stale, below]);
    sqlx::query(
        "INSERT INTO public.memory_items (id,owner_agent_id,resource_id,content_hash)
         SELECT id,CASE WHEN id=$2 THEN $3::integer ELSE $4::integer END,id::text,repeat('a',64)
         FROM unnest($1::uuid[]) AS notes(id)",
    )
    .bind(&ids)
    .bind(foreign)
    .bind(peer)
    .bind(agent)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.memory_embedding_chunks
         (item_id,source_fingerprint,model_key,model_code,dimensions,chunk_index,text,embedding)
         SELECT id,CASE WHEN id=$2 THEN 'old' ELSE semantic_fingerprint END,
                'fixture','fixture',2,0,'passage',
                (CASE WHEN id=$3 THEN '[0,1]' ELSE '[1,0]' END)::public.vector
         FROM public.memory_items WHERE id=ANY($1)",
    )
    .bind(&ids)
    .bind(stale)
    .bind(below)
    .execute(&mut *tx)
    .await?;
    let notes = finding_candidates(&mut tx, agent, eligible[0], Some("fixture".into()), 0.9).await?;
    assert_eq!(notes.iter().map(|n| n.id).collect::<Vec<_>>(), eligible);
    tx.rollback().await?;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_findings_deduplicate_reversed_pairs_per_revision()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        app::memory::router::tests::seed_agent,
        core::{database, settings::Settings},
    };
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, _, _) = seed_agent(&mut tx).await?;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_items (id,owner_agent_id,resource_id,revision,content_hash)
         VALUES($1,$3,$1::uuid::text,2,repeat('a',64)),($2,$3,$2::uuid::text,4,repeat('b',64))",
    )
    .bind(first)
    .bind(second)
    .bind(agent)
    .execute(&mut *tx)
    .await?;
    let pair = |primary, related| ProposedFinding {
        kind: "duplicate",
        primary,
        related: Some(related),
        score: Some(0.9),
        threshold: 0.8,
        action: "merge",
        details: serde_json::json!({}),
    };
    let proposals = [pair((first, 2), (second, 4)), pair((second, 4), (first, 2))];
    assert_eq!(propose_findings(&mut tx, &proposals).await?, 1);
    assert_eq!(propose_findings(&mut tx, &proposals).await?, 0);
    sqlx::query("UPDATE public.memory_items SET revision=3 WHERE id=$1")
        .bind(first)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        propose_findings(&mut tx, &[pair((first, 3), (second, 4))]).await?,
        1
    );
    tx.rollback().await?;
    Ok(())
}
