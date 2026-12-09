//! Read-only exact recall of the agent's own independent memories.
//!
//! The caller supplies the authorized agent. Documents, managed projections,
//! sealed contact notes, and evidence requiring its source owner stay outside
//! this port. A miss does not establish that the canonical result is empty.

use serde::Serialize;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

#[derive(Debug, FromRow)]
pub(super) struct OwnedMemory {
    pub id: Uuid,
    pub title: String,
    pub excerpt: String,
    pub revision: i32,
    pub source_refs: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct MemorySearchItem {
    id: Uuid,
    title: String,
    excerpt: String,
    node_kind: &'static str,
    source_refs: Vec<String>,
    uri: String,
    revision: i32,
    chronology: Undated,
    contact_match: bool,
}

#[derive(Serialize, Default)]
struct Undated {
    source_date: Option<String>,
    source_date_origin: Option<String>,
    covered_year: Option<i32>,
    mentioned_year: Option<i32>,
    event_date: Option<String>,
}

impl From<OwnedMemory> for MemorySearchItem {
    fn from(memory: OwnedMemory) -> Self {
        Self {
            id: memory.id,
            title: memory.title,
            excerpt: memory.excerpt,
            node_kind: "memory",
            source_refs: memory.source_refs,
            uri: format!("memory://{}", memory.id),
            revision: memory.revision,
            chronology: Undated::default(),
            contact_match: false,
        }
    }
}

/// Take authorization, validity and the returned evidence from one current
/// statement. Leave dated titles and snippets needing Python's lexical window
/// selection with the reference implementation rather than dropping evidence.
pub(super) async fn owned_reference(
    db: &mut PgConnection,
    agent_id: i32,
    id: Uuid,
) -> Result<Option<OwnedMemory>, sqlx::Error> {
    sqlx::query_as(
        "SELECT m.id, m.title, m.revision, m.search_text AS excerpt,
                ARRAY(SELECT s.source_ref::text FROM public.memory_sources s
                      WHERE s.item_id = m.id ORDER BY s.created_at, s.id) AS source_refs
         FROM public.memory_items m
         JOIN public.agents a ON a.id = m.owner_agent_id AND a.deleted_at IS NULL
         WHERE a.id = $1 AND m.id = $2 AND m.deleted_at IS NULL
           AND current_setting('transaction_isolation') = 'read committed'
           AND m.node_kind = 'memory' AND NOT m.source_managed
           AND m.metadata->>'evidence_validator' IS NULL
           AND m.temporal IS NULL AND normalize(m.title, NFKC) !~ '[0-9]'
           AND char_length(m.search_text) <= 800
           AND (m.valid_from IS NULL OR m.valid_from <= statement_timestamp())
           AND (m.valid_until IS NULL OR m.valid_until > statement_timestamp())
           AND NOT EXISTS (SELECT FROM public.memory_sources s WHERE s.item_id = m.id
                           AND s.metadata->>'evidence_validator' IS NOT NULL)
           AND NOT EXISTS (SELECT FROM public.memory_contact_items c WHERE c.item_id = m.id)
           AND NOT EXISTS (SELECT FROM public.memory_topic_contact_items c WHERE c.item_id = m.id)",
    )
    .bind(agent_id)
    .bind(id)
    .fetch_optional(db)
    .await
}
