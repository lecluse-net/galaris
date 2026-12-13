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
        "uri":{"type":"string","maxLength":128},"query":{"type":"string","minLength":1,"maxLength":256},
        "mode":{"enum":["name","text","semantic",null]},"recursive":{"type":"boolean","default":true},
        "max_results":{"type":["integer","null"],"minimum":1,"maximum":100},
        "cursor":{"type":"string","maxLength":128},"refresh":{"type":"boolean"}
    }})
}

async fn capabilities(
    tx: &mut Tx<'_>,
    permit: &Permit,
) -> Result<Vec<&'static str>, InferenceError> {
    let mut enabled = Vec::new();
    for (name, tool) in [
        ("info", &caps::FILE_INFO),
        ("read", &caps::FILE_READ),
        ("list", &caps::FILE_LIST),
        ("search", caps::DocumentRead::Search.tool()),
    ] {
        match caps::require_enabled(tx, permit.service, permit.connection, tool).await {
            Ok(()) => enabled.push(name),
            Err(InferenceError::Forbidden) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(enabled)
}

impl Permit {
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

    pub(crate) fn search_user(&self) -> i32 {
        self.user
    }
}

pub(super) async fn schemes(tx: &mut Tx<'_>, permit: &Permit) -> Result<String, InferenceError> {
    let caps = capabilities(tx, permit).await?;
    let mut schemes = vec![];
    if permit.documents && !caps.is_empty() {
        schemes.push(
            json!({"scheme":"document","label":"Galaris document","label_code":null,
            "example":"document://<uuid>","capabilities":caps,"native":true,"root_listable":false,
            "recommended_listing_limit":null,"file_indexing_mode":"excluded"}),
        );

        schemes.push(
            json!({"scheme":"data","label":"Galaris Data","label_code":null,
            "example":"data://<uuid>","capabilities":caps,"native":true,"root_listable":caps.contains(&"list"),
            "recommended_listing_limit":null,"file_indexing_mode":"excluded"}),
        );
    }
    if !caps.is_empty() {
        schemes.push(
            json!({"scheme":"galaris","label":"Galaris","label_code":"scheme_galaris",
            "example":"galaris://work/","capabilities":caps,"native":true,
            "root_listable":caps.contains(&"list"),"recommended_listing_limit":100,
            "file_indexing_mode":"excluded"}),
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
            "example":"memory://","capabilities":operations,"native":true,"root_listable":false,
            "recommended_listing_limit":null,"file_indexing_mode":"excluded"}),
        );
    }
    let formats = if permit.documents {
        formats::catalogue()
    } else {
        Vec::new()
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
    if !permit.documents {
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
    if uri.starts_with("data://") {
        return data::search(tx, permit, input).await;
    }
    if input["mode"] == "semantic" {
        return Err(INVALID);
    }
    let path = uri.strip_prefix("document://").ok_or(INVALID)?;
    let id = if path.is_empty() {
        None
    } else {
        Some(work_files::uuid(path)?)
    };
    let text = input["mode"]
        .as_str()
        .unwrap_or(if id.is_some() { "text" } else { "name" })
        == "text";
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
        .fetch_all(&mut **tx)
        .await
        .map_err(storage)?;
    let truncated = rows.len() > limit as usize;
    let hits = rows
        .into_iter()
        .take(limit as usize)
        .map(|(entry, excerpt)| {
            let mut resource = work_files::descriptor(entry);
            resource["capabilities"] = json!(caps);
            json!({"resource":resource,"excerpt":excerpt,"conflicts":[],"score":null,
               "retrieval_sources":["lexical"],"source_refs":[],"passages":[]})
        })
        .collect::<Vec<_>>();
    Ok(
        json!({"uri":uri,"query":query,"mode":if text{"text"}else{"name"},
        "indexing_status":"excluded","hits":hits,"truncated":truncated,
        "next_cursor":truncated.then(||(i64::from(offset)+limit).to_string()),
        "retrieval_mode":"lexical","degraded":false,"candidate_window_exhausted":false})
        .to_string(),
    )
}
