//! Human resource browser delegates each lookup to its owning domain.
use super::*;
use super::super::MetadataAccess;
use crate::app::{
    process::browser::{self, Target},
    project,
    skill::files,
};
use std::collections::BTreeMap;

pub(in crate::app::file_share) fn parse_path(raw: &str) -> Result<(&str, Vec<String>), ApiError> {
    let (kind, rest) = raw
        .strip_prefix("galaris://")
        .and_then(|s| s.split_once('/'))
        .ok_or_else(invalid)?;
    if !extra_kind(kind) || rest.contains('\\') {
        return Err(invalid());
    }
    let mut parts = Vec::new();
    if !rest.is_empty() {
        for raw in rest.strip_suffix('/').unwrap_or(rest).split('/') {
            let part = uri::relative_path(raw).ok_or_else(invalid)?;
            if part == "." || part.contains('/') || raw.to_ascii_lowercase().contains("%2f") {
                return Err(invalid());
            }
            parts.push(part);
        }
    }
    Ok((if kind == "project_task" { "task" } else { kind }, parts))
}

pub(in crate::app::file_share) fn positive(id: &str) -> Result<i32, ApiError> {
    id.parse::<i32>()
        .ok()
        .filter(|v| *v > 0 && v.to_string() == id)
        .ok_or_else(invalid)
}

fn collection(uri: &str, name: &str, label: Option<&str>) -> Value {
    json!({"uri":uri,"entry_name":uri.trim_end_matches('/').rsplit('/').next(),"name":name,
    "is_collection":true,"label_code":label,"capabilities":["info","list","search"],"metadata":{},"indexing_status":"excluded"})
}
fn runs() -> Value {
    collection("galaris://processes/runs/", "Runs", Some("collection_runs"))
}

fn descriptor(kind: &str, row: &Value) -> Value {
    let mut item = describe(kind, row);
    let label = row["label"]
        .as_str()
        .or_else(|| row["title"].as_str())
        .unwrap_or_default();
    if kind == "task" {
        item["name"] = json!(project::resources::task_label(row));
        item["metadata"]["label"] = item["name"].clone();
        return item;
    }
    item["metadata"]["label"] = json!(label);
    if kind == "project" {
        item["metadata"]["icon"] = row["icon"].clone();
    }
    if kind == "process" {
        let (prefix, key) = if let Some(code) = row["native_code"].as_str() {
            item["metadata"]["native_code"] = json!(code);
            ("processes", code)
        } else {
            ("process", row["workflow_id"].as_str().unwrap_or_default())
        };
        item["uri"] = json!(format!(
            "galaris://{prefix}/{}",
            uri::encode(key, b"!$&'()*+,-.;=@_:")
        ));
        item["entry_name"] = json!(key);
        item["name"] = json!(format!("process-{key}.json"));
    } else if kind == "runs" {
        let id = row["id"].as_str().unwrap_or_default();
        let status = row["status"].as_str().unwrap_or_default();
        item["uri"] = json!(format!("galaris://processes/runs/{id}"));
        item["name"] = json!(format!("{label} · {status} · {:.8}", id));
        item["media_type"] = json!("application/json");
        item["modified_at"] = row["created_at"].clone();
        item["capabilities"] = json!(["info", "read", "copy"]);
    }
    item
}

pub(super) async fn fetch(
    tx: &mut Tx,
    actor: &Actor,
    agent: i32,
    management: bool,
    kind: &str,
    q: &str,
    offset: usize,
    size: usize,
) -> Result<Vec<Value>, ApiError> {
    let (offset, size) = (sql_count(offset) as usize, sql_count(size) as usize);
    let rows = if kind == "project" {
        project::resources::browse_projects(tx, actor, None, q, offset, size).await?
    } else if kind == "task" {
        project::browse_tasks(tx, actor, None, q, offset, size).await?
    } else {
        let target = if kind == "runs" {
            Target::Runs(None)
        } else {
            Target::Definitions(None, false)
        };
        browser::resources(tx, actor, agent, management, target, q, offset, size).await?
    };
    Ok(rows.iter().map(|row| descriptor(kind, row)).collect())
}

#[derive(Default)]
struct Resource {
    item: Value,
    rows: Vec<Value>,
    bytes: Option<Bytes>,
    ancestors: Vec<Value>,
    next: Option<String>,
}
impl Resource {
    fn folder(item: Value) -> Self {
        Self {
            item,
            ..Default::default()
        }
    }
}
struct Page<'a> {
    offset: usize,
    limit: usize,
    query: Option<&'a str>,
    file: usize,
}

