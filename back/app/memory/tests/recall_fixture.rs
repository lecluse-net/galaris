use axum::{Json, Router, response::IntoResponse, routing::post};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use uuid::Uuid;

pub(crate) async fn server()
-> std::io::Result<(String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>)> {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", socket.local_addr()?);
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let app=Router::new().route("/v1/embeddings",post(move |Json(body):Json<Value>| {
        let calls=calls.clone();
        async move {
            if body["input"] == json!(["Which specimen?"]) || body["input"] == json!(["Describe the specimen."]) {
                calls.fetch_add(1,Ordering::SeqCst);
                return Json(json!({"data":[{"index":0,"embedding":[1.,0.]}],"model":"recall-vector","usage":{"prompt_tokens":2,"total_tokens":2}}));
            }
            assert_eq!(body["input"],json!(["botanical specimen","mineral sample"]));
            calls.fetch_add(1,Ordering::SeqCst);
            Json(json!({"data":[{"index":1,"embedding":[0.,1.]},{"index":0,"embedding":[1.,0.]}],"model":"recall-vector","usage":{"prompt_tokens":4,"total_tokens":4}}))
        }
    })).route("/v1/chat/completions",post(|Json(body):Json<Value>|async move {
        let messages=body["messages"].as_array().unwrap();
        let last=messages.last().unwrap();
        let user = messages.iter().find(|msg| msg["role"]=="user").unwrap();
        let system: String = messages.iter().filter(|msg| msg["role"] == "system")
            .map(|msg| match &msg["content"] {
                Value::String(text) => text.clone(),
                Value::Array(parts) => parts.iter().map(|part| part["text"].as_str().unwrap()).collect(),
                _ => panic!("Expected a system message with text"),
            }).collect();
        let chat = matches!(user["content"].as_str(), Some("Which specimen?" | "Describe the specimen."));
        assert_eq!(system.matches("Long-term memory").count(), usize::from(chat));
        if chat {
            assert!(system.contains("memory://") && system.contains("Quartzpetal"));
            if user["content"] == "Describe the specimen." {
                return crate::app::inference::worker::tests::stream_answer("recall-chat","Found a flower").into_response();
            }
        }
        if last["role"]=="tool" {
            let replies:Vec<_>=body["messages"].as_array().unwrap().iter().filter(|m|m["role"]=="tool").collect();
            assert_eq!(replies.len(),4);
            for (reply,id) in replies.iter().zip(["search","schemes","other","repeated"]) {
                assert_eq!(reply["tool_call_id"],id);
                let text=reply["content"].as_str().unwrap();
                assert!(!text.contains("memory_query"));
                let page:Value=serde_json::from_str(text).unwrap();
                match id {
                    "schemes"=>assert!(page["schemes"].is_array()),
                    "other"=>assert_eq!(page["query"],"mineral sample"),
                    _=>{
                        assert_eq!(page["retrieval_mode"],"hybrid");
                        assert_eq!(page["hits"][0]["excerpt"],"Quartzpetal");
                    }
                }
            }
            return crate::app::inference::worker::tests::stream_answer(body["model"].as_str().unwrap(),"Found a flower").into_response();
        }
        let args=json!({"uri":"memory://","mode":"semantic","query":"botanical specimen"});
        let calls:Vec<_>=[
            ("search","file_search",args),
            ("schemes","file_schemes",json!({})),
            ("other","file_search",json!({"uri":"memory://","mode":"semantic","query":"mineral sample"})),
            ("repeated","file_search",json!({"uri":"memory://","mode":"semantic","query":"botanical  specimen","max_results":1})),
        ].into_iter().enumerate().map(|(index,(id,name,args))|
            json!({"index":index,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}})
        ).collect();
        let proposal=json!({"id":"recall","object":"chat.completion.chunk","created":1,"model":"recall-chat",
            "choices":[{"index":0,"delta":{"role":"assistant","tool_calls":calls},"finish_reason":null}]});
        let end=json!({"id":"recall","object":"chat.completion.chunk","created":1,"model":"recall-chat",
            "choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
            "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
        ([("content-type","text/event-stream")],format!("data: {proposal}\n\ndata: {end}\n\ndata: [DONE]\n\n")).into_response()
    }));
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });

    Ok((endpoint, count, server))
}

pub(crate) async fn seed(
    tx: &mut Transaction<'_, Postgres>,
    provider: i32,
    model: i32,
    agent: i32,
) -> Result<(Option<String>, Uuid), Box<dyn std::error::Error>> {
    let tag = Uuid::new_v4().simple().to_string();
    let profile:i32=sqlx::query_scalar("WITH vector AS(INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'recall-vector','Synthetic vector','embedding','[\"embedding\"]',1,0) RETURNING id)
        INSERT INTO llm_profiles(code,label,created_at,updated_at,vector_llm_id,text_standard_llm_id)
        SELECT $3,'Synthetic recall',now(),now(),id,$4 FROM vector RETURNING id")
        .bind(provider).bind(format!("vector-{tag}")).bind(format!("recall-{tag}")).bind(model).fetch_one(&mut **tx).await?;
    let previous: Option<String> =
        sqlx::query_scalar("SELECT value FROM params WHERE name='llm_profile_id'")
            .fetch_optional(&mut **tx)
            .await?
            .flatten();
    sqlx::query("INSERT INTO params(name,value) VALUES('llm_profile_id',$1) ON CONFLICT(name) DO UPDATE SET value=$1")
        .bind(profile.to_string()).execute(&mut **tx).await?;
    sqlx::query("WITH assigned AS (UPDATE agents SET profile_id=$1 WHERE id=$2 RETURNING user_id),
        access AS (INSERT INTO roles(code) VALUES($3) RETURNING id),
        perms AS (INSERT INTO role_privileges(role_id,privilege_id)
        SELECT access.id,p.id FROM access,privileges p WHERE p.code IN ('MEMORY_ACCESS','LLM_API_ACCESS'))
        INSERT INTO assignments(user_id,role_id,is_default) SELECT user_id,id,true FROM assigned,access")
        .bind(profile).bind(agent).bind(format!("recall-{tag}")).execute(&mut **tx).await?;
    sqlx::query("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='file_sharing'")
        .bind(agent).execute(&mut **tx).await?;
    let item = crate::app::memory::seed_indexed_text(tx, agent).await?;

    Ok((previous, item))
}
