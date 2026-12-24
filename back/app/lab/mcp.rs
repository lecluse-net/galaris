//! Mechanism metadata follows the public Lab contracts (including rubric and example)
//! exported from the ten registered evaluators. Model choices are read live.
use super::catalogue::{self, REGISTRY};
use crate::app::{harness::contracts::InferenceError, services::native_capabilities::LabRead};
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};

pub(crate) fn schema(op: LabRead) -> Value {
    if op == LabRead::InputPreview { return super::datasets::preview::schema(); }
    if op == LabRead::TopicPreview {
        return topic_range::schema();
    }
    if op == LabRead::ProcessCampaignGet {
        return json!({"type":"object","additionalProperties":false,"properties":{"campaign_id":{"type":"string","format":"uuid"},"page":{"type":"integer","default":1},"page_size":{"type":"integer","default":50}},"required":["campaign_id"]});
    }
    if op == LabRead::OperationGet {
        return json!({"type":"object","additionalProperties":false,"properties":{"operation_id":{"type":"string","format":"uuid"},"offset":{"type":"integer","default":0},"length":{"type":"integer","default":50000}},"required":["operation_id"]});
    }
    let mut schema = json!({"type":"object","properties":{},"additionalProperties":false});
    if op.requires_sources() && op != LabRead::SourceList {
        schema["required"] = json!([]);
    } else if op != LabRead::List {
        let mut keys = REGISTRY.iter().map(|item| &item["key"]).collect::<Vec<_>>();
        keys.sort_by_key(|key| key.as_str() != Some("dispatcher"));
        schema["properties"]["mechanism"] = json!({"type":"string","enum":keys});
        schema["required"] = json!(["mechanism"]);
    }
    if matches!(
        op,
        LabRead::SourceList | LabRead::WorkCandidates | LabRead::WorkList
    ) {
        schema["properties"]["search"] =
            json!({"anyOf":[{"type":"string"},{"type":"null"}],"default":null});
    }
    if op == LabRead::TopicPersonList {
        schema["properties"]["agent_id"] = json!({"type":"integer"});
        schema["required"] = json!(["agent_id"]);
    }
    if let Some(field) = op.identifier() {
        schema["properties"][field] = json!({"type":"string","format":"uuid"});
        schema["required"]
            .as_array_mut()
            .unwrap()
            .push(json!(field));
    }
    if op == LabRead::ReviewGet {
        schema["properties"]["result_id"] = json!({"type":"string","format":"uuid"});
        schema["required"]
            .as_array_mut()
            .unwrap()
            .push(json!("result_id"));
    }
    if op == LabRead::RunCompare {
        for name in ["left_run_id", "right_run_id"] {
            schema["properties"][name] = json!({"type":"string","format":"uuid"});
        }
        schema["properties"]["axis"] =
            json!({"type":"string","enum":["model","prompt","parameters"]});
        schema["properties"]["focus"] = json!({"type":"string","enum":["all","critical","verdict","dimension"],"default":"all"});
        schema["properties"]["dimension"] = json!({"type":["string","null"]});
        schema["required"] = json!(["mechanism", "left_run_id", "right_run_id", "axis"]);
    }
    if op.paged() {
        schema["properties"]["pagination"] = json!({"type":"object","additionalProperties":false,
          "properties":{"limit":{"type":"integer","default":50,"enum":[10,20,50,100,500]},
             "offset":{"type":"integer","minimum":0,"default":0},"summary_only":{"type":"boolean","default":false}}});
        schema["required"]
            .as_array_mut()
            .unwrap()
            .push(json!("pagination"));
    }
    schema
}

impl LabRead {
    fn identifier(self) -> Option<&'static str> {
        use LabRead::*;
        match self {
            DatasetGet | CaseList | RunList => Some("dataset_id"),
            CaseGet => Some("case_id"),
            RunGet | RunResults | CampaignList => Some("run_id"),
            CampaignGet | ReviewGet | ReviewList => Some("campaign_id"),
            _ => None,
        }
    }
    pub(super) fn paged(self) -> bool {
        use LabRead::*;
        self.requires_sources()
            || matches!(
                self,
                DatasetList
                    | CaseList
                    | RunList
                    | RunCompare
                    | RunResults
                    | CampaignList
                    | CampaignGet
                    | ReviewList
            )
    }
}

pub(crate) mod change;
pub(super) mod operation;
mod campaign;
mod process_dataset;
pub(super) mod sources;
pub(super) mod topic_range;
pub(super) mod source_import;

// Only a terminal page can grow. A fresh query with the same arguments
// must still return every observed row, including its revision, in place.
pub(crate) fn dataset_page_extended(previous: &Value, current: &Value, pagination: &Value) -> bool {
    let (Some(old), Some(new), Ok(page)) = (
        previous.get("items").and_then(Value::as_array),
        current.get("items").and_then(Value::as_array),
        super::datasets::mcp::Page::parse(pagination),
    ) else {
        return false;
    };
    if previous.get("next_offset") != Some(&Value::Null)
        || previous.as_object().is_none_or(|obj| obj.len() != 2)
        || current.as_object().is_none_or(|obj| obj.len() != 2)
        || new.len() > page.limit as usize
        || !new.starts_with(old)
    {
        return false;
    }
    match current.get("next_offset") {
        Some(Value::Null) => new.len() > old.len(),
        Some(next) => new.len() == page.limit as usize
            && next.as_i64() == Some(page.offset + page.limit),
        None => false,
    }
}

