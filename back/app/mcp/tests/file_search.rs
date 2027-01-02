use super::*;
#[path = "file_search/media.rs"]
mod media;
use crate::app::file_share::managed;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub(crate) async fn exercise(
    pool: &PgPool,
    agent: i32,
    role: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let file = Uuid::new_v4();
    let root = crate::core::storage::configured_file_root().unwrap();
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code IN ('LLM_API_ACCESS','FILE_ACCESS') ON CONFLICT DO NOTHING")
        .bind(role).execute(&mut *tx).await?;
    let uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: file,
            agent_id: agent,
            name: "terms.txt",
            media_type: "text/plain",
            content: format!(
                "{}\nQUARTZ cancellation deadline is 47 days.",
                "Synthetic background. ".repeat(440)
            )
            .into_bytes(),
        },
    )
    .await
    .unwrap();
    let document = Uuid::new_v4();
    let attachment = Uuid::new_v4();
    let link = format!("document://{document}/attachments/{attachment}");
    let file_uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: attachment,
            agent_id: agent,
            name: "clause.txt",
            media_type: "text/plain",
            content: b"QUARTZ cancellation deadline is 47 days.".to_vec(),
        },
    )
    .await
    .unwrap();
    sqlx::query("DELETE FROM file_owners WHERE file_id=$1")
        .bind(attachment)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE file_aliases SET uri=$2 WHERE file_id=$1")
        .bind(attachment)
        .bind(&link)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES($1,'document')")
        .bind(document)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO documents(id,share_id,share_kind,title,owner_user_id,provider_code,resource_id,content_hash,media_type,content,metadata)
        SELECT $1,$1,'document','Synthetic shared text',a.user_id,'native',$1::uuid::text,repeat('0',64),'text/html','',
        jsonb_build_object('document_attachments',jsonb_build_array(jsonb_build_object(
            'id',f.id,'name',f.name,'media_type',f.media_type,'size_bytes',f.size_bytes,'created_at',now())))
        FROM files f,agents a WHERE f.id=$2 AND a.id=$3")
        .bind(document).bind(attachment).bind(agent).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO document_attachments(id,document_id) VALUES($1,$2)")
        .bind(attachment)
        .bind(document)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO share_grants(id,share_id,agent_id,can_write) VALUES(gen_random_uuid(),$1,$2,false)")
        .bind(document).bind(agent).execute(&mut *tx).await?;
    let (code, profile): (String, i32) =
        sqlx::query_as("SELECT code,profile_id FROM agents WHERE id=$1")
            .bind(agent)
            .fetch_one(&mut *tx)
            .await?;
    let token = format!("synthetic-{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO agent_mcp_tokens(agent_id,token_encrypted,token_hash,enabled,hidden)
        VALUES ($1,'unused',$2,true,false)",
    )
    .bind(agent)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(&mut *tx)
    .await?;
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", socket.local_addr()?);
    let provider:i32=sqlx::query_scalar("INSERT INTO llm_providers(name,provider_type,base_url,api_key,max_concurrent_calls,is_active)
        VALUES($1,'openai_compatible',$2,'synthetic-key',1,true) RETURNING id").bind(format!("vectors-{file}")).bind(endpoint).fetch_one(&mut *tx).await?;
    sqlx::query("WITH vector AS(INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'synthetic-vector','Synthetic vector','embedding','[\"embedding\"]',2000,0) RETURNING id)
        UPDATE llm_profiles SET vector_llm_id=(SELECT id FROM vector) WHERE id=$3")
        .bind(provider).bind(format!("vector-{file}")).bind(profile).execute(&mut *tx).await?;
    let old: Option<String> = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM params WHERE name='llm_profile_id'",
    )
    .fetch_optional(&mut *tx)
    .await?
    .flatten();
    sqlx::query("INSERT INTO params(name,value) VALUES('llm_profile_id',$1) ON CONFLICT(name) DO UPDATE SET value=$1")
        .bind(profile.to_string()).execute(&mut *tx).await?;
    tx.commit().await?;
    let count = Arc::new(AtomicUsize::new(0));
    let requests = count.clone();
    let source = pool.clone();
    let provider=axum::Router::new().route("/v1/embeddings",axum::routing::post(move|axum::Json(body):axum::Json<Value>|{
        let calls=requests.clone();
        let connection=source.clone();
        async move{
            let texts=body["input"].as_array().unwrap();
            match calls.fetch_add(1,Ordering::SeqCst){
                0=>assert!(texts.len()>2),
                1=>assert_eq!(texts.len(),1),
                2=>{
                    let mut tx=connection.begin().await.unwrap();
                    let root=crate::core::storage::configured_file_root().unwrap();
                    let alias=format!("agent-file://{agent}/{file}");
                    let retired=crate::core::storage::retire_file_reference(&mut tx,&root,&alias,None).await.unwrap();
                    assert_eq!(retired,[file]);
                    tx.commit().await.unwrap();
                }
                3=>assert_eq!(texts.len(),2),
                4=>{
                    assert_eq!(texts.len(),1);
                    sqlx::query("DELETE FROM share_grants WHERE share_id=$1").bind(document).execute(&connection).await.unwrap();
                }
                5 | 6 => {
                    assert_eq!(texts, &vec![json!("botanical specimen")]);
                    if calls.load(Ordering::SeqCst) == 7 {
                        sqlx::query("DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id=(
                            SELECT id FROM privileges WHERE code='MEMORY_ACCESS')")
                            .bind(role).execute(&connection).await.unwrap();
                    }
                }
                _=>panic!("file permissions were revoked"),
            }
            let data:Vec<_>=texts.iter().enumerate().map(|(i,t)|{
                let hit=i==0 || t.as_str().unwrap().contains("47 days");
                json!({"index":i,"embedding":if hit{[1.,0.]}else{[-1.,0.]}})
            }).collect();
            axum::Json(json!({"data":data,"model":"synthetic-vector","usage":{"prompt_tokens":8,"total_tokens":8}}))
        }
    }));
    let remote = tokio::spawn(async move { axum::serve(socket, provider).await.unwrap() });
    let (client, base, server) = listener(pool.clone(), None).await;
    let url = format!("{base}/{code}");
    for (n, query) in [
        "termination clause",
        "revocation notice",
        "late response",
        "after removal",
    ]
    .into_iter()
    .enumerate()
    {
        let result = response(
            legacy(
                &client,
                &url,
                &token,
                "tools/call",
                json!({"name":"file_search","arguments":{
                    "uri":uri,"mode":"semantic","query":query,"max_results":1,"refresh":n==2
                }}),
            ),
            StatusCode::OK,
        )
        .await;
        if n < 2 {
            let data: Value = serde_json::from_str(
                result["result"]["content"][0]["text"]
                    .as_str()
                    .expect(&result.to_string()),
            )?;
            assert_eq!(data["retrieval_mode"], "hybrid", "{data}");
            assert!(
                data["hits"][0]["passages"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("47 days")
            );
        } else {
            assert_eq!(result["result"]["isError"], true, "{result}");
            assert!(!result.to_string().contains("47 days"));
        }
    }
    assert_eq!(count.load(Ordering::SeqCst), 3);
    let paid: (i64, i64, f64) = sqlx::query_as(
        "SELECT count(*),sum(total_tokens)::bigint,sum(cost)::float8 FROM llm_calls
        WHERE agent_id=$1 AND purpose='profile.embedding' AND status='completed'",
    )
    .bind(agent)
    .fetch_one(pool)
    .await?;
    assert_eq!(paid, (3, 24, 0.048));
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM file_derivatives WHERE file_id=$1)"
        )
        .bind(file)
        .fetch_one(pool)
        .await?,
        "late embeddings must not resurrect a retired file"
    );
    let analyze = json!({"uri":link,"question":"What is the deadline?","model_slot":"document","max_calls":3,"revision":null});
    let mut tx = pool.begin().await?;
    assert!(
        crate::app::mcp::execution_port::analysis_read::analyze::snapshot(&mut tx, agent, &analyze)
            .await
            .is_ok()
    );
    tx.commit().await?;
    // A live Document grant also authorizes file:// without independent ownership.
    // The second semantic call revokes that grant before returning its vectors.
    for (source, mode, query, allowed) in [
        (&file_uri, "text", "QUARTZ", true),
        (&link, "semantic", "termination clause", true),
        (&link, "semantic", "termination clause", false),
        (&file_uri, "semantic", "termination clause", false),
        (&link, "semantic", "termination clause", false),
    ] {
        let result = response(
            legacy(
                &client,
                &url,
                &token,
                "tools/call",
                json!({"name":"file_search","arguments":{
                    "uri":source,"mode":mode,"query":query,"max_results":1
                }}),
            ),
            StatusCode::OK,
        )
        .await;
        if allowed {
            assert_eq!(result["result"]["isError"], false, "{result}");
            assert!(result.to_string().contains("47 days"), "{result}");
        } else {
            assert_eq!(result["result"]["isError"], true, "{result}");
            assert!(!result.to_string().contains("47 days"));
        }
    }
    assert_eq!(count.load(Ordering::SeqCst), 5);
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='MEMORY_ACCESS' ON CONFLICT DO NOTHING")
        .bind(role).execute(pool).await?;
    let item = crate::app::memory::seed_indexed_text(&mut *pool.acquire().await?,agent).await?;
    for (mode, expected_calls) in [("text",5),("semantic",6),("semantic",7),("semantic",7)] {
        let result = response(legacy(&client,&url,&token,"tools/call",
            json!({"name":"file_search","arguments":{"uri":"memory://","mode":mode,
                    "query":"botanical specimen"}})),StatusCode::OK).await;
        assert_eq!(count.load(Ordering::SeqCst),expected_calls,"{result}");
        if expected_calls==7 {
            assert_eq!(result["result"]["isError"],true,"{result}");
            assert!(!result.to_string().contains("Quartzpetal"));
            continue;
        }
        let page:Value=serde_json::from_str(result["result"]["content"][0]["text"].as_str().unwrap())?;
        if mode=="text" {
            assert_eq!(page["hits"],json!([]));
        } else {
            assert_eq!(page["retrieval_mode"],"hybrid","{page}");
            assert_eq!(page["hits"][0]["resource"]["uri"],format!("memory://{item}"));
            assert_eq!(page["hits"][0]["excerpt"],"Quartzpetal");
        }
    }
    let mut tx = pool.begin().await?;
    assert!(
        crate::app::mcp::execution_port::analysis_read::analyze::snapshot(&mut tx, agent, &analyze)
            .await
            .is_err()
    );
    tx.commit().await?;
    sqlx::query("UPDATE params SET value=$1 WHERE name='llm_profile_id'")
        .bind(old)
        .execute(pool)
        .await?;
    remote.abort();
    crate::app::llm::fixture_catalog::with_catalog_slot(pool,"openrouter",async{
        media::exercise(pool,&client,&url,&token,agent,profile).await.unwrap();
    }).await;
    server.abort();
    Ok(())
}
