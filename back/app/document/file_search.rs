//! Native projections use the same live ACL and exact URIs as file_read.
use super::{
    formats, live_acl,
    mcp_reads::{Permit, Tx, storage},
    work_files,
};
use crate::app::{harness::contracts::InferenceError, services::native_capabilities as caps};
use serde_json::{Value, json};

mod data;
pub(in crate::app::document) use data::collection as data_collection;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid native file search.");

pub(super) fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["uri","query"],"properties":{
        "uri":{"type":"string","maxLength":4224},"query":{"type":"string","minLength":1,"maxLength":256},
        "mode":{"enum":["name","text","semantic",null]},"recursive":{"type":"boolean","default":true},
        "max_results":{"type":["integer","null"],"minimum":1,"maximum":100},
        "cursor":{"type":"string","maxLength":8192},"refresh":{"type":"boolean"}
    }})
}

async fn capabilities(
    tx: &mut Tx<'_>,
    permit: &Permit,
) -> Result<Vec<&'static str>, InferenceError> {
    use crate::app::connection::capabilities::State;
    let tools = [
        &caps::FILE_INFO,
        &caps::FILE_READ,
        &caps::FILE_LIST,
        caps::DocumentRead::Search.tool(),
    ];
    let policies = caps::tool_policies(tx, permit.service, Some(permit.connection), &tools).await?;
    Ok(["info", "read", "list", "search"]
        .into_iter()
        .zip(policies)
        .filter_map(|(name, grant)| (grant.effective_state == State::Enabled).then_some(name))
        .collect())
}

impl Permit {
    pub(crate) async fn admit_memory_search(
        &self,
        tx: &mut Tx<'_>,
        input: &Value,
    ) -> Result<(), InferenceError> {
        let grants = capabilities(tx, self).await?;
        if !self.private_memory || !grants.contains(&"read") || !grants.contains(&"search") {
            return Err(InferenceError::Forbidden);
        }
        if input["uri"] != "memory://" || !jsonschema::validator_for(&schema())
            .map_err(|_| InferenceError::Storage)?.is_valid(input)
        {
            return Err(INVALID);
        }
        crate::app::memory::admit_file_search(tx, self.agent, self.user, self.memory_origin, input).await
    }

    pub(crate) async fn finish_memory_search(
        &self,
        tx: &mut Tx<'_>,
        input: &Value,
        key: String,
        vectors: Vec<Vec<f64>>,
    ) -> Result<String, InferenceError> {
        if !self.private_memory {
            return Err(InferenceError::Forbidden);
        }
        let caps = capabilities(tx, self).await?;
        Box::pin(crate::app::memory::ranked_files(
            tx,
            self.agent,
            self.user,
            self.memory_origin,
            input,
            &caps,
            Some((key, vectors)),
        ))
        .await
    }

    pub(crate) async fn authorize_search_observation(
        &self,
        tx: &mut Tx<'_>,
        uri: &str,
        args: &serde_json::Map<String, Value>,
        page: &Value,
    ) -> Result<(), InferenceError> {
        let denied = InferenceError::Forbidden;
        if uri.starts_with("galaris://") {
            if !capabilities(tx, self).await?.contains(&"search") {
                return Err(denied);
            }
            return Box::pin(crate::app::file_share::directory_receipts::authorize(
                tx, self.agent, "file_search", uri, page,
            )).await;
        }
        if uri == "memory://" {
            let grants = capabilities(tx, self).await?;
            if !self.private_memory || !grants.contains(&"read") || !grants.contains(&"search") {
                return Err(denied);
            }
            return crate::app::memory::authorize_files(
                tx, self.agent, self.user, self.memory_origin, uri, page,
            ).await;
        }
        #[cfg(target_os = "linux")]
        if uri.starts_with("file://") {
            let grants = capabilities(tx, self).await?;
            if uri == "file://" {
                if !grants.contains(&"list") || !grants.contains(&"search") {
                    return Err(denied);
                }
                return Box::pin(crate::app::file_share::managed::authorize_listing(
                    tx, self.agent, self.user, "file_search", args, page,
                )).await;
            }
            if !grants.contains(&"read") || !grants.contains(&"info") || !grants.contains(&"search") {
                return Err(denied);
            }
            return crate::app::file_share::managed::authorize_observation(
                tx, self.agent, self.user, uri, page,
            ).await;
        }
        if !self.documents {
            return Err(denied);
        }
        work_files::authorize_observation(tx, self.user, self.agent, self.work, uri, "file_search", page).await
    }

