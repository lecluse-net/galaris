//! Text and Data share navigation but retain independent privileges. A
//! management listing never promotes the selected Agent's document ACL.
use super::{
    Actor, ApiError, AppState, GLOBAL, HeaderMap, Json, Postgres, READ, Response, StatusCode,
    Transaction, Value, authorize, json, native,
};
use crate::app::document::{AttachmentEntry, data_lifecycle, file_browser};
use uuid::Uuid;

const TEXT: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const DATA: &[&str] = &["DATASET_READ", "DATASET_EDIT", "DATASET_ADMIN"];

fn invalid() -> ApiError {
    super::invalid(&HeaderMap::new())
}
fn missing() -> ApiError {
    super::unavailable(&HeaderMap::new())
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Root,
    Folders(Option<Uuid>),
    Item(Uuid),
    Attachments(Uuid, Option<Uuid>),
}

fn uuid(s: &str) -> Result<Uuid, ApiError> {
    s.parse::<Uuid>()
        .ok()
        .filter(|id| id.to_string() == s)
        .ok_or_else(invalid)
}

fn parse(uri: &str) -> Result<(bool, Target), ApiError> {
    let (scheme, path) = uri.split_once("://").ok_or_else(invalid)?;
    if !matches!(scheme, "data" | "document") || path.starts_with('/') || path.contains("//") {
        return Err(invalid());
    }
    let target = match path
        .trim_end_matches('/')
        .split('/')
        .collect::<Vec<_>>()
        .as_slice()
    {
        [""] => Target::Root,
        ["folders"] if scheme == "document" => Target::Folders(None),
        ["folders", id] if scheme == "document" => Target::Folders(Some(uuid(id)?)),
        [id] => Target::Item(uuid(id)?),
        [id, "attachments"] => Target::Attachments(uuid(id)?, None),
        [id, "attachments", attachment] => Target::Attachments(uuid(id)?, Some(uuid(attachment)?)),
        _ => return Err(invalid()),
    };
    Ok((scheme == "data", target))
}

fn descriptor(mut v: Value) -> Value {
    let name = v["uri"]
        .as_str()
        .unwrap_or_default()
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .trim_end_matches(':')
        .to_owned();
    v["entry_name"] = json!(name);
    v["indexing_status"] = json!("excluded");
    for key in [
        "label_code",
        "size",
        "modified_at",
        "revision",
        "lock_version",
        "checksum",
        "etag",
    ] {
        if v.get(key).is_none() {
            v[key] = Value::Null;
        }
    }
    if v.get("metadata").is_none() {
        v["metadata"] = json!({});
    }
    if v.get("is_collection").is_none() {
        v["is_collection"] = json!(false);
    }
    v
}

fn root(data: bool) -> Value {
    descriptor(if data {
        json!({"uri":"data://","name":"Datasets","label_code":"scheme_data","is_collection":true,
          "media_type":"inode/directory","capabilities":["create","info","list","search"]})
    } else {
        json!({"uri":"document://","name":"Documents","label_code":"scheme_document","is_collection":true,
          "media_type":"inode/directory","capabilities":["info","list"]})
    })
}

#[derive(sqlx::FromRow)]
struct Doc {
    human_read: bool,
    agent_ids: Vec<i32>,
    id: Uuid,
    title: String,
    format: String,
    format_version: i32,
    media_type: String,
    revision: i32,
    lock_version: i32,
    size_bytes: i64,
    content_hash: String,
    updated_at: Option<chrono::DateTime<chrono::Utc>>,
    temporal: Option<Value>,
    deletion_protected: bool,
    content_profile_version: Option<i32>,
    folder: Option<String>,
    goal: Option<String>,
    attachments: Option<Value>,
    can_write: bool,
    can_manage_owner: bool,
    file_id: Option<Uuid>,
    content: Option<String>,
    provider_code: String,
    resource_id: Option<String>,
    sources: Vec<String>,
}

