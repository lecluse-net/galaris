use super::*;
use crate::app::file_share::managed;
use tokio::io::AsyncReadExt;
pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    provider: i32,
    profile: i32,
) -> Result<i32, sqlx::Error> {
    let model:i32=sqlx::query_scalar("INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,input_audio,output_text,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'synthetic-asr','Synthetic ASR','transcription',true,true,1,1) RETURNING id")
        .bind(provider).bind(format!("speech-{}",Uuid::new_v4().simple())).fetch_one(pool).await?;
    sqlx::query("UPDATE llm_profiles SET transcription_llm_id=$2 WHERE id=$1")
        .bind(profile)
        .bind(model)
        .execute(pool)
        .await?;
    let root = crate::core::storage::configured_file_root().unwrap();
    let source = Uuid::new_v4();
    let sample = tokio::process::Command::new("/usr/bin/ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=250:duration=2",
            "-ar",
            "16000",
            "-ac",
            "1",
            "-f",
            "wav",
            "pipe:1",
        ])
        .output()
        .await?;
    assert!(sample.status.success());
    let mut tx = pool.begin().await?;
    let uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: source,
            agent_id: agent,
            name: "sample.wav",
            media_type: "audio/wav",
            content: sample.stdout,
        },
    )
    .await
    .unwrap();
    tx.commit().await?;
    let call = |destination: &str| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"audio_transcribe","arguments":{"file":uri,"destination":destination,"minutes":0.01,"language":"en"}}),
        )
    };
    assert_eq!(
        response(call(&uri), StatusCode::OK).await["result"]["isError"],
        true
    );
    let mut output = None;
    for _ in 0..2 {
        let reply = response(call("file://"), StatusCode::OK).await;
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let message = reply["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap();
        let id = managed::file_id(message.split_whitespace().last().unwrap()).unwrap();
        assert_eq!(*output.get_or_insert(id), id);
    }
    let id = output.unwrap();
    let mut tx = pool.begin().await?;
    let mut stored = managed::open_owned(&mut tx, &root, agent, id)
        .await
        .unwrap();
    let mut text = String::new();
    stored.file.read_to_string(&mut text).await?;
    assert_eq!(text, "Synthetic speech.");
    assert_eq!(stored.name, "sample.txt");
    let (item,result):(Uuid,String)=sqlx::query_as("SELECT id,metadata->>'result' FROM memory_items WHERE owner_agent_id=$1
      AND managed_source_kind='media_analysis' AND metadata->>'operation'='audio_transcribe' AND metadata->'sources' ? $2")
      .bind(agent).bind(&uri).fetch_one(&mut *tx).await?;
    let segments: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(segments[0]["end_seconds"], 0.6);
    assert_eq!(segments[0]["transcript"], text);
    sqlx::query("DELETE FROM memory_automation_jobs WHERE payload->>'item_id'=$1")
        .bind(item.to_string())
        .execute(&mut *tx)
        .await?;
    for sql in [
        "DELETE FROM memory_sources WHERE item_id=$1",
        "DELETE FROM memory_revisions WHERE item_id=$1",
        "DELETE FROM memory_items WHERE id=$1",
    ] {
        sqlx::query(sql).bind(item).execute(&mut *tx).await?;
    }
    sqlx::query("DELETE FROM file_operation_memos WHERE agent_id=$1 AND result->>'uri'=$2")
        .bind(agent)
        .bind(format!("file://{id}"))
        .execute(&mut *tx)
        .await?;
    for sql in [
        "DELETE FROM file_aliases WHERE file_id=ANY($1)",
        "DELETE FROM file_owners WHERE file_id=ANY($1)",
        "DELETE FROM files WHERE id=ANY($1)",
    ] {
        sqlx::query(sql)
            .bind(vec![source, id])
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM llm_calls WHERE llm_id=$1")
        .bind(model)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(model)
}
