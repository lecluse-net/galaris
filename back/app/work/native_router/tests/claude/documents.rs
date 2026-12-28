//! The model can correct a refusal that happened before any write. The
//! accepted turn is audited independently of the final natural language reply.
use super::*;
use axum::{extract::Request, middleware::Next, response::Response};
use std::sync::Mutex;

const TITLE: &str = "Synthetic shell report";
const BODY: &str = "<p>The synthetic shell is striped.</p>";

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_official_claude_corrects_document_collection_before_a_single_creation() {
    crate::core::tls::install_default();
    run_forced_claude_work("standard", Journey::Documents).await;
}

// Interrupt the SDK's next inference at the loopback gateway, after the tool
// has committed but before the provider can see the creation receipt.
pub(super) fn gateway(slot: Arc<Mutex<String>>) -> Router<AppState> {
    embedded_anthropic::routes().layer(axum::middleware::from_fn_with_state(slot, intercept))
}

async fn intercept(
    State(slot): State<Arc<Mutex<String>>>,
    request: Request,
    next: Next,
) -> Response {
    let mut state: Value = serde_json::from_str(&slot.lock().unwrap()).unwrap();
    if request.uri().path().ends_with("/messages")
        && state["interrupt"] == true
        && state["step"] == 2
    {
        let body = axum::body::to_bytes(request.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let request: Value = serde_json::from_slice(&body).unwrap();
        state["reference"] = json!(tool_result(&request, 1));
        *slot.lock().unwrap() = state.to_string();
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"type":"error","error":{
                "type":"invalid_request_error","message":"Synthetic interruption after creation"
            }})),
        )
            .into_response();
    }
    next.run(request).await
}

fn tool_result(request: &Value, turn: u64) -> &str {
    let last = request["messages"].as_array().unwrap().last().unwrap();
    let reply = last["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|block| block["type"] == "tool_result")
        .unwrap();
    assert_eq!(reply["tool_use_id"], format!("toolu_cmd_{turn}"));
    assert_eq!(reply["is_error"].as_bool().unwrap_or(false), turn == 0);
    reply["content"]
        .as_str()
        .or_else(|| reply["content"][0]["text"].as_str())
        .unwrap()
}

fn creation_uri(content: &str) -> Value {
    let receipt: Value = serde_json::from_str(content).expect("File creation receipt");
    assert_eq!(receipt["state"], "created");
    assert_eq!(receipt["revision"], 1);
    receipt["uri"].clone()
}

pub(super) async fn serve(
    State(slot): State<Arc<Mutex<String>>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers.get("x-api-key").unwrap(), SECRET);
    assert_eq!(request["model"], MODEL);
    assert_eq!(request["stream"], true);
    let mut state: Value = serde_json::from_str(&slot.lock().unwrap()).unwrap();
    let step = state["step"].as_u64().unwrap();
    let args = |path: &str| json!({"path":path,"name":TITLE,"content":BODY,"encoding":"utf-8"});
    let (name, input) = if step == 0 {
        (
            "file_create",
            args(&format!("document://folders/{}/", Uuid::new_v4())),
        )
    } else {
        let content = tool_result(&request, step - 1);
        match step {
            1 => {
                state["correction"] = json!(content);
                ("file_create", args("document://"))
            }
            2 => {
                state["uri"] = creation_uri(content);
                ("", json!({}))
            }
            _ => panic!("Unexpected replay after a document was created"),
        }
    };
    state["step"] = json!(step + 1);
    *slot.lock().unwrap() = state.to_string();
    let response = tool_response(&request, step, name, input).into_response();
    if step != 1 || state["interrupt"] == true {
        return response;
    }
    // Let the official SDK see a complete tool block well before the final
    // usage and stop events arrive. An early callback would find no receipt.
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, 64 * 1024).await.unwrap();
    let split = std::str::from_utf8(&bytes).unwrap().find("event: message_delta").unwrap();
    let stream = async_stream::stream! {
        yield Ok::<_, std::convert::Infallible>(bytes.slice(..split));
        tokio::time::sleep(Duration::from_millis(750)).await;
        yield Ok::<_, std::convert::Infallible>(bytes.slice(split..));
    };
    Response::from_parts(parts, axum::body::Body::from_stream(stream))
}

