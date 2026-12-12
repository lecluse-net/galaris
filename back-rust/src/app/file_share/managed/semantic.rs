//! A search may leave the transaction only after the current owner, MCP tool,
//! file and provider have been checked. The completion repeats those checks.
use super::{passages, source_id, text_source};
use crate::{
    app::{
        document::mcp_reads::Permit,
        llm::{PassageSearch, embedding_router},
    },
    core::{http::ApiError, params::crypto::Encryption, storage},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
type Tx<'a> = Transaction<'a, Postgres>;
const NAMESPACE: &str = "file_search.semantic.v1";

pub(crate) struct Search {
    agent: i32,
    requester: i32,
    file: Uuid,
    sha: String,
    profile: String,
    fingerprint: String,
    cached: Option<Vec<Vec<f64>>>,
    index: PassageSearch,
    grant: (i32, i32, [u8; 32]),
}

impl Search {
    pub(crate) async fn prepare(
        tx: &mut Tx<'_>,
        agent: i32,
        permit: &Permit,
        input: &Value,
        key: Option<&Encryption>,
    ) -> Result<Option<(Self, embedding_router::Accepted)>, ApiError> {
        let uri = input["uri"].as_str().unwrap_or_default();
        let Some(file) = source_id(uri) else {
            return Ok(None);
        };
        let Some(root) = storage::configured_file_root() else {
            return Ok(None);
        };
        let Some((requester, sha, segments)) = sqlx::query_as::<_, (i32, String, Value)>(
            "SELECT a.user_id,f.sha256,d.payload->'passages' FROM files f
            JOIN agents a ON a.id=$2
            JOIN file_derivatives d ON d.file_id=f.id AND d.fingerprint=f.sha256 AND d.namespace=$3
            WHERE f.id=$1 AND a.id=$2 AND a.deleted_at IS NULL AND f.deleted_at IS NULL
            AND f.size_bytes<=100000 AND f.media_type='text/plain'
            AND jsonb_typeof(d.payload->'passages')='array'
            FOR SHARE OF f,a",
        )
        .bind(file)
        .bind(agent)
        .bind(passages::NAMESPACE)
        .fetch_optional(&mut **tx)
        .await?
        else {
            return Ok(None);
        };
        if !text_source(tx, agent, requester, uri)
            .await
            .is_ok_and(|manifest| manifest.sha256 == sha)
        {
            return Ok(None);
        }
        let Ok(bytes) = storage::read_immutable_file(tx, &root, file).await else {
            return Ok(None);
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(None);
        };
        let query = input["query"].as_str().unwrap_or_default().trim();
        let Some(index) = PassageSearch::new(&text, query, segments) else {
            return Ok(None);
        };
        let Some(profile) = embedding_router::search_profile(tx, requester).await? else {
            return Ok(None);
        };
        let fingerprint = hex::encode(Sha256::digest(format!("{sha}:{profile}")));
        let mut batch = vec![query.to_owned()];
        let bodies = index.inputs();
        let cached = if input["refresh"] == true {
            None
        } else {
            sqlx::query_scalar::<_, Value>(
                "SELECT payload FROM file_derivatives WHERE file_id=$1
                AND namespace=$2 AND fingerprint=$3 AND octet_length(payload::text)<4000000",
            )
            .bind(file)
            .bind(NAMESPACE)
            .bind(&fingerprint)
            .fetch_optional(&mut **tx)
            .await?
            .and_then(|v| serde_json::from_value::<Vec<Vec<f64>>>(v).ok())
            .filter(|v| {
                v.len() == bodies.len()
                    && !v[0].is_empty()
                    && v.iter().all(|row| row.len() == v[0].len())
            })
        };
        if cached.is_none() {
            batch.extend(bodies);
        }
        let Some(admission) =
            embedding_router::Accepted::for_file_search(tx, key, requester, agent, batch).await?
        else {
            return Ok(None);
        };
        let grant = (permit.service, permit.connection, permit.signature());
        Ok(Some((
            Self {
                agent,
                requester,
                file,
                sha,
                profile,
                fingerprint,
                cached,
                index,
                grant,
            },
            admission,
        )))
    }

    pub(crate) async fn finish(
        self,
        tx: &mut Tx<'_>,
        permit: &Permit,
        input: &Value,
        mut vectors: Vec<Vec<f64>>,
    ) -> Result<Option<String>, ApiError> {
        if (permit.service, permit.connection, permit.signature()) != self.grant
            || embedding_router::search_profile(tx, self.requester)
                .await?
                .as_ref()
                != Some(&self.profile)
        {
            return Ok(None);
        }
        let uri = input["uri"].as_str().unwrap_or_default();
        if source_id(uri) != Some(self.file) {
            return Ok(None);
        }
        let Ok(manifest) = text_source(tx, self.agent, self.requester, uri).await else {
            return Ok(None);
        };
        if manifest.sha256 != self.sha {
            return Ok(None);
        }
        let save = self.cached.is_none();
        if let Some(rows) = self.cached {
            vectors.extend(rows);
        }
        let limit = input["max_results"].as_u64().unwrap_or(5) as usize;
        let Some(quotes) = self.index.hybrid(&vectors, limit) else {
            return Ok(None);
        };
        // Never cache the question vector or individual answers.
        if save && serde_json::to_vec(&vectors[1..]).is_ok_and(|v| v.len() <= 3_000_000) {
            sqlx::query(
                "INSERT INTO file_derivatives(id,file_id,namespace,fingerprint,payload)
                VALUES(gen_random_uuid(),$1,$2,$3,$4) ON CONFLICT(file_id,namespace)
                DO UPDATE SET fingerprint=excluded.fingerprint,payload=excluded.payload",
            )
            .bind(self.file)
            .bind(NAMESPACE)
            .bind(self.fingerprint)
            .bind(json!(&vectors[1..]))
            .execute(&mut **tx)
            .await?;
        }
        Ok(Some(passages::render(input, &manifest, quotes, true)))
    }
}