impl Doc {
    fn describe(&self, search: bool, admin: bool) -> Value {
        let data = self.format == "data";
        if data && !search {
            let manage = self.can_manage_owner || admin;
            let mut caps = vec!["info", "read", "copy"];
            if self.can_write {
                caps.extend(["write", "append", "edit", "rename"]);
            }
            if manage {
                caps.push("delete");
            }
            return descriptor(
                json!({"uri":format!("data://{}",self.id),"name":self.title,"media_type":"application/json",
                "size":self.size_bytes,"revision":self.revision,"lock_version":self.lock_version,"checksum":self.content_hash,
                "capabilities":caps,"metadata":{"resource_type":"dataset","document_format":"data",
                "format_version":self.format_version,"lock_version":self.lock_version,"can_manage":manage,"can_write":self.can_write}}),
            );
        }
        let mut caps = if self.can_write {
            vec!["append", "copy", "edit", "info", "read", "search", "write"]
        } else {
            vec!["copy", "info", "read", "search"]
        };
        let scheme = if data { "data" } else { "document" };
        let mut metadata = json!({"document_format":self.format,"format_version":self.format_version,"temporal":self.temporal});
        if !search {
            if self.can_write && !matches!(self.goal.as_deref(), Some("description" | "tracking")) {
                caps.push("rename");
            }
            metadata["folder"] = json!(self.folder.as_deref().unwrap_or_default());
            metadata["content_profile"] = json!(if self.deletion_protected {
                "rich-text"
            } else {
                "document"
            });
            metadata["content_profile_version"] = json!(self.content_profile_version);
            metadata["offset_unit"] = json!(if self.file_id.is_some() {
                "byte"
            } else if self.media_type == "text/html" {
                "block"
            } else {
                "character"
            });
            metadata["node_kind"] = json!("document");
        }
        descriptor(
            json!({"uri":format!("{scheme}://{}",self.id),"name":self.title,"media_type":self.media_type,
            "size":self.size_bytes,"revision":self.revision,"lock_version":(!search).then_some(self.lock_version),
            "checksum":search.then_some(&self.content_hash),"modified_at":self.updated_at,"metadata":metadata,"capabilities":caps}),
        )
    }

    fn collection(&self) -> Value {
        let mut caps = vec!["info", "list", "search"];
        if self.can_write {
            caps.push("create");
        }
        let (scheme, meta) = if self.format == "data" {
            ("data", json!({}))
        } else {
            ("document", json!({"document_id":self.id}))
        };
        descriptor(
            json!({"uri":format!("{scheme}://{}/attachments/",self.id),"name":"attachments","label_code":"collection_attachments",
            "media_type":"inode/directory","is_collection":true,"capabilities":caps,"metadata":meta}),
        )
    }

    fn manifest(&self) -> impl Iterator<Item = AttachmentEntry> + '_ {
        self.attachments
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| serde_json::from_value(v.clone()).ok())
    }

    fn attachment(&self, a: AttachmentEntry) -> Value {
        let mut caps = vec!["copy", "info", "read"];
        if self.can_write {
            caps.push("delete");
        }
        descriptor(
            json!({"uri":format!("document://{}/attachments/{}",self.id,a.id),
            "name":a.name,"media_type":a.media_type,"size":a.size_bytes,"modified_at":a.created_at,
            "capabilities":caps,"metadata":{"document_id":self.id,"attachment_id":a.id,"memory_item_id":a.memory_item_id}}),
        )
    }
}

struct Access {
    db: Transaction<'static, Postgres>,
    user: i32,
    agent: i32,
    global: bool,
    management: bool,
    text: bool,
    data: bool,
    admin: bool,
    files: bool,
}

impl Access {
    async fn begin(
        state: &AppState,
        actor: &Actor,
        agent: i32,
        management: bool,
        data: bool,
        rights: super::MetadataAccess,
    ) -> Result<Self, ApiError> {
        let mut db = super::super::access::for_agent(
            state,
            actor,
            &HeaderMap::new(),
            agent,
            if rights != super::MetadataAccess::Browser {
                rights.grants()
            } else if data { DATA } else { data_lifecycle::READ },
        )
        .await?;
        Ok(Self {
            user: actor.user.id,
            agent,
            management,
            global: authorize::check_any_in(&mut *db, actor, GLOBAL).await?,
            text: rights == super::MetadataAccess::DatasetAttachment
                || authorize::check_any_in(&mut *db, actor, TEXT).await?,
            data: rights != super::MetadataAccess::Browser
                || authorize::check_any_in(&mut *db, actor, DATA).await?,
            files: authorize::check_any_in(&mut *db, actor, READ).await?,
            admin: management
                && authorize::check_any_in(&mut *db, actor, &["DOCUMENT_ADMIN", "DATASET_ADMIN"])
                    .await?,
            db,
        })
    }

