//! Internal semantic evidence for library ranking. A caller must authorize
//! the agent again after provider I/O and match each candidate's snapshot
//! against the final admitted page before publishing any excerpt.


use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    app::{
        llm::configured_embeddings::{self, ConfiguredEmbedding},
        memory::projection::INDEX_VERSION,
    },
    core::params::{self, crypto::Encryption},
};

fn selection_statement(template: &str) -> String {
    super::selection_with_catalogue(template, crate::app::file_share::journal_entries_sql())
        .replace(
            "/* complete manifest */",
            include_str!("semantic/complete.sql"),
        )
}

#[cfg(test)]
#[path = "../tests/browse/semantic/mod.rs"]
mod tests;

const QUERY_LENGTH: &str = "MEMORY_RECALL_SEMANTIC_QUERY_MAX_CHARS";

pub(super) struct Prepared {
    model: ConfiguredEmbedding,
    query: String,
}

pub(super) struct Probe {
    key: String,
    vector: Vec<f32>,
}

impl Probe {
    pub(super) fn from_query(key: String, vectors: Vec<Vec<f64>>) -> Result<Self, &'static str> {
        let [row] = vectors.as_slice() else {
            return Err("embedding_unavailable");
        };
        let vector: Vec<f32> = row.iter().map(|&v| v as f32).collect();
        if vector.len() > 16_000
            || vector.iter().any(|v| !v.is_finite())
            || !vector.iter().any(|&v| v != 0.0)
        {
            return Err("embedding_unavailable");
        }
        Ok(Self { key, vector })
    }
}

// Constrain the index check and the nearest-neighbour window before ranking.
// The flag belongs to the provider's criteria, never the incoming JSON.
fn scoped_statement(template: &str, criteria: &Value) -> String {
    if criteria["private_files"] == true {
        selection_statement(&super::file_search::private_template(template))
    } else {
        selection_statement(template)
    }
}

#[derive(Deserialize)]
pub(super) struct Passage {
    #[cfg(test)]
    pub(super) chunk_index: i32,
    pub(super) text: String,
    #[cfg(test)]
    pub(super) locator: Value,
}

#[derive(sqlx::FromRow)]
pub(super) struct Candidate {
    pub(super) id: Uuid,
    pub(super) partial_index: bool,
    pub(super) title: String,
    pub(super) revision: i32,
    pub(super) lock_version: i32,
    pub(super) fingerprint: String,
    pub(super) content_hash: String,
    pub(super) distance: f64,
    #[sqlx(json)]
    pub(super) embedding: Vec<f32>,
    #[sqlx(json)]
    pub(super) passages: Vec<Passage>,
}

pub(super) fn scope(criteria: &Value) -> Value {
    // Hybrid recall ranks ordinary items independently of the forced
    // calendar union and never restricts vectors to lexical matches.
    let mut scoped = criteria.clone();
    if scoped["recall_only"] != true && !scoped["target"].is_null() {
        scoped["target"] = Value::Null;
        scoped["exclude_temporal"] = json!(true);
    }
    for key in ["literal", "folded", "exact_id", "prefix", "ranked"] {
        scoped[key] = Value::Null;
    }
    scoped["reference_ids"] = json!([]);
    scoped["exclude_topic"] = json!(true);
    scoped["now"] = json!(Utc::now());
    scoped
}

async fn available(
    db: &mut PgConnection,
    agent: i32,
    criteria: &Value,
    mail: bool,
    key: &str,
) -> Result<bool, sqlx::Error> {
    let sql = scoped_statement(
        concat!(
            include_str!("semantic/projections.sql"),
            " SELECT EXISTS (SELECT FROM projections)"
        ),
        criteria,
    );
    // Index admission also runs before the first ranked page. Keep its
    // planner settings local even when no earlier browse query ran.
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(agent)
        .bind(scope(criteria))
        .bind(key)
        .bind(i32::from(INDEX_VERSION))
        .bind(mail)
        .bind(None::<&[Uuid]>)
        .bind(json!([]))
        .bind(json!([]))
        .fetch_one(db)
        .await
}