enum Operation<'a> {
    Info(MetadataAccess),
    List(Page<'a>),
    Content,
}

async fn resolve(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    raw: &str,
    management: bool,
    operation: Operation<'_>,
) -> Result<Resource, ApiError> {
    let (scheme, parts) = parse_path(raw)?;
    let kind = if scheme == "processes" {
        "process"
    } else {
        scheme
    };
    // Process references in a Document use the Document privilege for the
    // descriptor only. Process still filters definitions and runs by live ACL.
    let mut tx = if kind == "process" && matches!(operation, Operation::Info(MetadataAccess::Attachment)) {
        access::for_agent(state, actor, &HeaderMap::new(), agent, MetadataAccess::Attachment.grants()).await?
    } else {
        begin(state, actor, agent, kind).await?.0
    };
    let (page, read) = match operation {
        Operation::Info(_) => (None, false),
        Operation::Content => (None, true),
        Operation::List(page) => (Some(page), false),
    };
    let result = if kind == "skill" {
        let (owner, package) = skill_selection(&parts)?;
        let catalogue = files::catalogue(&mut tx, agent, owner, package).await?;
        let options = page.map(|p| (p.offset, p.limit, p.query.map(str::to_owned), p.file));
        tokio::task::spawn_blocking(move || {
            let page = options.as_ref().map(|(offset, limit, q, file)| Page {
                offset: *offset,
                limit: *limit,
                query: q.as_deref(),
                file: *file,
            });
            skills(catalogue, parts, page, read)
        })
        .await
        .map_err(|_| ApiError::internal())??
    } else {
        let is_runs = scheme == "processes"
            && parts.first().is_some_and(|s| s == "runs")
            && (parts.len() > 1 || raw.ends_with('/'));
        let kind = if is_runs { "runs" } else { kind };
        let parts = &parts[usize::from(is_runs)..];
        if parts.is_empty() {
            let mut result = Resource::folder(if is_runs { runs() } else { folder(kind) });
            if let Some(p) = page {
                let prefix = kind == "process" && p.query.is_none();
                if prefix && p.offset == 0 {
                    result.rows.push(runs())
                }
                let rows = fetch(
                    &mut tx,
                    actor,
                    agent,
                    management,
                    kind,
                    p.query.unwrap_or("").trim(),
                    p.offset.saturating_sub(usize::from(prefix)),
                    p.limit.saturating_add(1) - result.rows.len(),
                )
                .await?;
                result.rows.extend(rows);
            }
            result
        } else {
            let run_data = is_runs && parts.len() == 2 && parts[1] == "data";
            if (parts.len() != 1 && !run_data) || page.is_some() || raw.ends_with('/') {
                return Err(invalid());
            }
            let id = &parts[0];
            let mut rows = if kind == "project" {
                project::resources::browse_projects(&mut tx, actor, Some(positive(id)?), "", 0, 1).await?
            } else if kind == "task" {
                project::browse_tasks(&mut tx, actor, Some(positive(id)?), "", 0, 1).await?
            } else {
                let target = if is_runs {
                    let uuid = Uuid::parse_str(id).map_err(|_| invalid())?;
                    if uuid.to_string() != *id {
                        return Err(invalid());
                    }
                    Target::Runs(Some(uuid))
                } else {
                    Target::Definitions(Some(id), scheme == "processes")
                };
                // Run data always uses the selected Agent's own access.
                browser::resources(
                    &mut tx,
                    actor,
                    agent,
                    management && !run_data,
                    target,
                    "",
                    0,
                    2,
                )
                .await?
            };
            if rows.len() != 1 {
                return Err(missing());
            }
            let mut row = rows.pop().ok_or_else(missing)?;
            let mut item = descriptor(kind, &row);
            if kind == "process" || is_runs {
                row["resource_uri"] = item["uri"].clone()
            }
            if run_data {
                if row["engine_code"] != "galaris" || row.get("data").is_none() {
                    return Err(missing());
                }
                item["uri"] = json!(raw);
                item["name"] = json!("data.json");
                item["revision"] = row["data_revision"].clone();
                row = row["data"].take();
            } else if is_runs {
                item["name"] = row["label"].clone();
                if let Some(events) = row["events"].as_array() {
                    let cursor = events
                        .last()
                        .and_then(|v| v["id"].as_i64())
                        .unwrap_or_default();
                    let next = (events.len() == 50).then_some(cursor);
                    row["event_cursor"] = json!(cursor);
                    row["next_event_cursor"] = json!(next);
                    row["next_node_page"] =
                        json!((row["total"].as_u64().unwrap_or_default() > 50).then_some(2));
                }
            } else if let Some(fields) = row.as_object_mut() {
                fields.retain(|_, v| !v.is_null())
            }
            let bytes = serde_json::to_vec_pretty(&row).map_err(|_| ApiError::internal())?;
            item["size"] = json!(bytes.len());
            Resource {
                item,
                bytes: Some(Bytes::from(bytes)),
                ..Default::default()
            }
        }
    };
    tx.commit().await?;
    Ok(result)
}