    fn permits(&self, v: &Value) -> bool {
        match v["uri"].as_str().unwrap_or_default().split_once("://") {
            Some(("document", path)) => path.starts_with("folders/") || self.text,
            Some(("data", _)) => self.data,
            Some(("file", _)) => self.files,
            _ => false,
        }
    }

    async fn folders(
        &mut self,
        id: Option<Uuid>,
        navigation: bool,
        page: &Page<'_>,
    ) -> Result<(Value, Value, Value), ApiError> {
        let (mut info, items, ancestors): (Value, Value, Value) =
            sqlx::query_as(&file_browser::navigation())
                .bind(id)
                .bind(self.user)
                .bind((!self.management).then_some(self.agent))
                .bind(false)
                .bind(self.global)
                .bind(false)
                .bind(navigation)
                .bind(page.query)
                .bind(page.offset)
                .bind(self.agent)
                .bind(page.fetch())
                .fetch_optional(&mut *self.db)
                .await?
                .ok_or_else(missing)?;
        if id.is_none() {
            info["label_code"] = json!("collection_document_folders");
        }
        Ok((descriptor(info), items, ancestors))
    }

    async fn documents(
        &mut self,
        id: Option<Uuid>,
        data: bool,
        body: bool,
        page: &Page<'_>,
    ) -> Result<Vec<Doc>, ApiError> {
        let managed = data && self.management;
        Ok(sqlx::query_as(&file_browser::resources())
            .bind(id)
            .bind(self.user)
            .bind((!managed).then_some(self.agent))
            .bind(false)
            .bind(self.global)
            .bind(managed)
            .bind(body)
            .bind(page.query)
            .bind(data)
            .bind(page.after)
            .bind(page.offset)
            .bind(page.fetch())
            .fetch_all(&mut *self.db)
            .await?)
    }

    async fn one(&mut self, id: Uuid, data: bool, body: bool) -> Result<Doc, ApiError> {
        let alias: Option<Uuid> = if data {
            None
        } else {
            sqlx::query_scalar(
                "SELECT dataset_id FROM public.dataset_aliases WHERE legacy_document_id=$1",
            )
            .bind(id)
            .fetch_optional(&mut *self.db)
            .await?
        };
        let row = self
            .documents(Some(alias.unwrap_or(id)), data, body, &Page::default())
            .await?
            .pop()
            .ok_or_else(missing)?;
        if alias.is_some() && row.format != "data" {
            return Err(missing());
        }
        if !(if row.format == "data" {
            self.data
        } else {
            self.text
        }) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Required privilege missing",
            ));
        }
        Ok(row)
    }
}

#[derive(Default)]
struct Page<'a> {
    offset: i64,
    after: Option<Uuid>,
    limit: usize,
    query: &'a str,
}
impl<'a> Page<'a> {
    fn new(
        data: bool,
        limit: usize,
        cursor: Option<&str>,
        query: &'a str,
    ) -> Result<Self, ApiError> {
        let mut p = Self {
            limit,
            query,
            ..Default::default()
        };
        if let Some(raw) = cursor.filter(|v| !v.is_empty()) {
            if data {
                p.after = Some(uuid(raw)?);
            } else {
                p.offset = raw.parse::<u32>().map_err(|_| invalid())?.into();
            }
        }
        Ok(p)
    }
    fn fetch(&self) -> i64 {
        self.limit as i64 + 1
    }
}

