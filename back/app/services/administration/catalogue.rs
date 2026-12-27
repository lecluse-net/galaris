//! Bundled definitions and atomically published, pinned catalogue snapshots.
use axum::{Json, extract::State, http::HeaderMap};
use futures_util::{StreamExt, TryStreamExt, stream};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use tokio::{fs, sync::Mutex};

use super::{definitions, management};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

const BUNDLE: &str = "/opt/galaris/service-catalog";
const CACHE: &str = "/data/service-catalog/snapshot.json";
static REFRESH: Mutex<()> = Mutex::const_new(());
type Entries = BTreeMap<String, Value>;

fn revision(sha: &str) -> bool {
    sha.len() == 40
        && sha
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}

pub(crate) fn yaml(data: &str) -> Result<Value, ()> {
    serde_saphyr::from_str_with_options(
        data,
        serde_saphyr::options! {
            // One definition per file. Keep the parser's stack and alias
            // expansion protections independent of the size of flat catalogues.
            budget: serde_saphyr::budget! {
                max_documents: 1,
                max_reader_input_bytes: None,
                max_events: usize::MAX,
                max_nodes: usize::MAX,
                max_total_scalar_bytes: usize::MAX,
            },
        },
    )
    .map_err(|_| ())
}

fn filenames(data: &str) -> Result<Vec<String>, ()> {
    let index = yaml(data)?;
    let names = index["services"].as_array().ok_or(())?;
    if index["format_version"] != 1 || names.is_empty() {
        return Err(());
    }
    let mut seen = BTreeSet::new();
    for raw in names {
        let name = raw.as_str().ok_or(())?;
        let stem = name.strip_suffix(".yaml").ok_or(())?;
        if !stem.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            || !stem
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || !seen.insert(name.to_owned())
        {
            return Err(());
        }
    }
    Ok(seen.into_iter().collect())
}