pub(super) async fn journey(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    token: &str,
    slot: Arc<Mutex<String>>,
    key: &Encryption,
) {
    let account: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='file_sharing' RETURNING id",
    )
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    let approvals = base.replace("/work", "/services/action-authorizations");
    for (ask, interrupt) in [(true, false), (false, false), (true, true), (false, true)] {
        sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
          VALUES($1,'file_create',true,$2) ON CONFLICT(connection_id,capability_kind,function_name) DO UPDATE SET state=EXCLUDED.state")
            .bind(account).bind(if ask {"ask"} else {"enabled"}).execute(pool).await.unwrap();
        *slot.lock().unwrap() = json!({"step":0,"interrupt":interrupt}).to_string();
        let work = launch(
            client,
            base,
            agent,
            token,
            "Create the synthetic report as a private document.",
        )
        .await;
        let mut approval = None;
        let mut preview = None;
        let state = || serde_json::from_str::<Value>(&slot.lock().unwrap()).unwrap();
        let docs = || async {
            sqlx::query_as::<_,(Uuid,String,String)>("SELECT d.id,d.title,d.content FROM documents d
                JOIN document_revisions r ON r.document_id=d.id WHERE r.work_id=$1 AND d.owner_agent_id=$2")
                .bind(work).bind(agent).fetch_all(pool).await.unwrap()
        };
        let terminal = tokio::time::timeout(Duration::from_secs(40), async {
            loop {
                let full = response(
                    client.get(format!("{base}/{work}/full")).bearer_auth(token),
                    StatusCode::OK,
                )
                .await;
                if matches!(full["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                    let expected = if interrupt { "ERROR" } else { "SUCCESS" };
                    assert_eq!(full["status"], expected, "state={} {full}", state());
                    break full;
                }
                let list = response(
                    client
                        .get(format!("{approvals}?agent_id={agent}&status=pending"))
                        .bearer_auth(token),
                    StatusCode::OK,
                )
                .await;
                if let Some(id) = list["items"][0]["id"].as_str() {
                    assert!(ask && approval.is_none());
                    assert_eq!(
                        state()["step"],
                        2,
                        "The invalid path must never require approval"
                    );
                    assert!(docs().await.is_empty());
                    let detail = response(
                        client.get(format!("{approvals}/{id}")).bearer_auth(token),
                        StatusCode::OK,
                    )
                    .await;
                    assert_eq!(detail["can_answer"], true);
                    preview = Some(detail["preview"].as_str().unwrap().to_string());
                    let answer = response(
                        client
                            .post(format!("{approvals}/{id}/answer"))
                            .bearer_auth(token)
                            .header(CONTENT_TYPE, "application/json")
                            .body(json!({"approved":true,"remember":false}).to_string()),
                        StatusCode::OK,
                    )
                    .await;
                    assert_eq!(answer["accepted"], true);
                    approval = Some(id.to_owned());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("Document not settled, state={}", state()));
        assert_eq!(state()["step"], if interrupt { 2 } else { 3 });
        assert_eq!(approval.is_some(), ask);
        let revisions = docs().await;
        assert_eq!(revisions.len(), 1);
        assert_eq!(revisions[0].1, TITLE);
        assert_eq!(revisions[0].2, BODY);
        let uri = if interrupt {
            // The interruption precedes expansion of the SDK's private reference.
            let mut tx = pool.begin().await.unwrap();
            let (attempt, run, proof): (Uuid, Uuid, Value) = sqlx::query_as(
                "SELECT id, (data#>>'{native_text,claim,run_id}')::uuid, data->'native_tools'
                 FROM work_attempts WHERE work_id=$1 AND data ? 'native_tools'",
            ).bind(work).fetch_one(&mut *tx).await.unwrap();
            let receipts = crate::app::work::execution::checkpoint::open_tools(
                &mut tx, work, attempt, run, &proof, key,
            ).await.unwrap();
            let receipt = receipts.last().unwrap();
            assert_eq!(state()["reference"], crate::app::mcp::native::console::work::result_reference(key, receipt));
            creation_uri(&receipt.model_text(None))
        } else {
            state()["uri"].clone()
        };
        assert_eq!(uri, format!("document://{}", revisions[0].0));
        if interrupt {
            let revision = terminal["revision"].as_i64().unwrap();
            response(
                client
                    .post(format!("{base}/{work}/retry"))
                    .bearer_auth(token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(json!({"expected_revision":revision}).to_string()),
                StatusCode::CONFLICT,
            )
            .await;
            let unchanged = response(
                client.get(format!("{base}/{work}/full")).bearer_auth(token),
                StatusCode::OK,
            )
            .await;
            assert_eq!(unchanged["revision"], revision);
            assert_eq!(unchanged["status"], "ERROR");
            assert_eq!(docs().await, revisions);
        }
        let effects: Value = sqlx::query_scalar(
            "SELECT data#>'{native_tools,effects}' FROM work_attempts
            WHERE work_id=$1 AND data ? 'native_tools'",
        )
        .bind(work)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(effects.as_array().unwrap().len(), 2);
        assert_eq!(effects[0]["rejected"], true);
        assert_eq!(effects[0]["request_id"], Value::Null);
        assert_eq!(effects[1]["rejected"], false);
        assert_eq!(effects[1]["request_id"], json!(approval));
        let calls: Vec<String> = sqlx::query_scalar(
            "SELECT tool_calls#>>'{0,status}' FROM llm_calls WHERE work_id=$1
           AND tool_calls#>>'{0,name}'='file_create' ORDER BY started_at",
        )
        .bind(work)
        .fetch_all(pool)
        .await
        .unwrap();
        assert_eq!(calls, ["rejected", "completed"]);
        assert!(
            state()["correction"]
                .as_str()
                .unwrap()
                .contains("document://"),
            "{}",
            state()
        );
        if let Some(preview) = preview {
            assert!(
                preview.contains("document://") && preview.contains(TITLE),
                "{preview}"
            );
        }
    }
}
