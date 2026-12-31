//! Data reads. Only the identity and the callers enter SQL.
//! Paths always apply to the authorized JSON snapshot in memory.
use super::mcp_reads::{DENIED, Permit, Tx, storage};
use crate::app::inference::contracts::InferenceError;
use caseless::Caseless;
use serde_json::{Map, Value, json};
use std::cmp::Ordering;
use uuid::Uuid;
mod decimal;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid Data query or revision.");
type Result<T> = std::result::Result<T, InferenceError>;

pub(super) fn schema() -> Value {
    let path = json!({"type":"string","pattern":"^(?:/(?:[^~]|~[01])*)?$"});
    let scalar = json!({"type":["null","string","boolean","number"]});
    json!({"type":"object","additionalProperties":false,"required":["uri","query"],"properties":{
      "uri":{"type":"string","pattern":"^data://[a-fA-F0-9-]{36}$"},
      "query":{"type":"object","additionalProperties":false,"properties":{
        "path":path,"fields":{"type":"array","items":path},
        "filters":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["path"],
          "properties":{"path":path,"op":{"enum":["eq","ne","lt","lte","gt","gte","contains","in","exists"]},
          "value":{"anyOf":[scalar,{"type":"array","items":scalar}]}}}},
        "sort":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["path"],
          "properties":{"path":path,"descending":{"type":"boolean"}}}},
        "aggregates":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["name","op"],
          "properties":{"name":{"type":"string","minLength":1},"op":{"enum":["count","sum","min","max","avg"]},"path":{"anyOf":[path,{"type":"null"}]}}}},
        "offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1},
        "include_rows":{"type":"boolean"},"expected_revision":{"type":["integer","null"],"minimum":1}
      }}
    }})
}

impl Permit {
    pub(crate) async fn authorize_query_observation(
        &self,
        tx: &mut Tx<'_>,
        uri: &str,
        page: &Value,
    ) -> Result<()> {
        let id = Uuid::parse_str(uri.strip_prefix("data://").ok_or(DENIED)?).map_err(|_| DENIED)?;
        if page["uri"] != format!("data://{id}") || !self.documents {
            return Err(DENIED);
        }
        resource(tx, self, id, false).await.map(drop)
    }
}

pub(super) async fn read(tx: &mut Tx<'_>, p: &Permit, input: &Value) -> Result<String> {
    let id = Uuid::parse_str(
        input["uri"]
            .as_str()
            .and_then(|u| u.strip_prefix("data://"))
            .ok_or(INVALID)?,
    )
    .map_err(|_| INVALID)?;
    let (revision, content) = resource(tx, p, id, true).await?;
    let content = content.ok_or(DENIED)?;
    let q = &input["query"];
    if !q["expected_revision"].is_null() && q["expected_revision"] != revision {
        return Err(INVALID);
    }
    let mut result = execute(&content, q)?;
    result["uri"] = json!(format!("data://{id}"));
    result["revision"] = json!(revision);
    Ok(result.to_string())
}
async fn resource(
    tx: &mut Tx<'_>,
    p: &Permit,
    id: Uuid,
    read: bool,
) -> Result<(i32, Option<String>)> {
    let sql=format!("SELECT candidate.revision, CASE WHEN $5 THEN candidate.content END FROM (
      SELECT d.*,s.global_access,s.group_access,false AS orphan_process FROM public.documents d
      JOIN public.share_configs s ON s.id=d.share_id WHERE d.id=$1 AND d.document_format='data'
      AND d.deleted_at IS NULL AND s.deleted_at IS NULL AND s.resource_kind='document'
      AND d.provider_code='native' FOR SHARE OF d,s
    ) candidate CROSS JOIN LATERAL ({}) acl WHERE acl.allowed
      OR (candidate.owner_agent_id=$3 AND $4::text IS NOT NULL AND starts_with(candidate.creation_key,$4))",
      super::live_acl::work_read_subquery());
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(p.user)
        .bind(p.agent)
        .bind(
            p.work
                .map(|w| format!("work-file-create:v1:{}:{w}:", p.agent)),
        )
        .bind(read)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?
        .ok_or(DENIED)
}

fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn cmp(a: &Value, b: &Value) -> Result<Ordering> {
    match (a, b) {
        (Value::Number(_), Value::Number(_)) => decimal::compare(a, b),
        (Value::String(a), Value::String(b)) => Ok(a.cmp(b)),
        _ => Err(INVALID),
    }
}
fn eq(a: &Value, b: &Value) -> Result<bool> {
    if a.is_number() && b.is_number() {
        return Ok(cmp(a, b)?.is_eq());
    }
    Ok(a == b)
}
fn matches(row: &Value, f: &Value) -> Result<bool> {
    let v = row.pointer(f["path"].as_str().ok_or(INVALID)?);
    let b = &f["value"];
    let op = f["op"].as_str().unwrap_or("eq");
    if op == "exists" {
        return Ok(v.is_some() == b.as_bool().ok_or(INVALID)?);
    }
    let Some(a) = v else { return Ok(false) };
    Ok(match op {
        "eq" => eq(a, b)?,
        "ne" => !eq(a, b)?,
        "in" => {
            for item in array(b) {
                if eq(a, item)? {
                    return Ok(true);
                }
            }
            false
        }
        "contains" => match (a.as_str(), b.as_str()) {
            (Some(a), Some(b)) => a
                .chars()
                .default_case_fold()
                .collect::<String>()
                .contains(&b.chars().default_case_fold().collect::<String>()),
            _ => false,
        },
        _ if a.is_null() => false,
        "lt" => cmp(a, b)?.is_lt(),
        "lte" => cmp(a, b)?.is_le(),
        "gt" => cmp(a, b)?.is_gt(),
        "gte" => cmp(a, b)?.is_ge(),
        _ => return Err(INVALID),
    })
}
fn selection<'a>(content: &'a str, path: &str) -> Result<&'a str> {
    use serde_json::value::RawValue;
    let mut current: &'a RawValue = serde_json::from_str(content).map_err(|_| INVALID)?;
    for segment in path.split('/').skip(1) {
        let raw = current.get();
        current = match raw.as_bytes().first() {
            Some(b'{') => {
                let key = segment.replace("~1", "/").replace("~0", "~");
                let fields: std::collections::BTreeMap<String, &RawValue> =
                    serde_json::from_str(raw).map_err(|_| INVALID)?;
                *fields.get(&key).ok_or(INVALID)?
            }
            Some(b'[') => {
                let index = segment.parse::<usize>().map_err(|_| INVALID)?;
                if index.to_string() != segment {
                    return Err(INVALID);
                }
                let items: Vec<&RawValue> = serde_json::from_str(raw).map_err(|_| INVALID)?;
                *items.get(index).ok_or(INVALID)?
            }
            _ => return Err(INVALID),
        };
    }
    Ok(current.get())
}

fn execute(content: &str, q: &Value) -> Result<Value> {
    let path = q["path"].as_str().unwrap_or("");
    let selected: Value = serde_json::from_str(selection(content, path)?).map_err(|_| INVALID)?;
    let selected = &selected;
    let rows = selected
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(selected));
    let filters = array(&q["filters"]);
    for f in filters {
        if (f["op"] == "exists" && !f["value"].is_boolean())
            || (f["op"] == "in" && !f["value"].is_array())
        {
            return Err(INVALID);
        }
    }
    let mut matched = Vec::new();
    'row: for (i, row) in rows.iter().enumerate() {
        for filter in filters {
            if !matches(row, filter)? {
                continue 'row;
            }
        }
        matched.push((i, row));
    }
    // Stable sort from the least significant key. Validate each column
    // before comparing, with null and absent values always last.
    for order in array(&q["sort"]).iter().rev() {
        let key = order["path"].as_str().ok_or(INVALID)?;
        let mut sample = None;
        for (_, row) in &matched {
            if let Some(v) = row.pointer(key).filter(|v| !v.is_null()) {
                cmp(*sample.get_or_insert(v), v)?;
            }
        }
        let desc = order["descending"] == true;
        matched.sort_by(|(_, a), (_, b)| {
            match (
                a.pointer(key).filter(|v| !v.is_null()),
                b.pointer(key).filter(|v| !v.is_null()),
            ) {
                (Some(a), Some(b)) => {
                    let ord = cmp(a, b).expect("validated sort values");
                    if desc { ord.reverse() } else { ord }
                }
                (None, None) => Ordering::Equal,
                (None, _) => Ordering::Greater,
                (_, None) => Ordering::Less,
            }
        });
    }
    let mut totals = Map::new();
    for a in array(&q["aggregates"]) {
        let name = a["name"].as_str().ok_or(INVALID)?;
        let op = a["op"].as_str().ok_or(INVALID)?;
        if totals.contains_key(name) {
            return Err(INVALID);
        }
        let n = matched.len();
        let mut out = json!({"value":n,"present":n,"missing":0,"null":0});
        if let Some(key) = a["path"].as_str() {
            let mut values = Vec::new();
            let mut present = 0;
            for (_, row) in &matched {
                if let Some(v) = row.pointer(key) {
                    present += 1;
                    if !v.is_null() {
                        values.push(v)
                    }
                }
            }
            out = json!({"present":present,"missing":n-present,"null":present-values.len()});
            decimal::aggregate(op, &values, &mut out)?;
        } else if op != "count" {
            return Err(INVALID);
        }
        totals.insert(name.to_owned(), out);
    }
    let mut items = Vec::new();
    let offset = q["offset"].as_u64().unwrap_or(0) as usize;
    let limit = q["limit"].as_u64().unwrap_or(50) as usize;
    let include = q["include_rows"] != false;
    if include {
        for (i, row) in matched.iter().skip(offset).take(limit) {
            let pointer = if selected.is_array() {
                format!("{path}/{i}")
            } else {
                path.to_owned()
            };
            let fields = array(&q["fields"]);
            let mut projection = Map::new();
            for field in fields {
                let key = field.as_str().ok_or(INVALID)?;
                if let Some(v) = row.pointer(key) {
                    projection.insert(key.to_owned(), v.clone());
                }
            }
            let projected = Value::Object(projection);
            let value = if fields.is_empty() { *row } else { &projected };
            let item = json!({"json_pointer":pointer,"value":value});
            items.push(item);
        }
    }
    let next = offset + items.len();
    let more = include && next < matched.len();
    Ok(
        json!({"items":items,"scanned_rows":rows.len(),"matched_rows":matched.len(),"aggregates":totals,
        "has_more":more,"byte_limited":false,"next_offset":more.then_some(next)}),
    )
}
#[cfg(test)]
#[path = "tests/data_query/mod.rs"]
mod tests;
