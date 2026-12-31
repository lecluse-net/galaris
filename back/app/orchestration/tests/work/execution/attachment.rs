use super::*;
use crate::app::mcp::native::{Context, ToolReceipt};
use crate::app::orchestration::work::execution::checkpoint::{self, Kind};

pub(crate) async fn exercise_attachment(
    pool: &PgPool,
    key: &Encryption,
    agent: i32,
    requester: i32,
    uri: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let _sources = crate::app::mcp::native::install_test_documentation(
        agent,
        crate::app::documentation::Snapshots::fixture(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("app/mcp/tests/fixtures/documentation"),
            false,
        ),
    );
    let mut tx = pool.begin().await?;
    let (model,code):(i32,String)=sqlx::query_as("SELECT m.id,m.code FROM agents a
        JOIN llm_profiles p ON p.id=a.profile_id JOIN llms m ON m.id=p.text_standard_llm_id WHERE a.id=$1")
        .bind(agent).fetch_one(&mut *tx).await?;
    let (claim, lease_token) = seed_attempt(
        &mut tx,
        WorkDriver::Internal,
        model,
        &code,
        requester,
        agent,
    )
    .await?;
    let store = InferenceStore::new(pool.clone());
    let request = InferenceRequest {
        run_id: claim.run_id,
        llm_id: model,
        origin: claim.origin(),
        prompt: format!("Read observed attachment [{uri}]"),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "agent.exec".into(),
        deadline_seconds: None,
    };
    let inference = Uuid::new_v4();
    submit_in(&store, &mut tx, inference, &request, &claim, lease_token).await?;
    tx.commit().await?;
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let mut tx = pool.begin().await.unwrap();
            let snapshot = store.read_in(&mut tx, inference).await.unwrap();
            tx.commit().await.unwrap();
            if snapshot.status.is_terminal() {
                assert_eq!(
                    snapshot.status,
                    InferenceState::Completed,
                    "{:?}",
                    snapshot.attempts
                );
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    })
    .await?;
    let mut tx = pool.begin().await?;
    let proof: Value =
        sqlx::query_scalar("SELECT data->'native_tools' FROM work_attempts WHERE id=$1")
            .bind(claim.attempt_id)
            .fetch_one(&mut *tx)
            .await?;
    let proof = checkpoint::read(
        &mut tx,
        claim.work_id,
        claim.attempt_id,
        Kind::Tools,
        &proof,
    )
    .await?;
    let (_, _, _, reads): (Uuid, Uuid, Uuid, Vec<ToolReceipt>) =
        serde_json::from_str(&key.decrypt(proof["record"].as_str().unwrap())?)?;
    assert_eq!(reads.len(), 2);
    let ctx = Context::Work { claim, lease_token };
    for read in &reads {
        assert!(read.attachment.is_some());
        read.verify(&mut tx, &ctx, key).await?;
    }
    sqlx::query("UPDATE connection_params p SET param_value='changed' FROM connections c
        JOIN services s ON s.id=c.service_id WHERE c.agent_id=$1 AND c.id=p.connection_id AND s.code=$2 AND p.param_name='user_id'")
        .bind(agent).bind(uri.split_once("://").unwrap().0).execute(&mut *tx).await?;
    for read in &reads {
        assert!(matches!(
            read.verify(&mut tx, &ctx, key).await,
            Err(InferenceError::Forbidden)
        ));
    }
    tx.rollback().await?;
    Ok(())
}
