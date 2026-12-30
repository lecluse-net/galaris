//! One ready case per non-dispatcher benchmark for the HTTP and scheduler tests.
use crate::app::lab::catalogue::REGISTRY;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

pub(in crate::app::lab::datasets::runs::start) async fn seed_mechanism(
    db: &mut PgConnection,
    dataset: Uuid,
    mechanism: &str,
) -> Result<Uuid, sqlx::Error> {
    let request = "Summarize the garden schedule. The greenhouse opens at ten.";
    let mut output = REGISTRY
        .iter()
        .find(|m| m["key"] == mechanism)
        .expect("registered test mechanism")["output_example"]
        .clone();
    let mut context = json!({});
    let variable = match mechanism {
        "work_analysis" => json!({"selected_work":{"objective":request,"status":"SUCCESS"}}),
        "planner" => {
            output = json!({
                "brief":{"objective":request},
                "steps":[{"label":"Summarize opening hours","objective":"Report when the greenhouse opens."}]
            });
            json!(request)
        }
        "topic_classification" => {
            output = json!({"topics":[null]});
            json!(["Hello"])
        }
        "memory_extraction" => {
            context = json!({"topic":{"title":"Garden hours"}});
            json!(["Thanks for checking."])
        }
        "outcome_reflection" => {
            json!({"terminal_status":"SUCCESS","final_result":"Greenhouse hours checked."})
        }
        "goal_tracking" => {
            json!({"status":"SUCCESS","result":"<p>Greenhouse hours checked. Outdoor hours still pending.</p>"})
        }
        "work_executor" | "conversation_executor" | "voice_executor" => {
            output = json!({"action":"reply","response":"The greenhouse opens at ten.","tool_calls":[],"tool_results":[]});
            json!(request)
        }
        _ => panic!("unexpected test mechanism {mechanism}"),
    };
    sqlx::query_scalar(
        r#"INSERT INTO public.lab_evaluation_cases
              (id,dataset_id,name,input_data,expected_output,categories,readiness,enabled)
           VALUES(gen_random_uuid(),$1,'Garden schedule',$2,$3,'["nominal"]','ready',true)
           RETURNING id"#,
    )
    .bind(dataset)
    .bind(json!({"variable_value":variable,"context":context}))
    .bind(output)
    .fetch_one(db)
    .await
}
