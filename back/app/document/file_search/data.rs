use super::*;
use serde_json::json;
use uuid::Uuid;

async fn page(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    work: Option<Uuid>,
    cursor: &str,
    limit: usize,
    id: Option<Uuid>,
    query: &str,
) -> Result<(Vec<Value>, Option<Uuid>), InferenceError> {
    let after = if cursor.is_empty() {
        None
    } else {
        Some(work_files::uuid(cursor)?)
    };
    let sql=format!("SELECT candidate.id,jsonb_build_object('uri','data://'||candidate.id,
           'name',candidate.title,'media_type','application/json','size',candidate.size_bytes,
           'revision',candidate.revision,'lock_version',candidate.lock_version,'modified_at',candidate.updated_at,
           'is_collection',false,'capabilities',ARRAY['info','read'],
           'metadata',jsonb_build_object('resource_type','dataset','document_format','data','format_version',candidate.format_version))
           FROM (SELECT d.*,s.global_access,s.group_access,false AS orphan_process FROM public.documents d
           JOIN public.share_configs s ON s.id=d.share_id AND s.deleted_at IS NULL AND s.resource_kind='document'
           WHERE ($1::uuid IS NULL OR d.id=$1) AND d.document_format='data' AND d.deleted_at IS NULL
           AND d.provider_code='native' AND d.storage_kind='text' AND ($5::uuid IS NULL OR d.id>$5)
           AND strpos(lower(d.title),lower($6))>0) candidate CROSS JOIN LATERAL ({}) acl
           WHERE acl.allowed OR (candidate.owner_agent_id=$3 AND $4::text IS NOT NULL AND starts_with(candidate.creation_key,$4))
           ORDER BY candidate.id LIMIT $7",live_acl::work_read_subquery());
    let rows = sqlx::query_as::<_, (Uuid, Value)>(&sql)
        .bind(id)
        .bind(user)
        .bind(agent)
        .bind(work.map(|w| format!("work-file-create:v1:{agent}:{w}:")))
        .bind(after)
        .bind(query)
        .bind(i64::try_from(limit).unwrap_or(i64::MAX).saturating_add(1))
        .fetch_all(&mut **tx)
        .await
        .map_err(storage)?;
    let mut entries = Vec::new();
    let mut last = None;
    let total = rows.len();
    for (id, value) in rows.into_iter().take(limit) {
        let entry = work_files::descriptor(value);
        entries.push(entry);
        last = Some(id);
    }
    let next = last.filter(|_| entries.len() < total);
    Ok((entries, next))
}

pub(in crate::app::document) async fn collection(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    work: Option<Uuid>,
    name: &str,
    cursor: &str,
    limit: Option<u32>,
) -> Result<Value, InferenceError> {
    match name {
        "file_info" => Ok(work_files::descriptor(
            json!({"uri":"data://","name":"Datasets","label_code":"scheme_data","media_type":"inode/directory","metadata":{},"is_collection":true}),
        )),
        "file_list" => {
            let (entries, next) = page(
                tx,
                agent,
                user,
                work,
                cursor,
                limit.unwrap_or(50).max(1) as usize,
                None,
                "",
            )
            .await?;
            Ok(
                json!({"uri":"data://","indexing_status":"excluded","entries":entries,"ancestors":[],"truncated":next.is_some(),"next_cursor":next}),
            )
        }
        _ => Err(INVALID),
    }
}
pub(super) async fn search(
    tx: &mut Tx<'_>,
    permit: &Permit,
    input: &Value,
) -> Result<String, InferenceError> {
    let path = input["uri"]
        .as_str()
        .and_then(|u| u.strip_prefix("data://"))
        .ok_or(INVALID)?;
    let id = if path.is_empty() {
        None
    } else {
        Some(work_files::uuid(path)?)
    };
    let query = input["query"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('\0'))
        .ok_or(INVALID)?;
    if matches!(input["mode"].as_str(), Some("text" | "semantic")) {
        return Box::pin(lexical(tx, permit, input, id, query)).await;
    }
    let limit = input["max_results"].as_u64().unwrap_or(50) as usize;
    let cursor = input["cursor"].as_str().unwrap_or("");
    let (entries, next) = page(
        tx,
        permit.agent,
        permit.user,
        permit.work,
        cursor,
        limit,
        id,
        query,
    )
    .await?;
    let mut caps = capabilities(tx, permit).await?;
    caps.retain(|name| *name != "list");
    let hits=entries.into_iter().map(|mut resource|{
        resource["capabilities"]=json!(caps);
        json!({"resource":resource,"excerpt":resource["name"],"conflicts":[],"score":null,"retrieval_sources":[],"source_refs":[],"passages":[]})
    }).collect::<Vec<_>>();
    Ok(json!({"uri":input["uri"],"indexing_status":"excluded","query":query,"mode":"name","hits":hits,"truncated":next.is_some(),"next_cursor":next}).to_string())
}

use base64::{Engine, engine::general_purpose::URL_SAFE};
use futures_util::TryStreamExt;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

