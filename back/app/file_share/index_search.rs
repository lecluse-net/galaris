//! Candidate selection and provider verification for federated Memory recall.
use crate::{
    app::{document, llm::configured_embeddings},
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::http::HeaderMap;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
    time::Duration,
};
use uuid::Uuid;

type Db = Transaction<'static, Postgres>;

#[derive(sqlx::FromRow, PartialEq, Eq, Hash, Clone)]
pub(crate) struct Hit {
    pub id: Uuid,
    pub source_kind: String,
    source_key: Uuid,
    content_id: Uuid,
    pub uri: String,
    fingerprint: String,
    node: Option<Uuid>,
    binding: Option<String>,
    generation: Option<i32>,
    pub title: String,
    pub revision: Option<i32>,
    pub matched: bool,
    pub html: bool,
    pub excerpt: String,
    #[sqlx(skip)]
    pub metadata: Value,
}

fn sources() -> String {
    concat!(
        include_str!("live_bindings.sql"),
        include_str!("index_search/sources.sql")
    )
    .replace("/* chat attachment */", crate::app::messenger::agent_chat_attachment_sql())
    .replace(
        "/* document rights */",
        &document::agent_graph_references_sql(),
    )
}

fn ranking() -> String {
    let vector = include_str!("search_vector_folded.sql")
        .trim()
        .strip_prefix("GENERATED ALWAYS AS (")
        .and_then(|v| v.strip_suffix(") STORED"))
        .expect("generated passage vector");
    let field = |expr: &str| vector.replace("lower(text)", &format!("lower({expr})"));
    concat!(
        include_str!("index_search/dates.sql"),
        include_str!("index_search/rank.sql")
    )
    .replace("/* title vector */", &field("s.title"))
    .replace("/* summary vector */", &field("coalesce(s.summary,'')"))
    .replace(
        "/* generated vector */",
        &field("concat_ws(' ',s.generated_summary,s.generated_keywords::text)"),
    )
}

struct Request<'a> {
    state: &'a AppState,
    actor: &'a Actor,
    headers: &'a HeaderMap,
    agent: i32,
    criteria: Value,
}

impl Request<'_> {
    async fn admit(&mut self) -> Result<Db, ApiError> {
        let (mut db, grants) = super::access::for_agent_with_grants(
            self.state,
            self.actor,
            self.headers,
            self.agent,
            &["MEMORY_ACCESS", "MEMORY_EDIT", "MEMORY_ADMIN"],
            &["MAIL_ACCESS", "MAIL_EDIT"],
        )
        .await?;
        self.criteria["mail"] = json!(super::access::any(&grants, &["MAIL_ACCESS", "MAIL_EDIT"]));
        sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
        Ok(db)
    }

    async fn rank(&self, db: &mut Db, vector: Option<&str>) -> Result<Vec<Hit>, ApiError> {
        static RANK: LazyLock<String> = LazyLock::new(|| sources() + &ranking());
        Ok(sqlx::query_as(&RANK)
            .bind(self.agent)
            .bind(&self.criteria)
            .bind(vector)
            .fetch_all(&mut **db)
            .await?)
    }
}

pub(crate) async fn search(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    criteria: Value,
    semantic: Option<&str>,
) -> Result<Vec<Hit>, ApiError> {
    let mut request = Request {
        state,
        actor,
        headers,
        agent,
        criteria,
    };
    let mut db = request.admit().await?;
    if !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM public.resource_index_sources)")
        .fetch_one(&mut *db)
        .await?
    {
        return Ok(vec![]);
    }
    let mut vector = None;
    if let Some(query) = semantic
        && let Some(model) = configured_embeddings::current(&mut db).await?
    {
        request.criteria["model"] = json!(model.key());
        static EMBEDDINGS: LazyLock<String> = LazyLock::new(|| {
            sources() + " SELECT EXISTS(SELECT FROM eligible e,options o WHERE e.embedding_model_key=o.model)"
        });
        if sqlx::query_scalar::<_, bool>(&EMBEDDINGS)
            .bind(agent)
            .bind(&request.criteria)
            .fetch_one(&mut *db)
            .await?
        {
            db.commit().await?;
            if let Ok(rows) = model
                .embed(
                    state.encryption.as_deref(),
                    vec![query.to_owned()],
                    Duration::from_secs(5),
                )
                .await
                && let [v] = rows.as_slice()
                && v.len() <= 16_000
                && v.iter().any(|&n| n != 0.0)
                && v.iter().all(|n| n.is_finite())
            {
                vector = Some(json!(v).to_string());
            }
            db = request.admit().await?;
        }
    }
    let mut hits = request.rank(&mut db, vector.as_deref()).await?;
    db.commit().await?;
    if hits.iter().any(|h| h.binding.is_some()) {
        let proofs = probe(state, actor, agent, &hits).await;
        let mut db = request.admit().await?;
        let current: HashSet<_> = request
            .rank(&mut db, vector.as_deref())
            .await?
            .into_iter()
            .collect();
        db.commit().await?;
        hits.retain_mut(|hit| {
            if !current.contains(hit) {
                return false;
            }
            if hit.binding.is_none() {
                return true;
            }
            let Some((name, meta)) = proofs.get(&hit.id) else {
                return false;
            };
            hit.title = name.clone();
            hit.metadata = meta.clone();
            true
        });
    }
    Ok(hits)
}

async fn probe(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    hits: &[Hit],
) -> HashMap<Uuid, (String, Value)> {
    let mut seen = HashSet::new();
    let targets: Vec<_> = hits
        .iter()
        .filter(|h| h.binding.is_some() && seen.insert(h.id))
        .cloned()
        .collect();
    let mut tasks = stream::iter(targets)
        .map(|h| async move {
            #[cfg(target_os = "linux")]
            let descriptor = super::catalogue_resources::indexed_descriptor(
                state,
                actor,
                agent,
                h.node?,
                h.source_key,
                &h.uri,
                &h.fingerprint,
            )
            .await?;
            #[cfg(not(target_os = "linux"))]
            let descriptor = None?;
            Some((h.id, descriptor))
        })
        .buffer_unordered(4);
    let mut proofs = HashMap::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(result) = tasks.next().await {
            if let Some((id, item)) = result {
                proofs.insert(id, item);
            }
        }
    })
    .await;
    proofs
}
