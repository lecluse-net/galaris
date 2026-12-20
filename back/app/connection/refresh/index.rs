use super::*;
use crate::app::llm::configured_embeddings;
use sha2::{Digest, Sha256};
use std::{fmt::Write, time::Duration};
use tokio::sync::Mutex;

// Two simultaneous scoped refreshes can see the same cold catalogue. Keep
// the locks bounded and wait without holding a database connection. A hash
// collision only serializes the tasks, it never shares data between agents.
static INDEX_LOCKS: [Mutex<()>; 64] = [const { Mutex::const_new(()) }; 64];

enum ProjectionFailure {
    Provider,
    Storage,
}

impl From<sqlx::Error> for ProjectionFailure {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}

#[derive(Serialize)]
pub(super) struct Document {
    pub definition_fingerprint: String,
    runtime: String,
    pub name: String,
    description: String,
    parameters_json_schema: Value,
    search_text: String,
}

fn normalized(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= limit {
        return text;
    }
    format!(
        "{}…",
        text.chars().take(limit - 1).collect::<String>().trim_end()
    )
}

fn schema(raw: &Value) -> (Value, String) {
    let mut properties = serde_json::Map::new();
    let mut fields = Vec::new();
    let names = raw["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .collect::<BTreeMap<_, _>>();
    let required = raw["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| names.keys().any(|k| k.as_str() == *s))
        .take(100)
        .map(|s| s.chars().take(200).collect::<String>())
        .collect::<Vec<_>>();
    for (name, property) in names.into_iter().take(100) {
        let key = name.chars().take(200).collect::<String>();
        let mut item = json!({});
        let kind = match &property["type"] {
            Value::String(t) => {
                item["type"] = json!(t);
                t.clone()
            }
            Value::Array(types) => {
                item["type"] = json!(types);
                types
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("|")
            }
            _ => "any".into(),
        };
        let description = normalized(property["description"].as_str().unwrap_or_default(), 500);
        let marker = if required.contains(&key) {
            " required"
        } else {
            ""
        };
        let mut field = format!("{key} ({kind}{marker})");
        if !description.is_empty() {
            item["description"] = json!(description);
            field.push_str(": ");
            field.push_str(&normalized(&description, 160));
        }
        if let Some(values) = property["enum"].as_array().filter(|v| !v.is_empty()) {
            item["enum"] = Value::Array(
                values
                    .iter()
                    .take(20)
                    .map(|v| {
                        let s = match v {
                            Value::String(s) => s.clone(),
                            Value::Null => "None".into(),
                            Value::Bool(true) => "True".into(),
                            Value::Bool(false) => "False".into(),
                            _ => v.to_string(),
                        };
                        Value::String(s.chars().take(100).collect())
                    })
                    .collect(),
            );
        }
        properties.insert(key, item);
        fields.push(field)
    }
    let mut schema = json!({"type":"object","properties":properties});
    if !required.is_empty() {
        schema["required"] = json!(required)
    }
    (schema, fields.join("; "))
}

impl Document {
    pub(super) fn new(
        runtime: &str,
        name: &str,
        description: &str,
        raw: &Value,
        effect: Option<&Value>,
    ) -> Self {
        let mut name = name;
        while let Some(next) = ["mcp__galaris__", "mcp_galaris_", "galaris_"]
            .into_iter()
            .find_map(|prefix| name.strip_prefix(prefix))
        {
            name = next;
        }
        let name = name.trim().to_owned();
        let description = normalized(description, 4000);
        let (parameters_json_schema, search_text) = schema(raw);
        let mut identity = json!({"contract":1,"runtime":runtime,"name":name,"description":description,"parameters":parameters_json_schema});
        if let Some(effect) = effect {
            identity["effect"] = effect.clone()
        }
        // Match json.dumps(sort_keys=True, ensure_ascii=True, separators=(",",":")).
        identity.sort_all_objects();
        let mut ascii = String::new();
        for ch in identity.to_string().chars() {
            if ch.is_ascii() && ch != '\u{7f}' {
                ascii.push(ch)
            } else {
                for unit in ch.encode_utf16(&mut [0; 2]) {
                    write!(ascii, "\\u{unit:04x}").unwrap()
                }
            }
        }
        let definition_fingerprint = hex::encode(Sha256::digest(ascii.as_bytes()));
        Self {
            definition_fingerprint,
            runtime: runtime.into(),
            name,
            description,
            parameters_json_schema,
            search_text,
        }
    }
    fn text(&self) -> String {
        let mut result = self.name.clone();
        if !self.description.is_empty() {
            result.push('\n');
            result.push_str(&self.description)
        }
        if !self.search_text.is_empty() {
            result.push_str("\nInputs: ");
            result.push_str(&self.search_text)
        }
        result
    }
}

pub(super) async fn write(
    state: &AppState,
    documents: BTreeMap<String, Document>,
    force: bool,
    prune: bool,
    started: chrono::DateTime<chrono::Utc>,
    report: &mut Report,
) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    let keys = documents.keys().cloned().collect::<Vec<_>>();
    let rows = documents.values().collect::<Vec<_>>();
    for chunk in rows.chunks(256) {
        sqlx::query("INSERT INTO public.tool_search_documents
            (definition_fingerprint,runtime,name,description,parameters_json_schema,search_text)
            SELECT definition_fingerprint,runtime,name,description,parameters_json_schema,search_text
            FROM jsonb_to_recordset($1::jsonb) AS d(definition_fingerprint text,runtime text,name text,description text,parameters_json_schema jsonb,search_text text)
            ON CONFLICT(definition_fingerprint) DO UPDATE SET last_seen_at=clock_timestamp()")
            .bind(json!(chunk)).execute(&mut *tx).await?;
    }
    if prune {
        report.documents_pruned = sqlx::query(
            "DELETE FROM public.tool_search_documents
            WHERE last_seen_at<$1 AND NOT(definition_fingerprint=ANY($2))",
        )
        .bind(started)
        .bind(&keys)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    }
    tx.commit().await?;
    report.documents_indexed = documents.len();
    if rows.is_empty() {
        report.degradation_reason = Some("empty_catalog");
        return Ok(());
    }
    match embed(state, &rows, &keys, force).await {
        Ok(None) => report.degradation_reason = Some("embedding_not_configured"),
        Ok(Some(n)) => {
            report.embeddings_refreshed = n;
            report.semantic_available = true
        }
        Err(ProjectionFailure::Provider) => {
            report.degradation_reason = Some("embedding_unavailable")
        }
        Err(ProjectionFailure::Storage) => {
            report.degradation_reason = Some("semantic_projection_failed")
        }
    }
    Ok(())
}

async fn embed(
    state: &AppState,
    entries: &[&Document],
    keys: &[String],
    force: bool,
) -> Result<Option<u64>, ProjectionFailure> {
    let mut digest = Sha256::new();
    for key in keys {
        digest.update(key.as_bytes());
    }
    let slot = usize::from(digest.finalize()[0]) % INDEX_LOCKS.len();
    let _guard = INDEX_LOCKS[slot].lock().await;
    let mut db = state.pool.acquire().await?;
    let Some(model) = configured_embeddings::current(&mut db).await? else {
        return Ok(None);
    };
    let key = model.key();
    let indexed=sqlx::query_as::<_,(String,i32)>("SELECT definition_fingerprint,dimensions FROM public.tool_search_documents
        WHERE definition_fingerprint=ANY($1) AND model_key=$2 AND dimensions IS NOT NULL AND embedding IS NOT NULL")
        .bind(keys).bind(&key).fetch_all(&mut *db).await?.into_iter().collect::<BTreeMap<_,_>>();
    drop(db);
    let known = indexed.values().copied().collect::<BTreeSet<_>>();
    let dimensions = if known.len() == 1 && !force {
        *known.first().unwrap()
    } else {
        let probe = model
            .embed(
                state.encryption.as_deref(),
                vec![entries[0].text()],
                Duration::from_secs(5),
            )
            .await
            .map_err(|_| ProjectionFailure::Provider)?;
        probe
            .first()
            .filter(|v| !v.is_empty())
            .ok_or(ProjectionFailure::Provider)?
            .len() as i32
    };
    let pending = entries
        .iter()
        .copied()
        .filter(|doc| force || indexed.get(&doc.definition_fingerprint) != Some(&dimensions))
        .collect::<Vec<_>>();
    if pending.is_empty() {
        return Ok(Some(0));
    }
    let mut vectors = Vec::new();
    for batch in pending.chunks(64) {
        let output = model
            .embed(
                state.encryption.as_deref(),
                batch.iter().map(|d| d.text()).collect(),
                Duration::from_secs(30),
            )
            .await
            .map_err(|_| ProjectionFailure::Provider)?;
        if output.len() != batch.len() || output.iter().any(|v| v.len() != dimensions as usize) {
            return Err(ProjectionFailure::Provider);
        }
        vectors.extend(output);
    }
    let mut tx = state.pool.begin().await?;
    if configured_embeddings::current(&mut tx)
        .await?
        .is_none_or(|m| m.key() != key)
    {
        return Err(ProjectionFailure::Storage);
    }
    let mut updated = 0;
    // Keep the catalogue's fingerprint lock order even when overlapping
    // refreshes run on different servers. Bound each statement to one batch.
    for (docs, vectors) in pending.chunks(64).zip(vectors.chunks(64)) {
        let keys = docs.iter().map(|d| d.definition_fingerprint.as_str()).collect::<Vec<_>>();
        let embeddings = vectors.iter().map(|v| json!(v).to_string()).collect::<Vec<_>>();
        updated += sqlx::query(
            "WITH pending AS (
                SELECT d.definition_fingerprint, batch.embedding
                FROM unnest($1::text[],$5::text[]) batch(fingerprint,embedding)
                JOIN public.tool_search_documents d ON d.definition_fingerprint=batch.fingerprint
                WHERE $6 OR d.model_key IS DISTINCT FROM $2 OR d.dimensions IS DISTINCT FROM $4
                   OR d.embedding IS NULL
                ORDER BY d.definition_fingerprint FOR UPDATE OF d
             )
             UPDATE public.tool_search_documents d SET model_key=$2,model_code=$3,dimensions=$4,
                embedding=p.embedding::public.vector,updated_at=clock_timestamp()
             FROM pending p WHERE d.definition_fingerprint=p.definition_fingerprint",
        )
        .bind(keys)
        .bind(&key)
        .bind(model.code())
        .bind(dimensions)
        .bind(embeddings)
        .bind(force)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    }
    tx.commit().await?;
    Ok(Some(updated))
}

#[test]
fn shared_index_matches_python_catalogue_for_public_unicode_metadata() {
    // Produced by app.services.catalog.catalog_entry_from_definition.
    let doc = Document::new(
        "internal",
        "mcp__galaris__find",
        " chercher   été 🎉 ",
        &json!({
            "properties":{"query":{"type":"string","default":"hidden","description":" Text "}},
            "required":["query"]
        }),
        None,
    );
    assert_eq!(
        doc.definition_fingerprint,
        "1abb5dd01955a67819414761d7b6e420e133791d8294c6c028c7d5d15e7b3bf0"
    );
    assert_eq!(
        doc.text(),
        "find\nchercher été 🎉\nInputs: query (string required): Text"
    );
    assert!(!doc.parameters_json_schema.to_string().contains("hidden"));
}