#[derive(sqlx::FromRow)]
struct Attachment {
    id: Uuid,
    uri: String,
    name: String,
    media_type: String,
    size_bytes: Option<i32>,
    sha256: Option<String>,
    file_id: Option<Uuid>,
}
impl Attachment {
    fn describe(&self, doc: &Doc) -> Value {
        descriptor(
            json!({"uri":self.uri,"name":self.name,"media_type":self.media_type,"size":self.size_bytes,
            "checksum":self.sha256,"capabilities":["info","read","copy"],"metadata":{
                "rename_uri":format!("data://{}/attachments/{}",doc.id,self.id),
                "can_rename":doc.can_write && self.file_id.is_some()}}),
        )
    }
}
impl Access {
    async fn data_attachments(
        &mut self,
        doc: &Doc,
        id: Option<Uuid>,
        page: &Page<'_>,
    ) -> Result<Vec<Attachment>, ApiError> {
        Ok(sqlx::query_as("SELECT a.id,a.uri,coalesce(f.name,a.name) AS name,a.media_type,a.size_bytes,a.sha256,a.file_id
            FROM public.dataset_attachments a LEFT JOIN public.files f ON f.id=a.file_id
            AND a.uri='file://'||f.id AND f.deleted_at IS NULL AND f.purged_at IS NULL
            WHERE a.dataset_id=$1 AND a.deleted_at IS NULL AND ($2::uuid IS NULL OR a.id=$2)
            AND (a.file_id IS NULL OR EXISTS (SELECT FROM public.file_context_access r
                WHERE r.file_id=a.file_id AND r.in_document AND (r.user_id=$6 OR r.agent_id=ANY($7))))
            AND ($3::uuid IS NULL OR a.id>$3) AND strpos(lower(coalesce(f.name,a.name)),lower($4))>0
            ORDER BY a.id LIMIT $5")
            .bind(doc.id).bind(id).bind(page.after).bind(page.query).bind(page.fetch())
            .bind(doc.human_read.then_some(self.user)).bind(&doc.agent_ids).fetch_all(&mut *self.db).await?)
    }
    async fn attachment(&mut self, doc: &Doc, id: Uuid) -> Result<Value, ApiError> {
        if doc.format == "data" {
            return self
                .data_attachments(doc, Some(id), &Page::default())
                .await?
                .pop()
                .map(|a| a.describe(doc))
                .ok_or_else(missing);
        }
        doc.manifest()
            .find(|a| a.id == id)
            .map(|a| doc.attachment(a))
            .ok_or_else(missing)
    }
}

/// A reference to another provider does not grant access. Dispatch once for
/// independent resources, but never follow a chain of Data attachments.
fn external(item: &Value) -> bool {
    item["metadata"]["rename_uri"].is_string()
        && !item["uri"]
            .as_str()
            .is_some_and(|s| s.starts_with("file://") || s.starts_with("document://"))
}
async fn resolve(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    item: Value,
    management: bool,
) -> Result<Value, ApiError> {
    if !external(&item) {
        return Ok(item);
    }
    let uri = item["uri"].as_str().ok_or_else(invalid)?;
    if uri.starts_with("data://") {
        return Err(missing());
    }
    let mut original =
        Box::pin(super::reads::describe(state, actor, agent, uri, management)).await?;
    original["name"] = item["name"].clone();
    if !original["metadata"].is_object() {
        original["metadata"] = json!({});
    }
    original["metadata"]["rename_uri"] = item["metadata"]["rename_uri"].clone();
    original["metadata"]["can_rename"] = item["metadata"]["can_rename"].clone();
    Ok(original)
}

pub(super) async fn info(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    management: bool,
    rights: super::MetadataAccess,
) -> Result<Json<Value>, ApiError> {
    let (data, target) = parse(uri)?;
    let mut access = Access::begin(state, actor, agent, management, data, rights).await?;
    let item = match target {
        Target::Root => root(data),
        Target::Folders(id) => access.folders(id, false, &Page::default()).await?.0,
        Target::Item(id) => access
            .one(id, data, false)
            .await?
            .describe(false, access.admin),
        Target::Attachments(id, attachment) => {
            let doc = access.one(id, data, false).await?;
            match attachment {
                None => doc.collection(),
                Some(id) => access.attachment(&doc, id).await?,
            }
        }
    };
    access.db.commit().await?;
    Ok(Json(resolve(state, actor, agent, item, management).await?))
}

pub(super) async fn entries(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    management: bool,
    limit: usize,
    cursor: Option<&str>,
) -> Result<Json<Value>, ApiError> {
    list(
        state,
        actor,
        agent,
        uri,
        management,
        Page::new(uri.starts_with("data://"), limit, cursor, "")?,
    )
    .await
}

pub(super) async fn search(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    management: bool,
    query: &str,
    cursor: Option<&str>,
) -> Result<Json<Value>, ApiError> {
    if query.trim().is_empty() || query.contains('\0') {
        return Err(invalid());
    }
    list(
        state,
        actor,
        agent,
        uri,
        management,
        Page::new(uri.starts_with("data://"), 50, cursor, query.trim())?,
    )
    .await
}

async fn list(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    management: bool,
    page: Page<'_>,
) -> Result<Json<Value>, ApiError> {
    let (data, target) = parse(uri)?;
    let mut access = Access::begin(state, actor, agent, management, data, super::MetadataAccess::Browser).await?;
    let search = !page.query.is_empty();
    let lexical = search && !data && matches!(target, Target::Root | Target::Item(_));
    let mut ancestors = vec![];
    let mut items = Vec::new();
    let mut location = uri.to_owned();
    match target {
        Target::Root if !search && !data => {
            let (_, rows, _) = access.folders(None, true, &page).await?;
            ancestors.push(root(false));
            for v in rows.as_array().into_iter().flatten() {
                items.push((descriptor(v.clone()), vec![], None));
            }
        }
        Target::Folders(id) => {
            let navigation = !search && id.is_some();
            let (folder, rows, lineage) = access.folders(id, navigation, &page).await?;
            location = folder["uri"].as_str().ok_or_else(invalid)?.to_owned();
            if navigation {
                ancestors.push(root(false));
                ancestors.extend(
                    lineage
                        .as_array()
                        .into_iter()
                        .flatten()
                        .cloned()
                        .map(descriptor),
                );
            }
            for v in rows.as_array().into_iter().flatten() {
                items.push((descriptor(v.clone()), vec![], None));
            }
        }
        Target::Root | Target::Item(_) => {
            let id = if let Target::Item(id) = target {
                if !search {
                    return Err(invalid());
                }
                Some(access.one(id, data, false).await?.id)
            } else {
                None
            };
            for doc in access.documents(id, data, false, &page).await? {
                items.push((
                    doc.describe(lexical, access.admin),
                    doc.sources,
                    data.then_some(doc.id),
                ));
            }
        }
        Target::Attachments(id, None) => {
            let doc = access.one(id, data, false).await?;
            location = doc.collection()["uri"]
                .as_str()
                .ok_or_else(invalid)?
                .to_owned();
            if doc.format == "data" {
                for a in access.data_attachments(&doc, None, &page).await? {
                    items.push((a.describe(&doc), vec![], Some(a.id)));
                }
            } else {
                let query = page.query.to_lowercase();
                for a in doc
                    .manifest()
                    .filter(|a| a.name.to_lowercase().contains(&query))
                    .skip(page.offset as usize)
                    .take(page.limit + 1)
                {
                    items.push((doc.attachment(a), vec![], None));
                }
            }
        }
        Target::Attachments(_, Some(_)) => return Err(invalid()),
    }
    let next = if items.len() > page.limit {
        items.truncate(page.limit);
        Some(
            items
                .last()
                .and_then(|v| v.2)
                .map(|id| id.to_string())
                .unwrap_or_else(|| (page.offset + page.limit as i64).to_string()),
        )
    } else {
        None
    };
    items.retain(|(v, _, _)| access.permits(v) || external(v));
    access.db.commit().await?;
    let mut entries = vec![];
    for (item, sources, _) in items {
        let item = match resolve(state, actor, agent, item, management).await {
            Ok(v) => v,
            Err(e) if matches!(e.status(), StatusCode::NOT_FOUND | StatusCode::FORBIDDEN) => {
                continue;
            }
            Err(e) => return Err(e),
        };
        entries.push(if search{
            json!({"resource":item,"score":lexical.then_some(1.0),"excerpt":if data{item["name"].as_str().unwrap_or_default()}else{""},
                "retrieval_sources":if lexical{vec!["document_lexical"]}else{vec![]},"source_refs":sources,"passages":[],"conflicts":[]})
        }else{item});
    }
    let mut result = json!({"uri":location,"indexing_status":"excluded","next_cursor":next,"truncated":next.is_some()});
    if search {
        result["query"] = json!(page.query);
        result["mode"] = json!("name");
        result["hits"] = Value::Array(entries);
        result["degraded"] = json!(false);
        result["candidate_window_exhausted"] = json!(false);
        result["retrieval_mode"] = json!(lexical.then_some("lexical"));
        for key in [
            "evidence_status",
            "relevance_status",
            "degradation_reason",
            "ranking_version",
            "index_coverage",
            "date_filter",
        ] {
            result[key] = Value::Null;
        }
    } else {
        result["entries"] = Value::Array(entries);
        result["ancestors"] = Value::Array(ancestors);
    }
    Ok(Json(result))
}

fn check_size(size: u64) -> Result<(), ApiError> {
    if size > 512 * 1024 * 1024 {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Resource exceeds the size limit",
        ));
    }
    Ok(())
}