fn version(text: &str) -> Option<[u64; 3]> {
    text.split('.')
        .map(|s| s.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?
        .try_into()
        .ok()
}

pub(crate) fn catalogue_preset(raw: Value, extra_protocols: &[String]) -> Result<Value, ()> {
    super::super::catalog_validation::validate(&raw).map_err(|_| ())?;
    let code = raw["code"].clone();
    let mut definition = Value::Object(definitions::normalize(raw).map_err(|_| ())?);
    definition["code"] = code;
    let fields = definition.as_object_mut().ok_or(())?;
    fields.entry("description").or_insert(json!(""));
    fields
        .entry("connection_schema")
        .or_insert(json!({"params":{}}));
    for field in [
        "icon",
        "capabilities",
        "work_config",
        "mcp_config",
        "rest_config",
        "messenger_config",
        "file_share_config",
        "listener_config",
        "calendar_config",
        "carddav_config",
        "mail_config",
    ] {
        fields.entry(field).or_insert(Value::Null);
    }
    let mcp = &definition["mcp_config"];
    let truthy = super::super::protocol_catalogue::truthy;
    if definition["catalog"].is_null()
        || mcp["type"] == "stdio"
        || truthy(&mcp["auth"]["token_static"])
        || truthy(&mcp["headers"])
        || truthy(&mcp["env"])
        || truthy(&definition["listener_config"]["token"])
        || definition["connection_schema"]["params"]
            .as_object()
            .is_some_and(|params| {
                params
                    .values()
                    .any(|d| d["type"] == "password" && truthy(&d["default"]))
            })
    {
        return Err(());
    }
    if let Some(bridge) = crate::app::messenger::bridge_definition(
        definition["messenger_config"]["service"]
            .as_str()
            .unwrap_or_default(),
    ) {
        for setting in bridge["settings"].as_array().ok_or(())? {
            if setting["type"] == "password"
                && truthy(
                    &definition["messenger_config"]["settings"]
                        [setting["key"].as_str().ok_or(())?],
                )
            {
                return Err(());
            }
        }
    }
    let current = std::fs::read_to_string("/opt/galaris-version")
        .ok()
        .and_then(|v| version(v.trim()))
        .or_else(|| version(env!("CARGO_PKG_VERSION")))
        .ok_or(())?;
    let metadata = &definition["catalog"];
    let reason = if metadata["format_version"] != 1 {
        "format"
    } else if version(metadata["minimum_galaris_version"].as_str().ok_or(())?).ok_or(())? > current
    {
        "version"
    } else if definition["capabilities"].as_array().is_none_or(|caps| {
        caps.is_empty()
            || caps.iter().any(|cap| {
                !extra_protocols
                    .iter()
                    .any(|name| cap.as_str() == Some(name.as_str()))
                    && !definitions::CONFIG.iter().any(|(kind, _, protocols)| {
                        protocols
                            .iter()
                            .any(|p| cap.as_str() == Some(format!("{p}.{kind}").as_str()))
                    })
            })
    }) {
        "protocol"
    } else {
        "supported"
    };
    Ok(json!({"definition":definition,"compatible":reason=="supported","compatibility":reason}))
}

fn insert(entries: &mut Entries, raw: Value, protocols: &[String]) -> Result<(), ()> {
    let entry = catalogue_preset(raw, protocols)?;
    let code = entry["definition"]["code"].as_str().ok_or(())?.to_owned();
    if entries.insert(code, entry).is_some() {
        return Err(());
    }
    Ok(())
}

async fn file(path: &Path) -> Result<String, ()> {
    fs::read_to_string(path).await.map_err(|_| ())
}

async fn cached(path: &Path, protocols: &[String]) -> Result<(String, Entries), ()> {
    let raw: Value = serde_json::from_str(&file(path).await?).map_err(|_| ())?;
    let sha = raw["revision"].as_str().filter(|s| revision(s)).ok_or(())?;
    let items = raw["entries"].as_array().ok_or(())?;
    if raw["source"] != "github" || items.is_empty() {
        return Err(());
    }
    let mut entries = Entries::new();
    for item in items {
        insert(&mut entries, item["definition"].clone(), protocols)?;
    }
    Ok((sha.to_owned(), entries))
}

fn snapshot(entries: Entries, sha: &str, failed: bool) -> Value {
    let mut entries = entries.into_values().collect::<Vec<_>>();
    entries.sort_by_cached_key(|e| {
        e["definition"]["label"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase()
    });
    json!({"revision":sha,"source":if sha=="bundled"{"bundled"}else{"github"},"entries":entries,"refresh_failed":failed})
}

async fn load(
    bundle: &Path,
    cache: &Path,
    failed: bool,
    protocols: &[String],
) -> Result<Value, ()> {
    let mut entries = Entries::new();
    for name in filenames(&file(&bundle.join("index.yaml")).await?)? {
        insert(
            &mut entries,
            yaml(&file(&bundle.join(name)).await?)?,
            protocols,
        )?;
    }
    let mut sha = "bundled".to_owned();
    if let Ok((revision, saved)) = cached(cache, protocols).await {
        sha = revision;
        for (code, item) in saved {
            if item["compatible"] == true || !entries.contains_key(&code) {
                entries.insert(code, item);
            }
        }
    }
    Ok(snapshot(entries, &sha, failed))
}

async fn fetch(client: &reqwest::Client, url: &str) -> Result<String, ()> {
    let mut response = client.get(url).send().await.map_err(|_| ())?;
    if !response.status().is_success() {
        return Err(());
    }
    let mut data = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| ())? {
        data.extend_from_slice(&bytes);
    }
    String::from_utf8(data).map_err(|_| ())
}

async fn download() -> Result<Value, ()> {
    let client = reqwest::Client::builder()
        .user_agent("Galaris-service-catalog")
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| ())?;
    let head: Value = serde_json::from_str(
        &fetch(
            &client,
            "https://api.github.com/repos/lecluse-net/galaris/commits/main",
        )
        .await?,
    )
    .map_err(|_| ())?;
    let sha = head["sha"].as_str().filter(|sha| revision(sha)).ok_or(())?;
    let base = format!(
        "https://raw.githubusercontent.com/lecluse-net/galaris/{sha}/back/assets/service_catalog"
    );
    let names = filenames(&fetch(&client, &format!("{base}/index.yaml")).await?)?;
    let mut results = stream::iter(names)
        .map(|name| {
            let url = format!("{base}/{name}");
            let client = client.clone();
            async move { yaml(&fetch(&client, &url).await?) }
        })
        .buffer_unordered(5);
    let mut entries = Entries::new();
    while let Some(value) = results.try_next().await? {
        insert(&mut entries, value, &[])?;
    }
    Ok(snapshot(entries, sha, false))
}

async fn save(path: &Path, data: Value) -> Result<(), ()> {
    let bytes = serde_json::to_vec(&data).map_err(|_| ())?;
    fs::create_dir_all(path.parent().ok_or(())?)
        .await
        .map_err(|_| ())?;
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    if fs::write(&temp, bytes).await.is_err() || fs::rename(&temp, path).await.is_err() {
        let _ = fs::remove_file(&temp).await;
        return Err(());
    }
    Ok(())
}