fn terms(text: &str) -> BTreeSet<String> {
    text.nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

struct Matches {
    wanted: BTreeSet<String>,
    best: Vec<(usize, Value)>,
    revision: i64,
}

impl Matches {
    fn emit(&mut self, doc: &Value, pointer: &str) {
        self.emit_text(&doc.to_string(), pointer);
    }
    fn emit_text(&mut self, text: &str, pointer: &str) {
        let score = self.wanted.intersection(&terms(text)).count();
        if score != 0 || self.best.is_empty() {
            if score > 0 && self.best.first().is_some_and(|(score, _)| *score == 0) {
                self.best.clear();
            }
            self.best.push((
                score,
                json!({"json_pointer":pointer,"excerpt":text,"source_revision":self.revision}),
            ));
        }
    }
    fn visit(&mut self, doc: &Value, path: &str) {
        match doc {
            Value::Array(items) if !items.is_empty() => {
                for (i, item) in items.iter().enumerate() {
                    self.visit(item, &format!("{path}/{i}"));
                }
            }
            Value::Object(map)
                if !map.is_empty()
                    && (map.values().any(Value::is_array)
                        || map.values().all(Value::is_object)) =>
            {
                let arrays = map.values().any(Value::is_array);
                if arrays {
                    let meta = map
                        .iter()
                        .filter(|(_, v)| !v.is_array())
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect::<serde_json::Map<_, _>>();
                    if !meta.is_empty() {
                        self.emit(&Value::Object(meta), path);
                    }
                }
                for (key, value) in map {
                    if !arrays || value.is_array() {
                        self.visit(
                            value,
                            &format!("{path}/{}", key.replace('~', "~0").replace('/', "~1")),
                        );
                    }
                }
            }
            _ => self.emit(doc, path),
        }
    }
}

async fn lexical(
    tx: &mut Tx<'_>,
    permit: &Permit,
    input: &Value,
    id: Option<Uuid>,
    query: &str,
) -> Result<String, InferenceError> {
    // Match the existing Python cursor, including its JSON spaces.
    let encoded = format!("[{}, {}, {}]", input["uri"], json!(query), input["mode"]);
    let signature = &hex::encode(Sha256::digest(encoded))[..20];
    let offset = match input["cursor"].as_str().unwrap_or("") {
        "" => 0,
        raw => {
            let value: Value = serde_json::from_slice(&URL_SAFE.decode(raw).map_err(|_| INVALID)?)
                .map_err(|_| INVALID)?;
            if value["signature"] != signature {
                return Err(INVALID);
            }
            value["offset"]
                .as_i64()
                .filter(|v| *v >= 0)
                .ok_or(INVALID)?
        }
    };
    let limit = input["max_results"].as_i64().unwrap_or(50).max(1);
    let mut caps = capabilities(tx, permit).await?;
    caps.retain(|name| *name != "list");
    let sql =
        include_str!("data.sql").replace("/* live access */", &live_acl::work_read_subquery());
    let mut rows = sqlx::query_as::<_, (Value, String)>(&sql)
        .bind(id)
        .bind(permit.user)
        .bind(permit.agent)
        .bind(
            permit
                .work
                .map(|w| format!("work-file-create:v1:{}:{w}:", permit.agent)),
        )
        .bind(query)
        .bind(limit.saturating_add(1))
        .bind(offset)
        .fetch(&mut **tx);
    let mut hits = Vec::new();
    let mut more = false;
    while let Some((info, source)) = rows.try_next().await.map_err(storage)? {
        if hits.len() >= limit as usize {
            more = true;
            break;
        }
        let mut matches = Matches {
            wanted: terms(query),
            revision: info["revision"].as_i64().ok_or(INVALID)?,
            best: vec![],
        };
        if let Ok(doc) = serde_json::from_str(&source) {
            matches.visit(&doc, "");
        } else {
            // A legal tree deeper than serde's in-memory Value decoder can
            // still supply its complete, validated source without recursion.
            let raw: &serde_json::value::RawValue =
                serde_json::from_str(&source).map_err(|_| INVALID)?;
            matches.emit_text(raw.get(), "");
        }
        matches
            .best
            .sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        let passages: Vec<_> = matches.best.into_iter().map(|(_, v)| v).collect();
        let mut resource = work_files::descriptor(info);
        resource["capabilities"] = json!(caps);
        hits.push(json!({"resource":resource,"excerpt":passages.first().map(|p|&p["excerpt"]),"passages":passages,
            "score":1.0/(61.0+offset as f64+hits.len() as f64),"retrieval_sources":["dataset_lexical"],"conflicts":[],"source_refs":[]}));
    }
    let next = more.then(|| {
        URL_SAFE
            .encode(json!({"offset":offset+hits.len() as i64,"signature":signature}).to_string())
    });
    let fallback = input["mode"] == "semantic";
    Ok(json!({"uri":input["uri"],"query":query,"mode":input["mode"],"indexing_status":"excluded",
        "hits":hits,"truncated":more,"next_cursor":next,"retrieval_mode":"lexical","degraded":fallback,
        "degradation_reason":fallback.then_some("dataset_embedding_unavailable"),"ranking_version":"dataset-hybrid/1",
        "candidate_window_exhausted":false,"index_coverage":null}).to_string())
}

#[test]
fn matching_rows_keep_long_values_beyond_the_first_three() {
    let mut matches = Matches {
        wanted: terms("needle"),
        best: vec![],
        revision: 1,
    };
    let value = format!("needle {} end", "x".repeat(2001));
    matches.visit(&json!(vec![&value; 5]), "");
    assert_eq!(matches.best.len(), 5);
    assert_eq!(matches.best[4].1["json_pointer"], "/4");
    assert_eq!(matches.best[4].1["excerpt"], json!(value).to_string());
}
