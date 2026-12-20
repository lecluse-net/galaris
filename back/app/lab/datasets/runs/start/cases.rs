//! Freeze the versioned examples, not just their identifiers. Each pass
//! visits the same corpus in creation order, including its original references.
use crate::{
    app::lab::datasets::{case_edit, cases::Case, create::invalid, preview},
    core::http::ApiError,
};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

#[cfg(test)]
mod fixtures;
#[cfg(test)]
pub(super) use fixtures::seed_mechanism;

pub(super) async fn snapshots(
    db: &mut PgConnection,
    mechanism: &str,
    dataset_id: Uuid,
    parameters: &Value,
    configuration: &Value,
    repetitions: i32,
) -> Result<Vec<Value>, ApiError> {
    if !(1..=20).contains(&repetitions) {
        return Err(invalid());
    }
    let cases = sqlx::query_as::<_, Case>(
        "SELECT * FROM public.lab_evaluation_cases
         WHERE dataset_id=$1 AND deleted_at IS NULL AND enabled AND readiness='ready'
         ORDER BY created_at FOR SHARE",
    )
    .bind(dataset_id)
    .fetch_all(&mut *db)
    .await?;
    if cases.is_empty() {
        return Ok(Vec::new());
    }
    // Dispatcher context accepts messages only. The agent and its profile
    // are dataset parameters, hence identical across all cases and passes.
    let agent = match (mechanism, &parameters["agent_id"]) {
        ("dispatcher", value) if !value.is_null() => {
            Some(super::integer(value, "agent_id").map_err(|_| invalid())?)
        }
        _ => None,
    };
    // Both high-tier settings come from the same locked profile, even
    // when the judge model was overridden. Reuse its resolved effort.
    let effort = match mechanism {
        "dispatcher" | "memory_extraction" | "topic_classification" => {
            super::configuration::reasoning_effort(db, mechanism, agent).await?
        }
        _ => configuration["judge_reasoning_effort"].as_str().map(str::to_owned),
    };
    let count = cases.len();
    let mut snapshots = Vec::with_capacity(count * repetitions as usize);
    for case in cases {
        let mut snapshot = serde_json::to_value(case).map_err(|_| ApiError::internal())?;
        resolve(mechanism, parameters, configuration, &mut snapshot)?;
        snapshot["reasoning_effort"] = json!(effort);
        snapshot["repetition"] = json!(1);
        snapshots.push(snapshot);
    }
    for repetition in 2..=repetitions {
        for index in 0..count {
            let mut snapshot = snapshots[index].clone();
            snapshot["repetition"] = json!(repetition);
            snapshots.push(snapshot);
        }
    }
    Ok(snapshots)
}

fn resolve(
    mechanism: &str,
    parameters: &Value,
    configuration: &Value,
    snapshot: &mut Value,
) -> Result<(), ApiError> {
    resolve_input(mechanism, parameters, configuration, snapshot)?;
    // At launch only these two mechanisms revalidate historical answers.
    // Other references must stay exactly as they were captured.
    if matches!(mechanism, "topic_classification" | "goal_tracking") {
        let expected = snapshot["expected_output"].take();
        snapshot["expected_output"] = case_edit::validate_output(mechanism, expected)?;
    }
    Ok(())
}

pub(in crate::app::lab) fn resolve_input(
    mechanism: &str,
    parameters: &Value,
    configuration: &Value,
    snapshot: &mut Value,
) -> Result<(), ApiError> {
    let (input, native) = preview::inputs(mechanism, parameters.clone(), &snapshot["input_data"])
        .map_err(|_| invalid())?;
    if let Some(kind) = mechanism.strip_suffix("_executor") {
        let (tree, markdown) = preview::executor::render(
            kind,
            &native,
            configuration["prompt_suffix"]
                .as_str()
                .ok_or_else(invalid)?,
            configuration["conversation_action_policy"]
                .as_str()
                .ok_or_else(invalid)?,
        )
        .map_err(|_| invalid())?;
        snapshot["prompts"] = json!({"system_tree":tree,"system_markdown":markdown});
    }
    snapshot["input_data"] = input;
    snapshot["resolved_input"] = native;
    Ok(())
}

#[test]
fn launch_normalizes_legacy_goal_decisions_and_rejects_empty_topic_titles() {
    let mut goal = json!({
        "input_data":{"variable_value":{"status":"done"}},
        "expected_output":{"action":"PAUSE","reason":"legacy decision"}
    });
    resolve("goal_tracking", &json!({}), &json!({}), &mut goal).unwrap();
    assert_eq!(goal["expected_output"], json!({"action":"CONTINUE"}));
    assert_eq!(goal["resolved_input"]["cycle_result"]["result"], "");
    let mut topic = json!({
        "input_data":{"variable_value":["Hello"]},
        "expected_output":{"topics":["   "]}
    });
    assert!(resolve("topic_classification", &json!({}), &json!({}), &mut topic).is_err());
    topic["expected_output"] = json!({"topics":["  Garden  "]});
    resolve("topic_classification", &json!({}), &json!({}), &mut topic).unwrap();
    assert_eq!(topic["expected_output"], json!({"topics":["Garden"]}));
}

#[cfg(test)]
pub(super) async fn seed(db: &mut PgConnection, dataset: Uuid) -> Result<[Uuid; 2], sqlx::Error> {
    let ids = [Uuid::new_v4(), Uuid::new_v4()];
    sqlx::query(
        "INSERT INTO public.lab_evaluation_cases
            (id,dataset_id,name,created_at,input_data,expected_output,categories,revision)
         VALUES ($2,$1,'First',now()-interval '1 minute',$4,$6,'[\"nominal\"]',2),
                ($3,$1,'Second',now(),$5,$6,'[\"ambiguity\"]',1)",
    )
    .bind(dataset)
    .bind(ids[0])
    .bind(ids[1])
    .bind(json!({"variable_value":"First request"}))
    .bind(json!({"variable_value":"Second request","context":{"messages":[{"text":"Earlier request"}]}}))
    .bind(json!({"route":"EXEC","effort":"standard","language":"en","reasoning":"Synthetic example"}))
    .execute(&mut *db).await?;
    sqlx::query(
        "INSERT INTO public.lab_evaluation_cases(id,dataset_id,name,readiness,enabled,deleted_at)
         VALUES (gen_random_uuid(),$1,'Draft','draft',true,NULL),
                (gen_random_uuid(),$1,'Disabled','ready',false,NULL),
                (gen_random_uuid(),$1,'Retired','ready',true,now())",
    )
    .bind(dataset)
    .execute(db)
    .await?;
    Ok(ids)
}