/// The caller checks access to the parent resource and supplies its persisted
/// agent and URI in the same snapshot. No human or management grant is inherited.
#[cfg(target_os = "linux")]
pub(crate) async fn agent_resource(
    mut db: Transaction<'static, Postgres>,
    agent: i32,
    uri: &str,
    preview: Option<bool>,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    use axum::response::IntoResponse;
    let user: i32 = sqlx::query_scalar(
        "SELECT a.user_id FROM public.agents a JOIN public.users u ON u.id=a.user_id
         WHERE a.id=$1 AND a.deleted_at IS NULL AND u.is_active FOR SHARE OF a,u",
    )
    .bind(agent)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(missing)?;
    if uri.starts_with("file://") || uri.starts_with("galaris://processes/runs/") {
        return super::super::downloads::agent_file(db, agent, uri, preview, headers).await;
    }
    if !uri.starts_with("document://") && !uri.starts_with("data://") {
        return Err(missing());
    }
    let (data, target) = parse(uri)?;
    let mut access = Access {
        db, user, agent, global: false, management: false, admin: false,
        text: true, data: true, files: true,
    };
    if let Some(preview) = preview {
        return authorized_content(access, data, target, preview, headers, None).await;
    }
    let item = match target {
        Target::Item(id) => access.one(id, data, false).await?.describe(false, false),
        Target::Attachments(id, Some(file)) => {
            let doc = access.one(id, data, false).await?;
            let item = access.attachment(&doc, file).await?;
            if external(&item) { return Err(missing()); }
            item
        }
        _ => return Err(invalid()),
    };
    access.db.commit().await?;
    Ok(Json(item).into_response())
}