    pub(crate) fn search_user(&self) -> i32 {
        self.user
    }
}

async fn change_grants(
    tx: &mut Tx<'_>,
    permit: &Permit,
) -> Result<(bool, Vec<&'static str>), InferenceError> {
    use crate::app::connection::capabilities::State;
    let mut create = false;
    let mut changes = Vec::new();
    if permit.file_tools {
        use caps::FileChange::{Append, Edit, Rename, Write};
        let tools = [
            &caps::FILE_CREATE,
            Edit.tool(),
            Write.tool(),
            Append.tool(),
            Rename.tool(),
        ];
        let grants =
            caps::tool_policies(tx, permit.service, Some(permit.connection), &tools).await?;
        for (tool, grant) in tools.iter().zip(grants) {
            if matches!(grant.effective_state, State::Enabled | State::Ask) {
                if tool.name == "file_create" {
                    create = true;
                } else {
                    changes.push(tool.name);
                }
            }
        }
        if !crate::core::authorize::lock_any(
            tx,
            permit.user,
            None,
            &["DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
        )
        .await
        .map_err(storage)?
        {
            changes.clear();
        }
    }
    Ok((create, changes))
}

// A newly available scheme does not invalidate a sealed catalogue. Recheck
// just the permissions advertised at the time, without contacting providers.
pub(super) async fn authorize_schemes(
    tx: &mut Tx<'_>,
    permit: &Permit,
    result: &Value,
) -> Result<(), InferenceError> {
    let denied = InferenceError::Forbidden;
    let page: Value = serde_json::from_str(result.as_str().ok_or(denied)?)
        .map_err(|_| denied)?;
    let reads = capabilities(tx, permit).await?;
    let (create, changes) = change_grants(tx, permit).await?;
    let mut connected = Vec::new();
    for entry in page["schemes"].as_array().ok_or(denied)? {
        if entry["native"] != true {
            connected.push(entry);
            continue;
        }
        let writable = entry.get("create_path").is_some_and(|path| !path.is_null());
        if (writable && !create)
            || entry["capabilities"].as_array().ok_or(denied)?.iter()
                .any(|op| !op.as_str().is_some_and(|name| reads.contains(&name)))
        {
            return Err(denied);
        }
        match entry["scheme"].as_str() {
            Some("galaris") => {}
            Some("document" | "data") if permit.documents => {
                if entry["conditional_tools"].as_array().ok_or(denied)?.iter()
                    .any(|tool| !tool.as_str().is_some_and(|name| changes.contains(&name)))
                {
                    return Err(denied);
                }
            }
            #[cfg(target_os = "linux")]
            Some("file") if crate::app::file_share::managed::allowed(
                tx, permit.agent, permit.user, writable,
            ).await? => {}
            Some("memory") if permit.private_memory
                && crate::app::memory::file_search_allowed(
                    tx, permit.agent, permit.user, permit.work,
                ).await? => {}
            _ => return Err(denied),
        }
    }
    if !connected.is_empty() {
        if !permit.file_tools {
            return Err(denied);
        }
        crate::app::file_share::tools::authorize_roots(
            tx, permit.agent, permit.user, (permit.service, permit.connection), &connected,
        ).await?;
    }
    Ok(())
}

pub(super) async fn schemes(tx: &mut Tx<'_>, permit: &Permit) -> Result<String, InferenceError> {
    let caps = capabilities(tx, permit).await?;
    let mut schemes = vec![];
    let (create, changes) = change_grants(tx, permit).await?;
    let scope = if permit.work.is_some() {
        "Only files created in this Work"
    } else {
        "Only writable agent-owned files"
    };
    if permit.documents && !caps.is_empty() {
        schemes.push(
            json!({"scheme":"document","label":"Galaris document","label_code":null,
            "example":"document://<uuid>","capabilities":caps,"native":true,"root_listable":false,
            "list_uri":caps.contains(&"list").then_some("document://folders/"),
            "search_uri":caps.contains(&"search").then_some("document://"),
            "create_path":create.then_some("document://"),"conditional_tools":changes,"edit_scope":scope,
            "recommended_listing_limit":null,"file_indexing_mode":"excluded"}),
        );

        schemes.push(
            json!({"scheme":"data","label":"Galaris Data","label_code":null,
            "example":"data://<uuid>","capabilities":caps,"native":true,
            "list_uri":caps.contains(&"list").then_some("data://"),
            "search_uri":caps.contains(&"search").then_some("data://"),
            "create_path":create.then_some("data://"),"conditional_tools":changes,"edit_scope":scope,"root_listable":caps.contains(&"list"),
            "recommended_listing_limit":null,"file_indexing_mode":"excluded"}),
        );
    }
    if !caps.is_empty() {
        schemes.push(
            json!({"scheme":"galaris","label":"Galaris","label_code":"scheme_galaris",
            "example":"galaris://work/","capabilities":caps,"native":true,
            "list_uri":caps.contains(&"list").then_some("galaris://"),
            "root_listable":caps.contains(&"list"),"recommended_listing_limit":100,
            "file_indexing_mode":"excluded"}),
        );
    }
    #[cfg(target_os = "linux")]
    if !caps.is_empty()
        && crate::app::file_share::managed::allowed(tx, permit.agent, permit.user, false).await?
    {
        let writable = create
            && crate::app::file_share::managed::allowed(tx, permit.agent, permit.user, true)
                .await?;
        let list = caps.contains(&"list");
        let search = list && caps.contains(&"search");
        schemes.push(
            json!({"scheme":"file","label":"Private files","native":true,
            "example":"file://<uuid>","capabilities":caps,"root_listable":list,
            "list_uri":list.then_some("file://"),"search_uri":search.then_some("file://"),
            "search_mode":"name","create_path":writable.then_some("file://"),
            "immutable":true,"recommended_listing_limit":50,"file_indexing_mode":"excluded"}),
        );
    }
    if permit.file_tools {
        schemes.extend(
            crate::app::file_share::tools::roots(tx, permit.agent, permit.user, (permit.service, permit.connection)).await?,
        );
    }
    if permit.private_memory
        && caps.contains(&"read")
        && caps.contains(&"search")
        && crate::app::memory::file_search_allowed(tx, permit.agent, permit.user, permit.work)
            .await?
    {
        let operations: Vec<_> = caps.iter().filter(|op| **op != "list").collect();
        schemes.push(
            json!({"scheme":"memory","label":"Private memory","label_code":null,
            "example":"memory://","search_uri":"memory://","capabilities":operations,"native":true,"root_listable":false,
            "recommended_listing_limit":null,"file_indexing_mode":"excluded"}),
        );
    }
    let formats = if permit.documents {
        formats::catalogue()
    } else {
        &[]
    };
    Ok(json!({"schemes":schemes,"document_formats":formats}).to_string())
}

pub(super) async fn search(
    tx: &mut Tx<'_>,
    permit: &Permit,
    input: &Value,
) -> Result<String, InferenceError> {
    let uri = input["uri"].as_str().ok_or(INVALID)?;
    if uri.starts_with("galaris://") {
        let caps = capabilities(tx, permit).await?;
        return crate::app::file_share::directory_search::search(tx, permit.agent, input, &caps)
            .await;
    }
    if uri == "memory://" && permit.private_memory {
        let caps = capabilities(tx, permit).await?;
        return Box::pin(crate::app::memory::file_search(
            tx,
            permit.agent,
            permit.user,
            permit.memory_origin,
            input,
            &caps,
        ))
        .await;
    }
    #[cfg(target_os = "linux")]
    if uri == "file://" {
        let caps = capabilities(tx, permit).await?;
        if !caps.contains(&"list") || !caps.contains(&"search") {
            return Err(InferenceError::Forbidden);
        }
        return crate::app::file_share::managed::search_names(
            tx,
            permit.agent,
            permit.user,
            input,
        )
        .await;
    }
    if !permit.documents && !uri.starts_with("file://") {
        return Err(InferenceError::Forbidden);
    }
    #[cfg(target_os = "linux")]
    if let Some(id) = crate::app::file_share::managed::source_id(uri) {
        let caps = capabilities(tx, permit).await?;
        if !caps.contains(&"read") || !caps.contains(&"info") || !caps.contains(&"search") {
            return Err(InferenceError::Forbidden);
        }
        return crate::app::file_share::managed::search(tx, permit.agent, permit.user, id, input)
            .await;
    }
    if !permit.documents {
        return Err(InferenceError::Forbidden);
    }
    if uri.starts_with("data://") {
        return data::search(tx, permit, input).await;
    }
    if input["mode"] == "semantic" {
        return Err(INVALID);
    }
    let path = uri.strip_prefix("document://").ok_or(INVALID)?;
    let query = input["query"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('\0'))
        .ok_or(INVALID)?;
    let offset = match input["cursor"].as_str().unwrap_or_default() {
        "" => 0,
        raw => raw.parse::<u32>().map_err(|_| INVALID)?,
    };
    let limit = input["max_results"].as_i64().unwrap_or(20);
    if path.starts_with("folders/") {
        return work_files::search_folder(tx, permit, input, query, offset, limit as u32).await;
    }
    let id = if path.is_empty() {
        None
    } else {
        Some(work_files::uuid(path)?)
    };
    let text = input["mode"]
        .as_str()
        .unwrap_or(if id.is_some() { "text" } else { "name" })
        == "text";
    let mut caps = capabilities(tx, permit).await?;
    caps.retain(|name| *name != "list");
    let sql = include_str!("file_search.sql")
        .replace("/* live access */", &live_acl::work_read_subquery());
    let rows = sqlx::query_as::<_, (Value, String)>(&sql)
        .bind(id)
        .bind(permit.user)
        .bind(permit.agent)
        .bind(query)
        .bind(text)
        .bind(limit + 1)
        .bind(i64::from(offset))
        .bind(
            permit
                .work
                .map(|w| format!("work-file-create:v1:{}:{w}:", permit.agent)),
        )
        .fetch_all(&mut **tx)
        .await
        .map_err(storage)?;
    let count = rows.len();
    let mut bytes = 0;
    let hits = rows
        .into_iter()
        .take(limit as usize)
        .map(|(entry, excerpt)| {
            let mut resource = work_files::descriptor(entry);
            resource["capabilities"] = json!(caps);
            json!({"resource":resource,"excerpt":excerpt,"conflicts":[],"score":null,
               "retrieval_sources":["lexical"],"source_refs":[],"passages":[]})
        })
        .take_while(|hit| {
            bytes += hit.to_string().len() + 1;
            bytes <= 40_000
        })
        .collect::<Vec<_>>();
    if count > 0 && hits.is_empty() {
        return Err(INVALID);
    }
    let truncated = count > hits.len();
    Ok(
        json!({"uri":uri,"query":query,"mode":if text{"text"}else{"name"},
        "indexing_status":"excluded","hits":hits,"truncated":truncated,
        "next_cursor":truncated.then(||(i64::from(offset)+hits.len() as i64).to_string()),
        "retrieval_mode":"lexical","degraded":false,"candidate_window_exhausted":false})
        .to_string(),
    )
}