pub(super) async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, management::READ_PRIVILEGES).await?;
    compose(&state.pool, false).await
}

pub(super) async fn refresh(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, &["SERVICE_EDIT"]).await?;
    let _guard = REFRESH.lock().await;
    let cache = Path::new(CACHE);
    let failed = match download().await {
        Ok(snapshot) => save(cache, snapshot).await.is_err(),
        _ => true,
    };
    compose(&state.pool, failed).await
}

pub(crate) async fn base_preset_codes() -> Result<Vec<String>, ()> {
    let base = load(Path::new(BUNDLE), Path::new(CACHE), false, &[]).await?;
    base["entries"]
        .as_array()
        .ok_or(())?
        .iter()
        .map(|item| {
            item["definition"]["code"]
                .as_str()
                .map(str::to_owned)
                .ok_or(())
        })
        .collect()
}

async fn compose(pool: &sqlx::PgPool, failed: bool) -> Result<Json<Value>, ApiError> {
    let active = crate::app::plugin::active_contributions(pool).await?;
    let protocols = active
        .file_protocols
        .into_iter()
        .map(|(code, _)| format!("{code}.file_share"))
        .collect::<Vec<_>>();
    let mut base = load(Path::new(BUNDLE), Path::new(CACHE), failed, &protocols)
        .await
        .map_err(|_| ApiError::internal())?;
    let entries = base["entries"]
        .as_array_mut()
        .ok_or_else(ApiError::internal)?;
    for preset in active.presets {
        let item = catalogue_preset(preset, &protocols).map_err(|_| ApiError::internal())?;
        if !entries
            .iter()
            .any(|e| e["definition"]["code"] == item["definition"]["code"])
        {
            entries.push(item);
        }
    }
    entries.sort_by_cached_key(|e| {
        e["definition"]["label"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase()
    });
    Ok(Json(base))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn service_catalogue_revalidates_cache_and_rejects_unsafe_presets() {
        let large = format!(
            "summary: {}\nitems: [{}]",
            "x".repeat(524_289),
            "1,".repeat(65_537)
        );
        let parsed = yaml(&large).unwrap();
        assert_eq!(parsed["items"].as_array().unwrap().len(), 65_537);
        assert!(yaml("code: first\n---\ncode: second\n").is_err());
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).await.unwrap();
        let cache = dir.join("snapshot.json");
        let mut raw = json!({"code":"example","label":"Original","catalog":{"version":"1.0.0"},"capabilities":["rest.api"],"rest_config":{"base_url":"https://synthetic.invalid"}});
        fs::write(
            dir.join("index.yaml"),
            "format_version: 1\nservices: [example.yaml]\n",
        )
        .await
        .unwrap();
        fs::write(dir.join("example.yaml"), raw.to_string())
            .await
            .unwrap();
        raw["label"] = json!("Updated");
        let publish = |item: &Value| {
            save(
                &cache,
                json!({"revision":"a".repeat(40),"source":"github","entries":[{"definition":item,"compatible":true}]}),
            )
        };
        publish(&raw).await.unwrap();
        let fresh = load(&dir, &cache, false, &[]).await.unwrap();
        assert_eq!(fresh["source"], "github");
        assert_eq!(fresh["entries"][0]["definition"]["label"], "Updated");
        let mut extension = raw.clone();
        extension["capabilities"] = json!(["archive.file_share"]);
        publish(&extension).await.unwrap();
        let inactive = load(&dir, &cache, false, &[]).await.unwrap();
        assert_eq!(inactive["entries"][0]["definition"]["label"], "Original");
        let active = load(&dir, &cache, false, &["archive.file_share".to_owned()])
            .await
            .unwrap();
        assert_eq!(active["entries"][0]["definition"]["label"], "Updated");
        raw["catalog"]["minimum_galaris_version"] = json!("999.0.0");
        publish(&raw).await.unwrap();
        let fallback = load(&dir, &cache, true, &[]).await.unwrap();
        assert_eq!(fallback["entries"][0]["definition"]["label"], "Original");
        assert_eq!(fallback["refresh_failed"], true);
        raw["connection_schema"] =
            json!({"params":{"token":{"type":"password","default":"synthetic"}}});
        publish(&raw).await.unwrap();
        assert_eq!(
            load(&dir, &cache, false, &[]).await.unwrap()["source"],
            "bundled"
        );
        assert!(filenames("format_version: 1\nservices: [../example.yaml]").is_err());
        fs::remove_dir_all(dir).await.unwrap();
    }
}