pub(super) async fn info(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    management: bool,
    rights: MetadataAccess,
) -> Reply {
    Ok(Json(
        resolve(state, actor, agent, uri, management, Operation::Info(rights))
            .await?
            .item,
    ))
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
    let resource = resolve(state, actor, agent, uri, management, Operation::Content).await?;
    bytes_response(
        &resource.item,
        resource.bytes.ok_or_else(invalid)?,
        preview,
        headers,
    )
}
pub(super) async fn entries(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    management: bool,
    limit: usize,
    cursor: Option<&str>,
) -> Reply {
    respond(state, actor, agent, uri, management, limit, cursor, None).await
}
pub(super) async fn search(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    management: bool,
    query: &str,
    cursor: Option<&str>,
) -> Reply {
    respond(
        state,
        actor,
        agent,
        uri,
        management,
        50,
        cursor,
        Some(query),
    )
    .await
}
async fn respond(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    management: bool,
    limit: usize,
    cursor: Option<&str>,
    query: Option<&str>,
) -> Reply {
    if limit == 0
        || query.is_some_and(|q| q.trim().is_empty())
    {
        return Err(invalid());
    }
    let (offset, file) = if uri.starts_with("galaris://skill/") && query.is_some() {
        cursor
            .unwrap_or("0/0")
            .split_once('/')
            .ok_or_else(invalid)?
    } else {
        (cursor.unwrap_or("0"), "0")
    };
    let offset = page_index(offset)?;
    let file = page_index(file)?;
    let page = Page {
        offset,
        limit,
        query,
        file,
    };
    let Resource {
        mut rows,
        ancestors,
        next,
        ..
    } = resolve(state, actor, agent, uri, management, Operation::List(page)).await?;
    let next =
        next.or_else(|| (rows.len() > limit).then(|| (offset.saturating_add(limit)).to_string()));
    rows.truncate(limit);
    Ok(Json(if let Some(q) = query {
        let hits:Vec<_>=rows.into_iter().map(|v|json!({"resource":v,"excerpt":v["metadata"]["label"].as_str().or_else(||v["name"].as_str())})).collect();
        json!({"uri":uri,"query":q,"mode":"name","hits":hits,"truncated":next.is_some(),"next_cursor":next,"indexing_status":"excluded","degraded":false,"candidate_window_exhausted":false})
    } else {
        json!({"uri":uri,"entries":rows,"ancestors":ancestors,"truncated":next.is_some(),"next_cursor":next,"indexing_status":"excluded"})
    }))
}

pub(in crate::app::file_share) fn package_descriptor(package: &files::Package) -> Value {
    let code = uri::encode(&package.code, b"");
    let path = match package.owner {
        Some(owner) => format!("galaris://skill/personnal/{owner}/{code}/"),
        None => format!("galaris://skill/{code}/"),
    };
    let mut item = collection(&path, &package.label, None);
    item["metadata"] = package.metadata();
    item["metadata"]["uri"] = json!(path);
    item["revision"] = json!(package.revision);
    item
}

pub(in crate::app::file_share) fn skill_file(
    package: &files::Package,
    descriptor: &Value,
    path: &str,
    size: u64,
) -> Value {
    let encoded = uri::encode(path, b"/");
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut metadata = descriptor["metadata"].clone();
    metadata["path"] = json!(path);
    let media = mime_guess::from_path(path)
        .first_raw()
        .unwrap_or("application/octet-stream");
    let mut capabilities = vec!["info", "read"];
    if package.owner.is_none() {
        capabilities.push("copy")
    }
    json!({"uri":format!("{}{encoded}",descriptor["uri"].as_str().unwrap_or_default()),
        "entry_name":name,"name":name,"size":size,"revision":package.revision,"metadata":metadata,
        "is_collection":false,"media_type":media,"capabilities":capabilities,"indexing_status":"excluded"})
}

