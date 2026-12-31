//! Native Document history and sharing reads under both actors’ live rights.
use crate::app::{
    inference::contracts::InferenceError,
    services::native_capabilities::{self, DocumentRead},
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
mod pixel_diff;
pub(super) type Tx<'a> = Transaction<'a, Postgres>;
pub(super) const DENIED: InferenceError = InferenceError::Forbidden;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid document revision request.");
pub(super) fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(crate) fn schema(op: DocumentRead) -> Value {
    let mut schema = json!({"type":"object","additionalProperties":false,"required":["document_id"],
        "properties":{"document_id":{"type":"string","pattern":"^document://[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}$"}}});
    match op {
        DocumentRead::Schemes => {
            return json!({"type":"object","properties":{},"additionalProperties":false});
        }
        DocumentRead::Search => return super::file_search::schema(),
        DocumentRead::Query => return super::data_query::schema(),
        DocumentRead::Chart => return super::chart::schema(),
        DocumentRead::Sharing => {
            schema["properties"] = json!({"document_id":{"type":"string"},"kind":{"enum":["agent","user","team",null]},
                "search":{"type":"string","default":""},"limit":{"type":"integer","minimum":1,"default":50},
                "offset":{"type":"integer","minimum":0,"default":0}});
        }
        DocumentRead::List => {
            schema["properties"]["offset"] = json!({"type":"integer","minimum":0,"default":0});
            schema["properties"]["limit"] =
                json!({"type":"integer","minimum":1,"default":20});
        }
        DocumentRead::Compare => {
            schema["required"] = json!(["document_id", "before_revision", "after_revision"]);
            for key in ["before_revision", "after_revision"] {
                schema["properties"][key] = json!({"type":"integer","minimum":1});
            }
            schema["properties"]["region"] = json!({
                "type":["object","null"],"required":["x","y","width","height"],
                "additionalProperties":false,"properties":{
                    "x":{"type":"integer","minimum":0},"y":{"type":"integer","minimum":0},
                    "width":{"type":"integer","minimum":1},"height":{"type":"integer","minimum":1}
                }
            });
        }
    }
    schema
}

pub(crate) struct Permit {
    pub(crate) service: i32,
    pub(crate) connection: i32,
    pub(super) agent: i32,
    pub(super) user: i32,
    pub(super) work: Option<Uuid>,
    pub(super) documents: bool,
    pub(crate) file_tools: bool,
    pub(super) private_memory: bool,
    pub(crate) memory_origin: crate::app::memory::FileOrigin,
    scope: String,
    op: DocumentRead,
}
pub(crate) async fn authorize(
    tx: &mut Tx<'_>,
    agent: i32,
    user: Option<i32>,
    work: Option<Uuid>,
    op: DocumentRead,
) -> Result<Permit, InferenceError> {
    offer(tx,agent,user,work,op,&mut Default::default()).await
}

pub(crate) async fn offer(
    tx: &mut Tx<'_>,
    agent: i32,
    user: Option<i32>,
    work: Option<Uuid>,
    op: DocumentRead,
    approval: &mut native_capabilities::ConversationApproval,
) -> Result<Permit, InferenceError> {
    let (service, connection, scope, manager) =
        native_capabilities::document_offer_with_manager(tx, agent, op.tool(), approval).await?;
    let user = user.unwrap_or(manager);
    let documents = op != DocumentRead::Chart
        && crate::core::authorize::lock_any(
            tx,
            user,
            None,
            &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
        )
        .await
        .map_err(storage)?;
    // File Sharing also serves providers with independent live permissions.
    // Keep the Document grant in the permit for URI dispatch and replay.
    if !documents
        && !matches!(
            op,
            DocumentRead::Chart | DocumentRead::Search | DocumentRead::Schemes
        )
    {
        return Err(DENIED);
    }
    if !documents && op != DocumentRead::Chart {
        crate::core::user::lock_auth_version(tx, user)
            .await
            .map_err(storage)?
            .ok_or(DENIED)?;
    }
    Ok(Permit {
        service,
        connection,
        scope,
        work,
        agent,
        user,
        documents,
        file_tools: false,
        private_memory: false,
        memory_origin: work.into(),
        op,
    })
}

impl Permit {
    pub(crate) fn with_private_memory(mut self, allowed: bool) -> Self {
        self.private_memory =
            allowed && matches!(self.op, DocumentRead::Search | DocumentRead::Schemes);
        self
    }

    pub(crate) fn signature(&self) -> [u8; 32] {
        let mut identity = json!([self.user, self.agent, self.scope, self.op.tool().name]);
        if matches!(self.op, DocumentRead::Search | DocumentRead::Schemes) {
            identity = json!([identity, self.documents, self.private_memory]);
        }
        Sha256::digest(identity.to_string()).into()
    }
    /// Only the authorization behind a sealed result is live. History
    /// pagination, comparison and chart generation have already completed.
    pub(crate) async fn authorize_observation(
        &self, tx: &mut Tx<'_>, args: &Map<String, Value>, result: &Value,
    ) -> Result<(), InferenceError> {
        match self.op {
            DocumentRead::Schemes => return super::file_search::authorize_schemes(tx, self, result).await,
            DocumentRead::Chart => return Ok(()),
            // Query and search results carry their own per-resource proofs.
            DocumentRead::Query | DocumentRead::Search => return Err(DENIED),
            DocumentRead::Sharing | DocumentRead::List | DocumentRead::Compare => {}
        }
        let id = document_id(args.get("document_id").ok_or(DENIED)?)?;
        let sql = format!("{} SELECT id FROM access WHERE allowed AND
            (NOT $5 OR (owner_agent_id IS NOT NULL AND (owner_agent_id=$3 OR (NOT read_only AND agent_write))))",
            access_query(self.op != DocumentRead::Sharing));
        sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id).bind(self.user).bind(self.agent).bind(&self.scope)
            .bind(self.op == DocumentRead::Sharing)
            .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        Ok(())
    }

    pub(crate) async fn read(
        &self,
        tx: &mut Tx<'_>,
        args: &Map<String, Value>,
    ) -> Result<String, InferenceError> {
        let input = Value::Object(args.clone());
        if !jsonschema::validator_for(&schema(self.op))
            .map_err(|_| InferenceError::Storage)?
            .is_valid(&input)
        {
            return Err(INVALID);
        }
        if self.op == DocumentRead::Schemes {
            return super::file_search::schemes(tx, self).await;
        }
        if self.op == DocumentRead::Search {
            return super::file_search::search(tx, self, &input).await;
        }
        if self.op == DocumentRead::Query {
            return super::data_query::read(tx, self, &input).await;
        }
        if self.op == DocumentRead::Chart {
            return super::chart::render(&input);
        }
        let id = document_id(&input["document_id"])?;
        let uri = format!("document://{id}");
        let access = access_query(self.op != DocumentRead::Sharing);
        let value = match self.op {
            DocumentRead::Chart
            | DocumentRead::Query
            | DocumentRead::Search
            | DocumentRead::Schemes => return Err(INVALID),
            DocumentRead::Sharing => {
                use caseless::Caseless;
                let sharing = sharing(tx, id, self.user, self.agent, &self.scope).await?;
                let mut state = json!(sharing.state);
                let fold = |s: &str| s.chars().default_case_fold().collect::<String>();
                let search = fold(input["search"].as_str().unwrap_or("").trim());
                let options = state["options"]
                    .as_array_mut()
                    .ok_or(InferenceError::Storage)?;
                options.retain(|entry| {
                    (input["kind"].is_null() || entry["kind"] == input["kind"])
                        && fold(entry["label"].as_str().unwrap_or("")).contains(&search)
                });
                let total = options.len();
                let offset = input["offset"].as_u64().unwrap_or(0) as usize;
                let limit = input["limit"].as_u64().unwrap_or(50) as usize;
                options.drain(..offset.min(total));
                options.truncate(limit);
                state["total"] = json!(total);
                state["has_more"] = json!(offset.saturating_add(limit) < total);
                state
            }
            DocumentRead::List => {
                let offset = input["offset"].as_i64().unwrap_or(0);
                let limit = input["limit"].as_i64().unwrap_or(20);
                let query = format!(
                    "{access} {}",
                    include_str!("history.sql")
                        .replace("$7", "$5")
                        .replace("$8", "$6")
                );
                let (allowed, total, mut items): (bool, i64, Value) = sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
                    .bind(id)
                    .bind(self.user)
                    .bind(self.agent)
                    .bind(&self.scope)
                    .bind(limit)
                    .bind(offset)
                    .fetch_optional(&mut **tx)
                    .await
                    .map_err(storage)?
                    .ok_or(DENIED)?;
                if !allowed {
                    return Err(DENIED);
                }
                for item in items.as_array_mut().ok_or(InferenceError::Storage)? {
                    let fields = item.as_object_mut().ok_or(InferenceError::Storage)?;
                    for name in ["author_user_id", "author_agent_id", "work_id"] {
                        fields.remove(name);
                    }
                }
                json!({"uri":uri,"items":items,"total":total,"offset":offset,"limit":limit,"has_more":offset.saturating_add(limit)<total})
            }
            DocumentRead::Compare => {
                let query=format!("{access}, sealed AS ({})
                    SELECT metadata,content,file_id,resource_id,media_type FROM sealed
                    WHERE allowed AND provider_code='native' AND metadata IS NOT NULL",
                    include_str!("history-detail.sql").replace("$7","$5"));
                let mut revisions = Vec::new();
                for name in ["before_revision", "after_revision"] {
                    let revision: i32 =
                        serde_json::from_value(input[name].clone()).map_err(|_| INVALID)?;
                    let mut row = sqlx::query_as::<_, super::work_files::Revision>(sqlx::AssertSqlSafe(query.as_str()))
                        .bind(id)
                        .bind(self.user)
                        .bind(self.agent)
                        .bind(&self.scope)
                        .bind(revision)
                        .fetch_optional(&mut **tx)
                        .await
                        .map_err(storage)?
                        .ok_or(DENIED)?;
                    let bytes = row.bytes(tx).await?;
                    revisions.push((
                        row.metadata,
                        (row.media_type == "image/png").then_some(bytes),
                    ));
                }
                let [(before, left), (after, right)]: [(Value, Option<Vec<u8>>); 2] =
                    revisions.try_into().map_err(|_| InferenceError::Storage)?;
                let mut result = json!({"uri":uri,"document_format":after["document_format"],
                    "before_revision":input["before_revision"],"after_revision":input["after_revision"],
                    "content_changed":before["content_hash"]!=after["content_hash"],"comparison":"content_hash"});
                if let (Some(left), Some(right)) = (left, right)
                    && before["format_version"] == after["format_version"]
                    && crate::app::plugin::document_formats(tx)
                        .await
                        .map_err(storage)?
                        .iter()
                        .any(|entry| {
                            after["document_format"] == entry.code
                                && after["format_version"] == entry.version
                        })
                {
                    let region = input["region"].clone();
                    let details = tokio::task::spawn_blocking(move || {
                        pixel_diff::compare(left, right, region)
                    })
                    .await
                    .map_err(|_| InferenceError::Storage)??;
                    if let Some(details) = details {
                        result["comparison"] = json!("format");
                        result["details"] = details;
                    }
                }
                result
            }
        };
        Ok(value.to_string())
    }
}

