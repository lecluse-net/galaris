//! Lexical search over one explicitly addressed Skills hierarchy. The caller
//! holds the live catalogue and membership locks through the blocking scan.
use super::{catalogue_for, extra, failure, package_descriptor, route, skill_file};
use crate::app::{harness::contracts::InferenceError, skill::files::Package};
use caseless::Caseless;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Skill search.");
const DENIED: InferenceError = InferenceError::Forbidden;
const PACKAGE_BATCH: usize = 50;
const FILE_BATCH: usize = 2_000;
const TEXT_FILE: u64 = 1024 * 1024;
const TEXT_BATCH: u64 = 4 * TEXT_FILE;

fn cursor(raw: &str) -> Result<(usize, usize), InferenceError> {
    if raw.is_empty() {
        return Ok((0, 0));
    }
    let (package, file) = raw.split_once('/').ok_or(INVALID)?;
    let parse = |s: &str| {
        if s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse::<usize>().map_err(|_| INVALID)
        } else {
            Err(INVALID)
        }
    };
    Ok((parse(package)?, parse(file)?))
}

// A file URI resolves its owning package just like a package URI. Categories
// contain generic packages only, while the root spans both kinds in ID order.
fn select(
    mut packages: Vec<Package>,
    visible_owner: Option<i32>,
    parts: &[String],
    offset: usize,
) -> Result<(Vec<Package>, bool), InferenceError> {
    let personal = parts.first().is_some_and(|p| p == "personnal");
    let category = parts.first().filter(|p| p.starts_with('_'));
    let owner = if personal {
        parts
            .get(1)
            .map(|id| id.parse::<i32>().map_err(|_| INVALID))
            .transpose()?
    } else {
        None
    };
    if let Some(group) = category {
        let id = match group.as_str() {
            "_uncategorized" => None,
            code => Some(
                code.strip_prefix("_category-")
                    .ok_or(INVALID)?
                    .parse::<i32>()
                    .map_err(|_| INVALID)?,
            ),
        };
        packages.retain(|p| p.owner.is_none() && p.category == id);
    } else if let Some(code) = parts.get(if personal { 2 } else { 0 }) {
        let exact = packages
            .into_iter()
            .find(|p| p.owner == owner && p.code == *code)
            .ok_or(DENIED)?;
        return Ok((vec![exact], false));
    } else if personal {
        packages.retain(|p| p.owner.is_some() && (owner.is_none() || p.owner == owner));
    }
    if packages.is_empty()
        && (category.is_some() || owner.is_some_and(|id| Some(id) != visible_owner))
    {
        return Err(DENIED);
    }
    let batch: Vec<_> = packages
        .into_iter()
        .skip(offset)
        .take(PACKAGE_BATCH)
        .collect();
    let full = batch.len() == PACKAGE_BATCH;
    Ok((batch, full))
}

fn fold(value: &str) -> String {
    value.chars().default_case_fold().collect()
}

fn excerpt(data: &[u8], needle: &str) -> Option<String> {
    let source = String::from_utf8_lossy(data);
    let folded = fold(&source);
    let byte = folded.find(needle)?;
    let position = folded[..byte].chars().count();
    let start = position.saturating_sub(80);
    Some(
        source
            .chars()
            .skip(start)
            .take(position + 240 - start)
            .collect(),
    )
}

fn scan(
    packages: Vec<Package>,
    (offset, start): (usize, usize),
    needle: &str,
    text: bool,
    limit: usize,
) -> Result<(Vec<Value>, Option<String>), InferenceError> {
    let mut hits = Vec::new();
    let mut scanned = 0;
    let mut bytes = 0;
    for (index, package) in packages.into_iter().enumerate() {
        let files = package.files_with_types().map_err(failure)?;
        let mut metadata = None;
        let skip = if index == 0 { start } else { 0 };
        for (file, (path, size, is_text)) in files.into_iter().enumerate().skip(skip) {
            if hits.len() == limit || scanned >= FILE_BATCH || bytes >= TEXT_BATCH {
                return Ok((hits, Some(format!("{}/{file}", offset + index))));
            }
            scanned += 1;
            let name_match = fold(&format!("{}/{path}", package.code)).contains(needle);
            let snippet = if text && is_text && size <= TEXT_FILE {
                let data = package.read_limit(&path, TEXT_FILE).map_err(failure)?;
                bytes += data.len() as u64;
                excerpt(&data, needle)
            } else {
                None
            };
            if name_match || snippet.is_some() {
                let descriptor = metadata.get_or_insert_with(|| package_descriptor(&package));
                let resource = skill_file(&package, descriptor, &path, size);
                hits.push(json!({"resource":resource,"excerpt":snippet.unwrap_or_default(),
                    "conflicts":[],"score":null,"retrieval_sources":["lexical"],"source_refs":[],"passages":[]}));
            }
        }
    }
    Ok((hits, None))
}

