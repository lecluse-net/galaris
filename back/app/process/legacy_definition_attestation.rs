//! Attest evidence from a locked former Document-owned definition without moving it.

use std::io::{BufRead, Write};

use galaris_database::{Connection, Settings, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_document::process_migration::export_legacy_process_source;
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
    definition_id: i32,
}

async fn attest(
    Request {
        database,
        definition_id,
    }: Request,
) -> Result<String, String> {
    let mut connection = database
        .connect_for_write("galaris-legacy-process-attestation")
        .await?;
    let mut tx = connection
        .begin()
        .await
        .map_err(|error| sql_diagnostic(&database, "begin legacy Process attestation", &error))?;
    let result = async {
        // A bare Document UUID never authorizes this migration reader. Prove
        // the connection to the nominated Process and reject moved sources.
        let document_id: String = query_scalar("SELECT document_id::text FROM public.process_definitions
            WHERE id = $1 AND code IS NOT NULL AND document_id IS NOT NULL AND bpmn_xml IS NULL FOR UPDATE")
            .bind(definition_id).fetch_optional(&mut *tx).await
            .map_err(|error| sql_diagnostic(&database, "lock legacy Process source binding", &error))?
            .ok_or("Process definition has no legacy BPMN source binding")?;
        let snapshot = export_legacy_process_source(&mut tx, &database, &document_id).await?;
        Ok(snapshot.proof_sha256)
    }.await;
    // Nothing is authorized to persist here. Release the proof's locks before
    // returning, without claiming that the source has been validated or moved.
    match (result, tx.rollback().await) {
        (result, Ok(())) => result,
        (Ok(_), Err(error)) => Err(sql_diagnostic(
            &database,
            "release legacy Process attestation",
            &error,
        )),
        (Err(cause), Err(error)) => Err(format!(
            "{cause}\n{}",
            sql_diagnostic(&database, "release legacy Process attestation", &error)
        )),
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid legacy Process attestation request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start legacy Process attestation")?;
    let proof = runtime.block_on(attest(request))?;
    send(output, json!({"proof_sha256": proof})).map_err(str::to_owned)
}