pub(super) async fn content(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    management: bool,
    preview: bool,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let (data, target) = parse(uri)?;
    let access = Access::begin(state, actor, agent, management, data, super::MetadataAccess::Browser).await?;
    authorized_content(access, data, target, preview, headers, Some((state,actor))).await
}

async fn authorized_content(
    mut access: Access,
    data: bool,
    target: Target,
    preview: bool,
    headers: &HeaderMap,
    browser: Option<(&AppState, &Actor)>,
) -> Result<Response, ApiError> {
    let (id, attachment) = match target {
        Target::Item(id) => (id, None),
        Target::Attachments(id, Some(child)) => (id, Some(child)),
        _ => return Err(invalid()),
    };
    let doc = access.one(id, data, attachment.is_none()).await?;
    let (item, file) = if let Some(child) = attachment {
        let item = access.attachment(&doc, child).await?;
        let source = item["uri"].as_str().ok_or_else(invalid)?;
        if let Some(raw) = source.strip_prefix(&format!("document://{}/attachments/", doc.id)) {
            let file = uuid(raw)?;
            if !doc.manifest().any(|a| a.id == file) {
                return Err(missing());
            }
            (item, file)
        } else {
            // The linked provider independently revalidates the actor. A
            // cycle of dataset attachments must never trigger recursive reads.
            if source.starts_with("data://") || source.starts_with("document://") {
                return Err(missing());
            }
            let agent = access.agent;
            let management = access.management;
            #[cfg(target_os = "linux")]
            if browser.is_none() && source.starts_with("file://") {
                return super::super::downloads::agent_file(
                    access.db, agent, source, Some(preview), headers,
                ).await;
            }
            let (state, actor) = browser.ok_or_else(missing)?;
            access.db.commit().await?;
            return Box::pin(super::load(
                state,
                actor,
                headers,
                super::Download {
                    agent_id: agent,
                    uri: source.into(),
                    management,
                    preview,
                },
            ))
            .await;
        }
    } else {
        check_size(doc.size_bytes.try_into().map_err(|_| invalid())?)?;
        if doc.provider_code != "native" {
            return Err(missing());
        }
        let item = doc.describe(false, access.admin);
        if let Some(text) = doc.content {
            check_size(text.len() as u64)?;
            access.db.commit().await?;
            return native::bytes_response(&item, text.into(), preview, headers);
        }
        let file = doc.file_id.ok_or_else(missing)?;
        if doc.resource_id.as_deref() != Some(file.to_string().as_str()) {
            return Err(missing());
        }
        (item, file)
    };
    #[cfg(target_os = "linux")]
    {
        use crate::core::{
            http::file_response::{self, Disposition, Representation},
            storage::{DiskIdentity, configured_file_root, file_key},
        };
        let (size,digest):(i64,String)=sqlx::query_as(
            "SELECT f.size_bytes,f.sha256 FROM public.files f WHERE f.id=$1 AND f.backend='disk'
            AND f.deleted_at IS NULL AND f.purged_at IS NULL AND f.storage_key=$2 AND
            (CASE WHEN $3 THEN EXISTS(SELECT FROM public.document_attachments a WHERE a.document_id=$4 AND a.id=f.id AND a.active)
            ELSE EXISTS(SELECT FROM public.documents d WHERE d.id=$4 AND d.file_id=f.id AND d.deleted_at IS NULL) END)
            FOR SHARE OF f")
            .bind(file).bind(file_key(file)).bind(attachment.is_some()).bind(doc.id)
            .fetch_optional(&mut *access.db).await?.ok_or_else(missing)?;
        let size = size.try_into().map_err(|_| invalid())?;
        check_size(size)?;
        let root = configured_file_root().ok_or_else(missing)?;
        let disk = DiskIdentity::select(&mut access.db, &root)
            .await
            .map_err(|_| missing())?;
        let opened = disk
            .open_for_stream(file, size)
            .await
            .map_err(|_| missing())?;
        access.db.commit().await?;
        let (media_type, disp) =
            super::content::presentation(item["media_type"].as_str().ok_or_else(invalid)?, preview);
        file_response::serve(
            tokio::fs::File::from_std(opened),
            Representation {
                name: item["name"].as_str().ok_or_else(invalid)?,
                media_type,
                size,
                sha256: &digest,
                disposition: if disp == "inline" {
                    Disposition::Inline
                } else {
                    Disposition::Attachment
                },
                content_security_policy: Some("sandbox; default-src 'none'"),
            },
            headers,
        )
        .await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (item, file);
        Err(missing())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folders_and_attachment_references_have_distinct_owners() {
        let id = Uuid::from_u128(1);
        let file = Uuid::from_u128(2);
        assert!(
            matches!(parse(&format!("document://folders/{id}/")),Ok((false,Target::Folders(Some(n)))) if n==id)
        );
        assert!(
            matches!(parse(&format!("data://{id}/attachments/{file}")),Ok((true,Target::Attachments(n,Some(f)))) if n==id && f==file)
        );
        for uri in [
            "document:///",
            "data://folders/",
            "document://folders//",
            "data://../attachments/",
            "document://folders/%2e%2e",
        ] {
            assert!(parse(uri).is_err());
        }
        assert!(Page::new(true, 50, Some("1"), "").is_err());
        assert!(Page::new(false, 50, Some(&id.to_string()), "").is_err());
    }
}

#[cfg(test)]
#[path = "documents/http_tests.rs"]
mod http_tests;