pub(in crate::app::file_share) fn skill_selection(
    parts: &[String],
) -> Result<(Option<i32>, Option<&str>), ApiError> {
    match parts {
        [] => Ok((None, None)),
        [root, ..] if root == "personnal" => Ok((
            parts.get(1).map(|id| positive(id)).transpose()?,
            parts.get(2).map(String::as_str),
        )),
        [group, ..] if group.starts_with("_category-") || group == "_uncategorized" => {
            Ok((None, None))
        }
        [code, ..] => Ok((None, Some(code.as_str()))),
    }
}

/// The agent adapter supplies a catalogue narrowed to its live authority.
/// Keep virtual folders, owner labels and paging identical to the browser.
pub(in crate::app::file_share) fn skill_entries(
    catalogue: files::Catalogue,
    parts: Vec<String>,
    window: Option<(usize, usize)>,
) -> Result<(Value, Vec<Value>, Vec<Value>), ApiError> {
    let page = window.map(|(offset, limit)| Page {
        offset,
        limit,
        query: None,
        file: 0,
    });
    let resource = skills(catalogue, parts, page, false)?;
    Ok((resource.item, resource.rows, resource.ancestors))
}

fn skills(
    catalogue: files::Catalogue,
    parts: Vec<String>,
    page: Option<Page<'_>>,
    read: bool,
) -> Result<Resource, ApiError> {
    let personal = collection(
        "galaris://skill/personnal/",
        "Personal skills",
        Some("collection_personal_skills"),
    );
    let mut owners = BTreeMap::new();
    if let Some((owner, name)) = catalogue.personal_owner {
        owners.insert(owner, name);
    }
    let mut categories = BTreeMap::new();
    for p in &catalogue.packages {
        if let (Some(owner), Some(name)) = (p.owner, p.owner_name.as_ref()) {
            owners.insert(owner, name.clone());
        } else if p.owner.is_none() {
            let (category, name, label) = match p.category {
                Some(id) => (
                    format!("_category-{id}"),
                    p.category_label.as_deref().unwrap_or("Uncategorized"),
                    None,
                ),
                None => (
                    "_uncategorized".into(),
                    "Uncategorized",
                    Some("collection_uncategorized_skills"),
                ),
            };
            categories
                .entry(p.category.unwrap_or(i32::MAX))
                .or_insert_with(|| {
                    let mut item = collection(&format!("galaris://skill/{category}/"), name, label);
                    item["metadata"]["category_id"] = json!(p.category);
                    item
                });
        }
    }
    let owner_item =
        |id: i32, name: &str| collection(&format!("galaris://skill/personnal/{id}/"), name, None);
    let first = parts.first().map(String::as_str);
    let is_personal = first == Some("personnal");
    let owner = if is_personal {
        parts.get(1).map(|s| positive(s)).transpose()?
    } else {
        None
    };
    let category = match first {
        Some("_uncategorized") => Some(None),
        Some(s) if s.starts_with("_category-") => Some(Some(positive(&s[10..])?)),
        _ => None,
    };
    let mut result = Resource::default();
    let mut children = Vec::new();
    let package_index = if is_personal { 2 } else { 0 };
    let code = if category.is_some() {
        None
    } else {
        parts.get(package_index)
    };
    let packages: Vec<_> = catalogue
        .packages
        .iter()
        .filter(|p| {
            if let Some(code) = code {
                return p.owner == owner && p.code == *code;
            }
            if is_personal {
                return p.owner.is_some() && (owner.is_none() || p.owner == owner);
            }
            if let Some(category) = category {
                return p.owner.is_none() && p.category == category;
            }
            true
        })
        .collect();
    if let Some(category) = category {
        if parts.len() != 1 {
            return Err(invalid());
        }
        result.item = categories
            .get(&category.unwrap_or(i32::MAX))
            .ok_or_else(missing)?
            .clone();
        result.ancestors = vec![folder(""), folder("skill"), result.item.clone()];
    } else if code.is_some() {
        let package = *packages.first().ok_or_else(missing)?;
        result.item = package_descriptor(package);
        if parts.len() > package_index + 1 {
            if page.is_some() {
                return Err(invalid());
            }
            let path = parts[package_index + 1..].join("/");
            let (_, size) = package
                .files()?
                .into_iter()
                .find(|(file, _)| file == &path)
                .ok_or_else(missing)?;
            result.item = skill_file(package, &result.item, &path, size);
            if read {
                result.bytes = Some(Bytes::from(package.read(&path)?))
            }
            return Ok(result);
        }
    } else if let Some(id) = owner {
        result.item = owner_item(id, owners.get(&id).ok_or_else(missing)?);
        result.ancestors = vec![
            folder(""),
            folder("skill"),
            personal.clone(),
            result.item.clone(),
        ];
    } else if is_personal {
        result.item = personal;
        children.extend(owners.into_iter().map(|(id, name)| owner_item(id, &name)));
    } else {
        result.item = folder("skill");
        children.push(personal);
        children.extend(categories.into_values());
    }
    let Some(page) = page else { return Ok(result) };
    if let Some(q) = page.query {
        let query = q.trim().to_lowercase();
        let mut scanned = 0;
        for (index, p) in packages.iter().enumerate().skip(page.offset).take(50) {
            let mut item = None;
            let skip = if index == page.offset { page.file } else { 0 };
            for (file, (path, size)) in p.files()?.into_iter().enumerate().skip(skip) {
                if result.rows.len() >= page.limit || scanned >= 2000 {
                    result.next = Some(format!("{index}/{file}"));
                    return Ok(result);
                }
                scanned += 1;
                if format!("{}/{path}", p.code).to_lowercase().contains(&query) {
                    let descriptor = item.get_or_insert_with(|| package_descriptor(p));
                    result.rows.push(skill_file(p, descriptor, &path, size));
                }
            }
        }
        if packages.len() > page.offset.saturating_add(50) {
            result.next = Some(format!("{}/0", page.offset.saturating_add(50)))
        }
    } else if code.is_some() {
        let p = *packages.first().ok_or_else(missing)?;
        result.rows = p
            .files()?
            .into_iter()
            .skip(page.offset)
            .take(page.limit.saturating_add(1))
            .map(|(path, size)| skill_file(p, &result.item, &path, size))
            .collect();
    } else if category.is_some() || owner.is_some() {
        result.rows = packages
            .into_iter()
            .skip(page.offset)
            .take(page.limit.saturating_add(1))
            .map(package_descriptor)
            .collect();
    } else {
        result.rows = children
            .into_iter()
            .skip(page.offset)
            .take(page.limit.saturating_add(1))
            .collect();
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_files_keep_stable_links_and_human_names() {
        let project = descriptor("project", &json!({"id":8, "label":"Survey", "icon":"folder:green"}));
        assert_eq!(project["name"], "Survey");
        assert_eq!(project["metadata"]["icon"], "folder:green");
        assert_eq!(project["uri"], "galaris://project/8");
        for uri in ["galaris://task/8", "galaris://project_task/8"] {
            let (kind, _) = parse_path(uri).unwrap();
            let task = descriptor(kind, &json!({"id":8, "project_label":"Survey", "title":"Measure"}));
            assert_eq!(task["name"], "Survey · Measure");
            assert_eq!(task["uri"], "galaris://task/8");
        }
    }

    #[test]
    fn rejects_mixed_package_paths_before_opening_files() {
        for uri in [
            "galaris://skill/demo/%2E%2e/SKILL.md",
            "galaris://skill/demo/a%2Fb",
            "galaris://skill/demo//file",
            "galaris://skill/demo/./file",
            "galaris://skill/demo/%00",
        ] {
            assert!(parse_path(uri).is_err());
        }
        let (_, parts) =
            parse_path("galaris://skill/personnal/3/demo/docs/intro%20guide.md").unwrap();
        assert_eq!(parts, ["personnal", "3", "demo", "docs", "intro guide.md"]);
        assert_eq!(skill_selection(&parts).unwrap(), (Some(3), Some("demo")));
        assert_eq!(skill_selection(&parts[2..]).unwrap(), (None, Some("demo")));
        assert_eq!(skill_selection(&["_category-9".into()]).unwrap(), (None, None));
    }
    #[test]
    fn personal_owner_must_be_in_visible_catalogue() {
        let catalogue = || files::Catalogue {
            packages: vec![],
            personal_owner: Some((3, "Synthetic agent".into())),
        };
        let path = |id: &str| vec!["personnal".into(), id.to_owned()];
        assert!(skills(catalogue(), path("4"), None, false).is_err());
        let visible = skills(catalogue(), path("3"), None, false).unwrap();
        assert_eq!(visible.item["name"], "Synthetic agent");
    }
    #[test]
    fn canonical_process_links_distinguish_external_workflows() {
        let external = descriptor("process", &json!({"workflow_id":"flow 1"}));
        assert_eq!(external["uri"], "galaris://process/flow%201");
        let native = descriptor(
            "process",
            &json!({"workflow_id":"flow 1","native_code":"sample"}),
        );
        assert_eq!(native["uri"], "galaris://processes/sample");
    }
}
