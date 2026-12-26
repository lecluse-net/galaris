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
        return json!({"type":"object","additionalProperties":false,"properties":{"campaign_id":{"type":"string","format":"uuid"},"page":{"type":"integer","minimum":1,"default":1},"page_size":{"type":"integer","default":50,"enum":[10,20,50,100,500]}},"required":["campaign_id"]});
    }
    if op == LabRead::OperationGet {
        return json!({"type":"object","additionalProperties":false,"properties":{"operation_id":{"type":"string","format":"uuid"},"offset":{"type":"integer","minimum":0,"default":0},"length":{"type":"integer","minimum":1,"maximum":100000,"default":50000}},"required":["operation_id"]});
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
        self.requires_sources() && self != Self::TopicPreview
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

mod observations;
pub(crate) use observations::authorize_observation;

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
fn lab_pagination_accepts_empty_options_and_rejects_ambiguous_values() {
    for op in LabRead::ALL.into_iter().filter(|op| op.paged()) {
        let schema = schema(op);
        assert!(schema["required"].as_array().unwrap().iter().any(|key| key == "pagination"));
        let page = &schema["properties"]["pagination"];
        assert_eq!(page["properties"]["limit"]["default"], 50);
        let validator = jsonschema::validator_for(page).unwrap();
        for input in [json!({}), json!({"limit":10}), json!(null), json!({"limit":-1}), json!({"offset":-1}), json!({"unknown":true})] {
            assert_eq!(validator.is_valid(&input), super::datasets::mcp::Page::parse(&input).is_ok());
        }
    }
}
