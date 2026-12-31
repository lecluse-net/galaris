use super::*;
use crate::app::inference::{
    model_admission::specialist::{self, Specialty},
    rig::scripted::{Exchange, Reply, ScriptedRig},
};

async fn fixture(base_url: &str) -> (PgPool, i32, i32) {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (owner, _) = actor(&pool, None).await;
    let agent = insert_agent(&pool, owner).await;
    sqlx::query(
        "WITH provider AS (
            INSERT INTO llm_providers(name,base_url,provider_type,api_key,is_active)
            VALUES('Synthetic transcript',$1,'openai_compatible','synthetic-only',true) RETURNING id
         ), model AS (
            INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,
                             service_capabilities,input_text,input_audio,output_text)
            SELECT id,'synthetic-summary','synthetic-summary','Synthetic summary','chat',
                   jsonb_build_array('chat','transcription'),true,true,true
            FROM provider RETURNING id
         ), profile AS (
            INSERT INTO llm_profiles(code,label,created_at,updated_at,text_standard_llm_id,transcription_llm_id)
            SELECT 'synthetic-summary','Synthetic summary',now(),now(),id,id FROM model RETURNING id
         )
         UPDATE agents SET profile_id=profile.id FROM profile WHERE agents.id=$2",
    )
    .bind(base_url)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    (pool, owner, agent)
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_transcript_summaries_keep_usage_but_no_private_text() {
    let provider = ScriptedRig::start(
        "synthetic-summary",
        vec![
            Exchange::new(
                |body| body["messages"].to_string().contains("private-segment"),
                Reply::Text(&["private-notes"]),
            ),
            Exchange::new(
                |body| body["messages"].to_string().contains("private-notes"),
                Reply::Text(&["private-summary"]),
            ),
            Exchange::new(
                |body| body["messages"].to_string().contains("private-retry"),
                Reply::Failed(&["private-partial"]),
            ),
        ],
    )
    .await;
    let (pool, owner, agent) = fixture(&provider.base_url).await;

    for (stage, prompt, expected) in [
        (Specialty::AudioSegment, "private-segment", Some("private-notes")),
        (Specialty::AudioFinal, "private-notes", Some("private-summary")),
        (Specialty::AudioSegment, "private-retry", None),
    ] {
        let mut tx = pool.begin().await.unwrap();
        let model = specialist::select_in(&mut tx, None, agent, Some(owner), stage, None)
            .await
            .unwrap();
        let result = model.summarize_transcript(
            tx, pool.clone(), owner, agent, stage, "synthetic-recording",
            prompt.into(), CancellationToken::new(),
        ).await;
        if let Some(text) = expected {
            assert_eq!(result.unwrap(), text);
        } else {
            assert!(result.is_err());
        }
    }
    provider.finish().await.unwrap();
    let rows: Vec<(String, String, i64, i64, bool, bool)> = sqlx::query_as(
        "SELECT purpose,status,input_tokens::bigint,output_tokens::bigint,
                to_jsonb(c)::text LIKE '%private-%',
                EXISTS(SELECT FROM llm_provider_permits WHERE call_id=c.id)
         FROM llm_calls c WHERE agent_id=$1 ORDER BY started_at",
    )
    .bind(agent)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows, vec![
        ("audio.segment_summary".into(), "completed".into(), 7, 3, false, false),
        ("audio.final_synthesis".into(), "completed".into(), 7, 3, false, false),
        ("audio.segment_summary".into(), "failed".into(), 8, 2, false, false),
    ]);
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_transcription_releases_permits_on_cancellation_and_lost_replies() {
    use crate::app::{inference::media::Analysis, inference::contracts::InferenceError};
    use std::sync::Arc;

    let (pool, owner, agent) = fixture("http://127.0.0.1:12345/v1").await;
    let sends = Arc::new(AtomicUsize::new(0));
    let kind = Specialty::Transcription;
    let proof = hex::encode(Sha256::digest(b"synthetic recording"));
    for (cancel, expected, status, reason) in [
        (true, InferenceError::Cancelled, "cancelled", "cancelled"),
        (false, InferenceError::Provider("Lost reply"), "failed", "submission_unknown"),
    ] {
        let mut tx = pool.begin().await.unwrap();
        let model = specialist::select_in(&mut tx, None, agent, Some(owner), kind, None)
            .await
            .unwrap();
        let call = Analysis::admit(&mut tx, owner, agent, kind, &model, &proof, None)
            .await
            .unwrap();
        let id = call.id();
        let shutdown = CancellationToken::new();
        if cancel {
            shutdown.cancel();
        }
        let seen = sends.clone();
        let result = call.dispatch(tx, pool.clone(), shutdown, move || async move {
            seen.fetch_add(1, SeqCst);
            Err::<((), Option<f64>), _>(InferenceError::Provider("Lost reply"))
        }).await;
        assert_eq!(result, Err(expected));
        assert_eq!(sends.load(SeqCst), usize::from(!cancel));
        let row: (String, String, bool) = sqlx::query_as(
            "SELECT status,finish_reason,EXISTS(SELECT FROM llm_provider_permits WHERE call_id=$1)
             FROM llm_calls WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(row, (status.to_owned(), reason.to_owned(), false));
    }
}