fn document_id(value: &Value) -> Result<Uuid, InferenceError> {
    let path = value.as_str().ok_or(INVALID)?.trim();
    Uuid::parse_str(path.strip_prefix("document://").unwrap_or(path)).map_err(|_| INVALID)
}

fn access_query(history: bool) -> String {
    let source = if history {
        "(d.document_format IN ('text','mindmap','data') OR position('.' in d.document_format)>0)
            AND d.storage_kind IN ('text','file')"
    } else {
        "d.document_format='text' AND d.storage_kind='text'"
    };
    format!("WITH access AS (
            SELECT candidate.id,candidate.document_format,acl.allowed,acl.agent_write,candidate.share_id,
                candidate.owner_agent_id,candidate.lock_version,candidate.read_only FROM (
                SELECT d.*,s.global_access,s.group_access,false AS orphan_process FROM documents d
                JOIN share_configs s ON s.id=d.share_id AND s.deleted_at IS NULL AND s.resource_kind='document'
                WHERE d.id=$1 AND d.deleted_at IS NULL AND d.provider_code='native' AND {source}
                    AND (d.owner_agent_id IS NULL OR d.owner_agent_id=$3 OR $4='all'
                      OR ($4='team' AND EXISTS (SELECT FROM public.agent_team_peers m
                          WHERE m.agent_id=$3 AND m.peer_id=d.owner_agent_id)))
                FOR SHARE OF d,s
            ) candidate CROSS JOIN LATERAL ({}) acl
        )",super::live_acl::work_sharing_subquery())
}
pub(super) struct Sharing {
    pub state: crate::app::share::State,
    pub version: i32,
    pub owner: i32,
    pub locked: bool,
    pub share: Uuid,
}
pub(super) async fn sharing(
    tx: &mut Tx<'_>,
    id: Uuid,
    user: i32,
    agent: i32,
    scope: &str,
) -> Result<Sharing, InferenceError> {
    let access = access_query(false);
    use crate::app::{
        agent::share_directory,
        share::{Kind, Policy},
    };

    let query=format!("{access} SELECT share_id,owner_agent_id,lock_version,read_only FROM access
                    WHERE allowed AND owner_agent_id IS NOT NULL AND (owner_agent_id=$3 OR (NOT read_only AND agent_write))");
    let (share, owner, version, locked): (Uuid, i32, i32, bool) = sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
        .bind(id)
        .bind(user)
        .bind(agent)
        .bind(scope)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    let policy = Policy::read(tx, share, "document")
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    let directory = share_directory::directory(tx).await.map_err(storage)?;
    let state = policy.state(&directory, Some((Kind::Agent, owner)), !locked, version);

    Ok(Sharing {
        state,
        version,
        owner,
        locked,
        share,
    })
}
