//! Text and Data share navigation but retain independent privileges. A
//! management listing never promotes the selected Agent's document ACL.
use super::{
    Actor, ApiError, AppState, HeaderMap, Json, Postgres, READ, Response, StatusCode,
    Transaction, Value, json, native,
};
use super::super::access::{any, for_agent_with_grants};
use crate::app::document::{
    AttachmentEntry, data_lifecycle,
    file_browser::{self, Attachment, Doc, Viewer},
};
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
    viewer: Viewer,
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
        let required = if rights != super::MetadataAccess::Browser {
            rights.grants()
        } else if data {
            DATA
        } else {
            data_lifecycle::READ
        };
        let (db, grants) = for_agent_with_grants(
            state, actor, &HeaderMap::new(), agent, required, &[TEXT, DATA, READ].concat(),
        ).await?;
        Ok(Self {
            db,
            viewer: Viewer {
                user: actor.user.id,
                agent,
                management,
                global: grants.contains("AGENT_MANAGE_ALL"),
            },
            text: rights == super::MetadataAccess::DatasetAttachment || any(&grants, TEXT),
            data: rights != super::MetadataAccess::Browser || any(&grants, DATA),
            files: any(&grants, READ),
            admin: management && any(&grants, &["DOCUMENT_ADMIN", "DATASET_ADMIN"]),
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
        let (mut info, items, ancestors) = self.viewer
            .folders(&mut self.db, id, navigation, page.request())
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
        Ok(self.viewer.documents(&mut self.db, id, data, body, page.request()).await?)
    }

    async fn one(&mut self, id: Uuid, data: bool, body: bool) -> Result<Doc, ApiError> {
        let row = self.viewer.one(&mut self.db, id, data, body).await?.ok_or_else(missing)?;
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
    offset: usize,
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
                p.offset = native::page_index(raw)?;
            }
        }
        Ok(p)
    }
    fn request(&self) -> file_browser::Page<'a> {
        file_browser::Page {
            after: self.after,
            query: self.query,
            offset: native::sql_count(self.offset),
            fetch: native::sql_count(self.limit.saturating_add(1)),
        }
    }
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
        Ok(self.viewer.data_attachments(&mut self.db, doc, id, page.request()).await?)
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

/// Only exact local identities can share a lookup. Missing keys belong to
/// other providers and retain their own per-URI checks. A present key without
/// a value is a denial, including a denied legacy alias.
pub(crate) async fn internal_descriptors(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uris: &[&str],
) -> Result<std::collections::HashMap<String, Option<Value>>, ApiError> {
    let mut result = std::collections::HashMap::new();
    let mut kinds = std::collections::BTreeMap::new();
    for &uri in uris {
        let Some((scheme, raw)) = uri.split_once("://") else { continue };
        if !matches!(scheme, "document" | "data") && !(cfg!(target_os = "linux") && scheme == "file") {
            continue;
        }
        let Ok(id) = uuid(raw) else { continue };
        if result.insert(uri.to_owned(), None).is_none() {
            kinds.entry(scheme).or_insert_with(Vec::new).push(id);
        }
    }
    if result.is_empty() {
        return Ok(result);
    }
    let mut access = match Access::begin(
        state, actor, agent, true, false, super::MetadataAccess::Attachment,
    ).await {
        Ok(access) => access,
        Err(error) if matches!(error.status(), StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) => return Ok(result),
        Err(error) => return Err(error),
    };
    for (scheme, ids) in kinds {
        #[cfg(target_os = "linux")]
        if scheme == "file" {
            for (id, value) in crate::app::file_share::downloads::descriptors(&mut access.db, agent, &ids).await? {
                if super::attachable(&value) {
                    result.insert(format!("file://{id}"), Some(value));
                }
            }
            continue;
        }
        for batch in ids.chunks(500) {
            for (requested, doc) in access.viewer.many(&mut access.db, batch, scheme == "data").await? {
                if (doc.format == "data" && access.data) || (doc.format != "data" && access.text) {
                    let value = doc.describe(false, access.admin);
                    if super::attachable(&value) {
                        result.insert(format!("{scheme}://{requested}"), Some(value));
                    }
                }
            }
        }
    }
    access.db.commit().await?;
    Ok(result)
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
                    .skip(page.offset)
                    .take(page.limit.saturating_add(1))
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
                .unwrap_or_else(|| page.offset.saturating_add(page.limit).to_string()),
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
    let user = crate::app::agent::lock_active_manager(&mut db, agent).await?.ok_or_else(missing)?;
    if uri.starts_with("file://") || uri.starts_with("galaris://processes/runs/") {
        return super::super::downloads::agent_file(db, agent, uri, preview, headers).await;
    }
    if !uri.starts_with("document://") && !uri.starts_with("data://") {
        return Err(missing());
    }
    let (data, target) = parse(uri)?;
    let mut access = Access {
        db, viewer: Viewer { user, agent, global: false, management: false }, admin: false,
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
            let agent = access.viewer.agent;
            let management = access.viewer.management;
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
        if doc.provider_code != "native" {
            return Err(missing());
        }
        let item = doc.describe(false, access.admin);
        if let Some(text) = doc.content {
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
            storage::{DiskIdentity, configured_file_root},
        };
        let (size, digest) = file_browser::lock_file(
            &mut access.db, doc.id, file, attachment.is_some(),
        ).await?.ok_or_else(missing)?;
        let size = size.try_into().map_err(|_| invalid())?;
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
    fn document_pages_keep_the_lookahead_and_accept_large_numeric_cursors() {
        let ordinary = Page::new(false, 20, Some("7"), "").unwrap().request();
        assert_eq!((ordinary.offset, ordinary.fetch), (7, 21));
        let last = i64::try_from(usize::MAX).unwrap_or(i64::MAX);
        for limit in [i64::MAX as usize, usize::MAX] {
            let page = Page::new(false, limit, Some("18446744073709551616"), "").unwrap();
            assert_eq!(page.request().fetch, last);
            assert_eq!(page.request().offset, last);
        }
        for invalid in ["-1", "18446744073709551616x"] {
            assert!(Page::new(false, 1, Some(invalid), "").is_err());
        }
    }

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