/// A similarity-dependent response can reveal information even when it
/// contains no excerpt. Reuse browse's live admission for both checks.
pub(in crate::app::memory) async fn duplicate_candidates(
    db: &mut PgConnection,
    agent: i32,
    mail: bool,
    key: &str,
    comparison: Option<(&[f32], f64)>,
) -> Result<Vec<crate::app::memory::deduplication::Candidate>, sqlx::Error> {
    let sql = selection_statement(concat!(
        include_str!("semantic/projections.sql"),
        " SELECT memory_id,revision,title,excerpt,document,contact,topic,
                 least(1::float8,greatest(-1::float8,1-distance)) AS similarity
          FROM (
              SELECT DISTINCT ON (p.id) p.id AS memory_id,p.revision,p.title,c.text AS excerpt,p.document,p.contact,p.topic,
                  CASE WHEN $9::text IS NULL THEN 0::float8
                       WHEN p.dimensions=public.vector_dims($9::text::public.vector)
                       THEN c.embedding OPERATOR(public.<=>) $9::text::public.vector END AS distance
              FROM projections p JOIN public.memory_embedding_chunks c
                ON c.item_id=p.id AND c.model_key=$3 AND c.source_fingerprint=p.fingerprint
                AND c.chunk_index BETWEEN 0 AND p.chunk_count-1
              WHERE NOT EXISTS (SELECT FROM public.memory_contact_items d WHERE d.item_id=p.id)
                AND NOT EXISTS (SELECT FROM public.memory_topic_contact_items d WHERE d.item_id=p.id)
              ORDER BY p.id,distance,c.chunk_index
          ) nearest WHERE $9::text IS NULL OR distance <= $10
          ORDER BY distance,memory_id"
    ));
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(agent)
        .bind(json!({
            "now": Utc::now(), "kinds": [], "personal_subject": false, "exclude_temporal": true,
            "exclude_topic": false, "exclude_agent": false, "exclude_managed": false
        }))
        .bind(key)
        .bind(i32::from(INDEX_VERSION))
        .bind(mail)
        .bind(None::<&[Uuid]>)
        .bind(json!([]))
        .bind(json!([]))
        .bind(comparison.map(|(vector, _)| json!(vector).to_string()))
        .bind(comparison.map(|(_, threshold)| 1.0 - threshold))
        .fetch_all(db)
        .await
}

/// Lock the canonical source before re-evaluating the selected Agent's
/// access, version and passage for a Document, Topic or private Contact.
pub(in crate::app::memory) async fn duplicate_projection(
    db: &mut PgConnection,
    agent: i32,
    item: Uuid,
    revision: i32,
    title: &str,
    excerpt: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let lock = format!(
        "SELECT d.id FROM ({}) d JOIN public.memory_items m ON m.id=d.id
         WHERE d.id=$1 AND d.revision=$2 AND d.title=$3 AND m.node_kind='document'
           AND m.deleted_at IS NULL AND NOT EXISTS (
               SELECT FROM public.memory_contact_items WHERE item_id=m.id
           ) AND NOT EXISTS (SELECT FROM public.memory_topic_contact_items WHERE item_id=m.id)
         FOR SHARE OF d, m",
        crate::app::document::memory_projection_sources_sql()
    );
    let document = sqlx::query(sqlx::AssertSqlSafe(lock.as_str()))
        .bind(item)
        .bind(revision)
        .bind(title)
        .fetch_optional(&mut *db)
        .await?
        .is_some();
    if !document
        && sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT m.id FROM public.memory_items m
         WHERE m.id=$1 AND m.revision=$3 AND m.title=$4
           AND ((m.managed_source_kind='messenger_contact' AND m.owner_agent_id=$2)
                OR m.managed_source_kind='topic') AND ({})
         FOR SHARE OF m",
            include_str!("../indexing/eligible.sql")
        )))
        .bind(item)
        .bind(agent)
        .bind(revision)
        .bind(title)
        .fetch_optional(&mut *db)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    let Some(key) = configured_embeddings::current_key(&mut *db).await? else {
        return Ok(None);
    };
    let sql = selection_statement(concat!(
        include_str!("semantic/projections.sql"),
        " SELECT live.item || jsonb_build_object('urls',urls.list, 'primary_url',
              CASE WHEN live.item->>'primary_url'=ANY(urls.list) THEN live.item->>'primary_url' END),
            ARRAY(SELECT c.text FROM public.memory_embedding_chunks c
                WHERE c.item_id=p.id AND c.model_key=$3 AND c.source_fingerprint=p.fingerprint
                AND c.chunk_index BETWEEN 0 AND p.chunk_count-1)
          FROM projections p JOIN potential live ON live.id=p.id
          CROSS JOIN LATERAL (SELECT ARRAY(
              SELECT url FROM public.document_urls WHERE p.document AND document_id=p.id
              UNION SELECT url FROM public.memory_urls WHERE (p.contact OR p.topic) AND memory_node_id=p.id
              ORDER BY url) AS list) urls
          WHERE (p.document OR p.contact OR p.topic)
            AND NOT EXISTS (SELECT FROM public.memory_contact_items d WHERE d.item_id=p.id)
            AND NOT EXISTS (SELECT FROM public.memory_topic_contact_items d WHERE d.item_id=p.id)"
    ));
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    let row = sqlx::query_as::<_, (Value, Vec<String>)>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(agent)
        .bind(json!({
            "now": Utc::now(), "kinds": if document {json!(["document"])} else {json!(["memory"])}, "personal_subject":false,
            "exclude_temporal":true, "exclude_topic":false, "exclude_agent":false, "exclude_managed":false
        }))
        .bind(key)
        .bind(i32::from(INDEX_VERSION))
        .bind(false)
        .bind(&[item][..])
        .bind(json!([]))
        .bind(json!([]))
        .fetch_optional(db)
        .await?;
    let normalize = |text: &str| {
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let expected = normalize(excerpt);
    Ok(row.and_then(|(item, passages)| {
        (!expected.is_empty() && passages.iter().any(|text| normalize(text) == expected))
            .then_some(item)
    }))
}