pub(crate) async fn read(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    op: LabRead,
    args: &Map<String, Value>,
) -> Result<Value, InferenceError> {
    let value = read_inner(tx, agent, op, args).await?;
    if operation::serialized(&value).len() > 1_000_000 {
        return Err(InferenceError::InvalidRequest(
            "Use summary_only or a smaller Lab page",
        ));
    }
    Ok(value)
}

async fn read_inner(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    op: LabRead,
    args: &Map<String, Value>,
) -> Result<Value, InferenceError> {
    let invalid = InferenceError::InvalidRequest("Invalid Lab arguments");
    if op == LabRead::InputPreview { return Box::pin(super::datasets::preview::read(tx,args)).await; }
    if op == LabRead::ProcessCampaignGet {
        return operation::campaign(tx, agent, args).await;
    }
    if op == LabRead::TopicPreview {
        return topic_range::preview(tx, args).await;
    }
    if op.requires_sources() {
        return sources::read(tx, op, args).await;
    }
    if op == LabRead::List && args.is_empty() {
        let items=REGISTRY.iter().map(|m|json!({"key":m["key"],"executor":m["executor"],"source_import":m["source_import"]})).collect::<Vec<_>>();
        return Ok(json!({"items":items,"source_access":LabRead::sources(tx,agent).await?}));
    }
    if op == LabRead::OperationGet {
        return operation::get(tx, agent, args).await;
    }
    if op == LabRead::RunCompare {
        return Box::pin(super::datasets::mcp::compare(tx, args)).await;
    }
    if args.len()
        != 1 + usize::from(op == LabRead::ReviewGet)
            + usize::from(op.paged())
            + usize::from(op.identifier().is_some())
        || op == LabRead::List
    {
        return Err(invalid);
    }
    let Some(key) = args.get("mechanism").and_then(Value::as_str) else {
        return Err(invalid);
    };
    let item = catalogue::mechanism(key).ok_or(invalid)?;
    if op == LabRead::Get {
        return Ok(item.clone());
    }
    if op != LabRead::Models {
        let id = op
            .identifier()
            .map(|field| {
                args.get(field)
                    .and_then(Value::as_str)
                    .and_then(|v| v.parse().ok())
                    .ok_or(InferenceError::InvalidRequest("Invalid Lab UUID"))
            })
            .transpose()?;
        let result = if op == LabRead::ReviewGet {
            Some(
                args.get("result_id")
                    .and_then(Value::as_str)
                    .and_then(|v| v.parse().ok())
                    .ok_or(InferenceError::InvalidRequest("Invalid Lab result"))?,
            )
        } else {
            None
        };
        return super::datasets::mcp::query(tx, key, op, id, args.get("pagination"), agent, result)
            .await;
    }
    let config = crate::app::llm::profile_selection::evaluation_models_in(tx)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let mut candidates = config["llms"]
        .as_array()
        .ok_or(InferenceError::Storage)?
        .clone();
    let hybrid = matches!(key, "topic_classification" | "memory_extraction");
    if hybrid || key == "dispatcher" {
        candidates.extend_from_slice(
            config["decision_llms"]
                .as_array()
                .ok_or(InferenceError::Storage)?,
        )
    }
    Ok(
        json!({"candidates":candidates,"judges":config["llms"],"default_lab_llm_id":config["lab_llm_id"],"hybrid_generation":hybrid}),
    )
}

#[test]
fn claude_lab_dataset_list_preserves_the_observed_prefix_and_page_boundary() {
    let paging = json!({"limit":10,"offset":20});
    let row = |id: i32| json!({"id":id,"revision":1,"configuration":{"prompt":"Original"}});
    let page = |size| json!({"items":(0..size).map(row).collect::<Vec<_>>(),"next_offset":null});
    let grew = |old: &Value, new: &Value| dataset_page_extended(old, new, &paging);
    assert!(grew(&page(0), &page(1)));
    assert!(grew(&page(2), &page(3)));
    assert!(!grew(&page(2), &page(1)));
    assert!(!grew(&page(10), &page(11)));

    let mut more = page(10);
    more["next_offset"] = json!(30);
    assert!(grew(&page(10), &more));
    assert!(grew(&page(9), &more));
    assert!(!grew(&more, &page(10)));
    more["next_offset"] = json!(10);
    assert!(!grew(&page(10), &more));
    let mut short = page(3);
    short["next_offset"] = json!(30);
    assert!(!grew(&page(2), &short));

    let mut changed = page(3);
    changed["items"][0]["configuration"]["prompt"] = json!("Edited");
    assert!(!grew(&page(2), &changed));
    let mut reordered = page(3);
    reordered["items"].as_array_mut().unwrap().swap(0, 1);
    assert!(!grew(&page(2), &reordered));
    let mut replaced = page(3);
    replaced["items"][1] = row(9);
    assert!(!grew(&page(2), &replaced));
    assert!(!grew(&json!({"items":[]}), &page(1)));
}