pub(crate) async fn search(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    input: &Value,
    capabilities: &[&str],
) -> Result<String, InferenceError> {
    let uri = input["uri"].as_str().ok_or(INVALID)?;
    let parts = route(uri)?;
    let mode = input["mode"].as_str().unwrap_or("name");
    let text = match mode {
        "name" => false,
        "text" if capabilities.contains(&"read") => true,
        "text" => return Err(DENIED),
        _ => return Err(INVALID),
    };
    let query = input["query"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('\0'))
        .ok_or(INVALID)?;
    let position = cursor(input["cursor"].as_str().unwrap_or_default())?;
    let limit = input["max_results"].as_i64().unwrap_or(50).clamp(1, 100) as usize;
    let visible = catalogue_for(tx, agent, extra::direct_owner(&parts).map_err(failure)?).await?;
    let (packages, full) = select(
        visible.packages,
        visible.personal_owner.map(|(id, _)| id),
        &parts,
        position.0,
    )?;
    let needle = fold(query);
    let (mut hits, next) =
        tokio::task::spawn_blocking(move || scan(packages, position, &needle, text, limit))
            .await
            .map_err(|_| InferenceError::Storage)??;
    let next = next.or_else(|| full.then(|| format!("{}/0", position.0 + PACKAGE_BATCH)));
    for hit in &mut hits {
        // The package description is extracted from SKILL.md.
        if !capabilities.contains(&"read") {
            hit["resource"]["metadata"]["description"] = Value::Null;
        }
        if let Some(ops) = hit["resource"]["capabilities"].as_array_mut() {
            ops.retain(|op| op.as_str().is_some_and(|name| capabilities.contains(&name)));
        }
    }
    Ok(
        json!({"uri":uri,"mode":mode,"query":query,"indexing_status":"excluded",
         "hits":hits,"truncated":next.is_some(),"next_cursor":next,"retrieval_mode":"lexical",
         "degraded":false,"candidate_window_exhausted":false})
        .to_string(),
    )
}

#[cfg(test)]
pub(super) async fn verify(tx: &mut Transaction<'_, Postgres>, agent: i32, root: &str) {
    let text = json!({"uri":root,"query":"syntheticneedle","mode":"text","max_results":1});
    assert_eq!(search(tx, agent, &text, &["search"]).await, Err(DENIED));
    let caps = &["search", "read"];
    let mut request = text;
    let mut uris = Vec::new();
    for _ in 0..2 {
        let page: Value =
            serde_json::from_str(&search(tx, agent, &request, caps).await.unwrap()).unwrap();
        assert_eq!(page["hits"].as_array().unwrap().len(), 1);
        let hit = &page["hits"][0];
        assert!(hit["excerpt"].as_str().unwrap().contains("SyntheticNeedle"));
        assert_eq!(hit["resource"]["capabilities"], json!(["read"]));
        uris.push(hit["resource"]["uri"].as_str().unwrap().to_owned());
        if uris.len() == 1 {
            assert_eq!(page["truncated"], true);
            request["cursor"] = page["next_cursor"].clone();
        }
    }
    assert_eq!(
        uris,
        vec![
            format!("{root}SKILL.md"),
            format!("{root}docs/notes%20guide.md")
        ]
    );
    let query = json!({"uri":root,"query":"STRASSE","mode":"text"});
    let page: Value =
        serde_json::from_str(&search(tx, agent, &query, caps).await.unwrap()).unwrap();
    assert_eq!(page["hits"][0]["resource"]["uri"], uris[1]);
    let name = json!({"uri":root,"query":"docs/notes guide.md","mode":"name"});
    let page: Value =
        serde_json::from_str(&search(tx, agent, &name, &["search", "info"]).await.unwrap())
            .unwrap();
    assert_eq!(page["hits"][0]["resource"]["uri"], uris[1]);
    assert_eq!(page["hits"][0]["excerpt"], "");
    assert!(!page.to_string().contains("SyntheticNeedle"));
    for invalid in ["1", "0/-1", "1/2/3"] {
        request["cursor"] = json!(invalid);
        assert_eq!(search(tx, agent, &request, caps).await, Err(INVALID));
    }
}
