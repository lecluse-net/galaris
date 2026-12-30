//! Reauthorize sealed observations without reconstructing the file, page or ranking.
use super::*;
use std::collections::BTreeSet;

const DENIED: InferenceError = InferenceError::Forbidden;

pub(super) fn folder_scope(tail: &str) -> String {
    let prefix = include_str!("../folder_collections.sql")
        .split_once("), branch AS (")
        .expect("folder visibility")
        .0;
    format!("{prefix}{tail}").replace("/* catalogue rights */", "
        SELECT h.share_id FROM public.share_effective_access h
        JOIN public.share_effective_access a ON a.share_id=h.share_id AND a.agent_id=$3
        JOIN public.users u ON u.id=h.user_id AND u.is_active
        JOIN public.agents agent ON agent.id=a.agent_id AND agent.deleted_at IS NULL
        WHERE h.user_id=$2")
}

fn folder(uri: &str) -> Result<Option<Uuid>, InferenceError> {
    let path = uri.strip_prefix("document://folders/").ok_or(DENIED)?;
    if path.is_empty() {
        Ok(None)
    } else {
        uuid(path.trim_end_matches('/')).map(Some)
    }
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>,
    requester: i32,
    agent: i32,
    work: Option<Uuid>,
    uri: &str,
    name: &str,
    page: &Value,
) -> Result<(), InferenceError> {
    require_document_access(tx, requester).await?;
    if page["selector"].is_string() {
        let id = uuid(uri.strip_prefix("document://").ok_or(DENIED)?)?;
        super::super::mindmap_summary::selections::scope(tx, agent, id).await?;
    }
    let mut files = BTreeSet::new();
    let mut folders = BTreeSet::new();
    let in_folder = uri.starts_with("document://folders/");
    let data = uri.starts_with("data://");
    let prefix = if data { "data://" } else { "document://" };
    let base = if in_folder { folder(uri)? } else { None };
    if page["uri"] != uri && !(in_folder && folder(page["uri"].as_str().ok_or(DENIED)?)? == base) {
        return Err(DENIED);
    }
    let entries = match name {
        "file_list" => page["entries"].as_array().ok_or(DENIED)?.as_slice(),
        "file_search" => page["hits"].as_array().ok_or(DENIED)?.as_slice(),
        "file_info" | "file_read" => std::slice::from_ref(page),
        _ => return Err(DENIED),
    };
    for entry in entries.iter().chain(page["ancestors"].as_array().into_iter().flatten()) {
        let resource = entry.get("resource").unwrap_or(entry);
        let path = resource["uri"].as_str().ok_or(DENIED)?;
        if in_folder && path.starts_with("document://folders/") {
            folders.extend(folder(path)?);
        } else if path != prefix {
            files.insert(uuid(path.strip_prefix(prefix).ok_or(DENIED)?)?);
        }
    }
    let files: Vec<_> = files.into_iter().collect();
    if in_folder {
        // Use the catalogue ACL for folders and their disclosed ancestors.
        let sql = folder_scope(")
            SELECT EXISTS (SELECT FROM selected)
              AND NOT EXISTS (SELECT FROM unnest($4::uuid[]) f(id)
                  WHERE NOT EXISTS (SELECT FROM folders WHERE id=f.id))
              AND NOT EXISTS (SELECT FROM unnest($5::uuid[]) d(id)
                  WHERE NOT EXISTS (SELECT FROM readable r JOIN public.documents doc ON doc.id=r.id
                    WHERE r.id=d.id AND NOT r.folder AND (r.document_format IN ('text','mindmap') OR position('.' in r.document_format)>0)
                      AND doc.provider_code='native' AND doc.storage_kind IN ('text','file')))");
        let allowed: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(base).bind(requester).bind(agent)
            .bind(folders.into_iter().collect::<Vec<_>>()).bind(&files)
            .fetch_one(&mut **tx).await.map_err(|_| InferenceError::Storage)?;
        return allowed.then_some(()).ok_or(DENIED);
    }
    if files.is_empty() {
        return Ok(());
    }
    let visible = if data {
        data::resources(tx, agent, requester, work, &files, data::Projection::Info).await?.len()
    } else {
        let sql = format!("SELECT candidate.id FROM (
            SELECT d.*,s.global_access,s.group_access,false AS orphan_process
            FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
            WHERE d.id=ANY($1) AND d.deleted_at IS NULL AND s.deleted_at IS NULL
              AND s.resource_kind='document' AND (d.document_format IN ('text','mindmap') OR position('.' in d.document_format)>0)
              AND d.provider_code='native' AND d.storage_kind IN ('text','file')
            ORDER BY d.id FOR SHARE OF d,s
        ) candidate CROSS JOIN LATERAL ({}) acl
        WHERE acl.allowed OR (candidate.owner_agent_id=$3 AND $4::text IS NOT NULL
              AND starts_with(candidate.creation_key,$4))", super::super::live_acl::work_read_subquery());
        sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&files).bind(requester).bind(agent)
            .bind(work.map(|w| format!("work-file-create:v1:{agent}:{w}:")))
            .fetch_all(&mut **tx).await.map_err(|_| InferenceError::Storage)?.len()
    };
    (visible == files.len()).then_some(()).ok_or(DENIED)
}