/// Validate the configured model and index before sending a query. The caller
/// ends this transaction before embed and rolls it back on database errors.
pub(super) async fn prepare(
    db: &mut PgConnection,
    agent: i32,
    criteria: &Value,
    mail: bool,
    query: &str,
) -> Result<Prepared, &'static str> {
    let model = configured_embeddings::current(db)
        .await
        .map_err(|_| "embedding_unavailable")?
        .ok_or("embedding_not_configured")?;
    let stored = params::stored_value_in(&mut *db, QUERY_LENGTH)
        .await
        .map_err(|_| "embedding_unavailable")?;
    let max = params::normalized_runtime_value(QUERY_LENGTH, stored.as_deref())
        .and_then(|value| value.parse::<usize>().ok())
        .ok_or("embedding_unavailable")?;
    if !available(db, agent, criteria, mail, &model.key())
        .await
        .map_err(|_| "semantic_index_unavailable")?
    {
        return Err("embedding_index_empty");
    }
    let normalized = query.split_whitespace().collect::<Vec<_>>().join(" ");
    let query: String = normalized.chars().take(max).collect();
    Ok(Prepared {
        model,
        query: query.trim_end().to_owned(),
    })
}

impl Prepared {
    pub(super) fn into_query(self) -> (String, String) {
        (self.model.key(), self.query)
    }

    pub(super) async fn embed(
        self,
        encryption: Option<&Encryption>,
    ) -> Result<Probe, &'static str> {
        let key = self.model.key();
        let vectors = self
            .model
            .embed(encryption, vec![self.query])
            .await
            .map_err(|_| "embedding_unavailable")?;
        let mut vectors = vectors.into_iter();
        let vector = vectors.next().ok_or("embedding_unavailable")?;
        if vectors.next().is_some() || vector.len() > 16_000 || !vector.iter().any(|&v| v != 0.0) {
            return Err("embedding_unavailable");
        }
        Ok(Probe { key, vector })
    }
}

impl Probe {
    /// Reuse the initial embedding. A missing or stale Topic index never
    /// prevents a lexical or vector search of admitted items.
    pub(super) async fn inferred_topic(
        &self,
        db: &mut PgConnection,
        agent: i32,
        criteria: &Value,
        mail: bool,
    ) -> Result<Option<(Uuid, f64)>, sqlx::Error> {
        const WEIGHT: &str = "MEMORY_RECALL_TOPIC_WEIGHT";
        let value = params::stored_value_in(&mut *db, WEIGHT).await?;
        if !params::normalized_runtime_value(WEIGHT, value.as_deref())
            .and_then(|v| v.parse::<f64>().ok())
            .is_some_and(|weight| weight > 0.0)
            || configured_embeddings::current_key(&mut *db)
                .await?
                .is_none_or(|key| key != self.key)
        {
            return Ok(None);
        }
        let sql = scoped_statement(include_str!("semantic/topic.sql"), criteria).replace(
            "/* canonical projection */",
            include_str!("../indexing/eligible.sql"),
        );
        let topic = sqlx::query_as::<_, (Uuid, f64)>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(agent)
            .bind(scope(criteria))
            .bind(&self.key)
            .bind(i32::from(INDEX_VERSION))
            .bind(mail)
            .bind(None::<&[Uuid]>)
            .bind(json!([]))
            .bind(json!(self.vector).to_string())
            .fetch_optional(db)
            .await?;
        Ok(topic
            .filter(|(_, affinity)| affinity.is_finite() && *affinity >= 0.55)
            .map(|(id, affinity)| (id, affinity.min(1.0))))
    }

    pub(super) async fn candidates(
        &self,
        db: &mut PgConnection,
        agent: i32,
        criteria: &Value,
        mail: bool,
    ) -> Result<Vec<Candidate>, &'static str> {
        let current = configured_embeddings::current_key(db)
            .await
            .map_err(|_| "embedding_unavailable")?;
        if current.is_none_or(|key| key != self.key) {
            return Err("embedding_unavailable");
        }
        let items = self
            .nearest(db, agent, criteria, mail)
            .await
            .map_err(|_| "semantic_search_failed")?;
        if items.is_empty() {
            return Err("no_current_semantic_candidates");
        }
        Ok(items)
    }

    async fn nearest(
        &self,
        db: &mut PgConnection,
        agent: i32,
        criteria: &Value,
        mail: bool,
    ) -> Result<Vec<Candidate>, sqlx::Error> {
        let sql = scoped_statement(
            concat!(
                include_str!("semantic/projections.sql"),
                include_str!("semantic/nearest.sql")
            ),
            criteria,
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(agent)
            .bind(scope(criteria))
            .bind(&self.key)
            .bind(i32::from(INDEX_VERSION))
            .bind(mail)
            .bind(None::<&[Uuid]>)
            .bind(json!([]))
            .bind(json!([]))
            .bind(json!(self.vector).to_string())
            .fetch_all(db)
            .await
    }
}
