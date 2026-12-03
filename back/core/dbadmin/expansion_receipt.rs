//! Proof of the exact source-preserving expansion that admitted an action batch.
//! The same run closes only after the sealed contraction and final Atlas check.

use galaris_database::{Row, Settings, query, query_scalar};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::APPLICATION_NAME;
use crate::postgres::RequiredColumn;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExpansionReceipt {
    pub(crate) public_fingerprint: String,
    pub(crate) after_expand: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) after_dataset: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) data_completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) contraction: Option<ContractionReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) verify_expansion: Option<Vec<RequiredColumn>>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContractionReceipt {
    pub(crate) before_expand: Vec<String>,
    pub(crate) after_contract: Vec<String>,
    pub(crate) intent: bool,
    pub(crate) final_fingerprint: Option<String>,
}

pub(crate) async fn fingerprint(
    database: &Settings, preparation: &impl Serialize,
) -> Result<String, String> {
    let evidence = serde_json::to_string(preparation)
        .map_err(|_| "encode prepared DbAdmin upgrade evidence")?;
    let mut connection = database.connect_read_only(APPLICATION_NAME).await?;
    query_scalar(
        "SELECT pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to($1, 'UTF8')), 'hex')",
    )
        .bind(evidence)
        .fetch_one(&mut connection).await
        .map_err(|error| format!("fingerprint DbAdmin expansion preparation: {}", database.diagnostic(&error)))
}

pub(crate) async fn read(
    database: &Settings, preparation: &str, target: &str,
) -> Result<Option<ExpansionReceipt>, String> {
    let mut connection = database.connect_read_only(APPLICATION_NAME).await?;
    let exists: bool = query_scalar("SELECT pg_catalog.to_regclass('public.dbadmin_runs') IS NOT NULL")
        .fetch_one(&mut connection).await
        .map_err(|error| format!("inspect DbAdmin expansion journal: {}", database.diagnostic(&error)))?;
    if !exists {
        return Ok(None);
    }
    let row = query(
        "SELECT (receipt.summary -> 'prepared_expansion_v1')::text AS payload,
                EXISTS (SELECT 1 FROM public.dbadmin_runs later WHERE later.created_at > receipt.created_at)
                  AS superseded, receipt.verdict
         FROM public.dbadmin_runs receipt WHERE receipt.id = substring($1::text, 1, 32)::uuid
           AND receipt.scope_fingerprint = $1 AND receipt.target_fingerprint = $2
           AND receipt.verdict IN ('staged','converged')
           AND receipt.summary ? 'prepared_expansion_v1'",
    )
        .bind(preparation).bind(target)
        .fetch_optional(&mut connection).await
        .map_err(|error| format!("read DbAdmin expansion receipt: {}", database.diagnostic(&error)))?;
    let Some(row) = row else { return Ok(None) };
    let invalid = |_| "invalid durable DbAdmin expansion receipt".to_owned();
    if row.try_get::<bool, _>("superseded").map_err(invalid)? {
        return Err("prepared DbAdmin expansion receipt was superseded by another run".into());
    }
    let payload: String = row.try_get("payload").map_err(invalid)?;
    let decoded: ExpansionReceipt = serde_json::from_str(&payload).map_err(|_| "invalid durable DbAdmin expansion receipt")?;
    let verdict: &str = row.try_get("verdict").map_err(invalid)?;
    if (verdict == "converged") != decoded.contraction.as_ref().is_some_and(|proof| proof.final_fingerprint.is_some())
        || (decoded.verify_expansion.is_some() && (decoded.data_completed || decoded.contraction.is_none()))
        || decoded.contraction.as_ref().is_some_and(|proof| {
            (proof.intent && !decoded.data_completed) || (!proof.intent && proof.final_fingerprint.is_some())
        })
    {
        return Err("invalid durable DbAdmin contraction receipt".into());
    }
    Ok(Some(decoded))
}

pub(crate) async fn complete_verification(
    database: &Settings, preparation: &str, target: &str, expected: &ExpansionReceipt,
) -> Result<(), String> {
    let evidence = serde_json::to_string(expected).map_err(|_| "encode native DbAdmin Atlas verification")?;
    let mut conn = database.connect_for_write(APPLICATION_NAME).await?;
    let count = query(
        "UPDATE public.dbadmin_runs r
         SET summary=summary #- '{prepared_expansion_v1,verify_expansion}'
         WHERE r.id=substring($1::text,1,32)::uuid AND r.scope_fingerprint=$1 AND r.target_fingerprint=$2
           AND r.verdict='staged' AND (r.summary->'prepared_expansion_v1') ? 'verify_expansion'
           AND r.summary->'prepared_expansion_v1'=$3::text::jsonb
           AND NOT EXISTS(SELECT 1 FROM public.dbadmin_runs later WHERE later.created_at>r.created_at)",
    ).bind(preparation).bind(target).bind(evidence).execute(&mut conn).await
        .map_err(|error| format!("persist native DbAdmin Atlas verification: {}", database.diagnostic(&error)))?
        .rows_affected();
    if count != 1 { return Err("native DbAdmin Atlas verification no longer belongs to the active expansion".into()); }
    Ok(())
}

pub(crate) async fn record(
    database: &Settings, preparation: &str, target: &str, receipt: &ExpansionReceipt,
    required_columns: &[String],
) -> Result<(), String> {
    let summary = json!({
        "verdict": "staged", "issues": 0, "fatal_issues": 0, "actions": 0,
        "required_columns_remaining": required_columns, "prepared_expansion_v1": receipt,
    });
    let mut connection = database.connect_for_write(APPLICATION_NAME).await?;
    // The full digest is also stored and checked. A collision in the UUID
    // prefix fails, rather than inheriting another expansion's authority.
    let _: String = query_scalar(
        "INSERT INTO public.dbadmin_runs
           (id, mode, verdict, scope_fingerprint, target_fingerprint, started_at, finished_at, summary)
         VALUES (substring($1::text, 1, 32)::uuid, 'production', 'staged', $1, $2, now(), now(), $3::text::jsonb)
         RETURNING id::text",
    )
        .bind(preparation).bind(target).bind(summary.to_string())
        .fetch_one(&mut connection).await
        .map_err(|error| format!("persist DbAdmin expansion receipt: {}", database.diagnostic(&error)))?;
    Ok(())
}

pub(crate) async fn complete_data(database: &Settings, preparation: &str, target: &str) -> Result<(), String> {
    let mut connection = database.connect_for_write(APPLICATION_NAME).await?;
    let count = query(
        "UPDATE public.dbadmin_runs receipt
         SET summary = jsonb_set(summary, '{prepared_expansion_v1,data_completed}', 'true'::jsonb)
         WHERE receipt.id = substring($1::text, 1, 32)::uuid
           AND receipt.scope_fingerprint = $1 AND receipt.target_fingerprint = $2 AND receipt.verdict = 'staged'
           AND receipt.summary ? 'prepared_expansion_v1'
           AND NOT ((receipt.summary->'prepared_expansion_v1') ? 'verify_expansion')
           AND NOT EXISTS (SELECT 1 FROM public.dbadmin_runs later WHERE later.created_at > receipt.created_at)",
    )
        .bind(preparation).bind(target)
        .execute(&mut connection).await
        .map_err(|error| format!("persist DbAdmin prepared data receipt: {}", database.diagnostic(&error)))?
        .rows_affected();
    if count != 1 {
        return Err("prepared DbAdmin data receipt no longer belongs to the active expansion".into());
    }
    Ok(())
}

/// Publish only a legal transition of the original sealed proof. Declaring
/// convergence also closes the same run, never inserts a second receipt.
pub(crate) async fn advance_contraction(
    database: &Settings, anchor: (&str, &str), expected: &ContractionReceipt, fingerprint: Option<&str>,
) -> Result<ContractionReceipt, String> {
    let mut next = expected.clone();
    if expected.final_fingerprint.is_some() || expected.intent != fingerprint.is_some() {
        return Err("invalid prepared DbAdmin contraction transition".into());
    }
    if let Some(value) = fingerprint {
        next.final_fingerprint = Some(value.to_owned());
    } else {
        next.intent = true;
    }
    let old = serde_json::to_string(expected).map_err(|_| "encode existing DbAdmin contraction evidence")?;
    let new = serde_json::to_string(&next).map_err(|_| "encode next DbAdmin contraction evidence")?;
    let mut connection = database.connect_for_write(APPLICATION_NAME).await?;
    let count = query(
        "UPDATE public.dbadmin_runs receipt
         SET verdict=CASE WHEN $5 THEN 'converged' ELSE receipt.verdict END,
             finished_at=CASE WHEN $5 THEN now() ELSE receipt.finished_at END,
             summary=jsonb_set(
                CASE WHEN $5 THEN summary || '{\"verdict\":\"converged\",\"required_columns_remaining\":[]}'::jsonb
                     ELSE summary END,
                '{prepared_expansion_v1,contraction}',$4::text::jsonb)
         WHERE receipt.id=substring($1::text,1,32)::uuid
           AND receipt.scope_fingerprint=$1 AND receipt.target_fingerprint=$2 AND receipt.verdict='staged'
           AND receipt.summary#>'{prepared_expansion_v1,data_completed}'='true'::jsonb
           AND receipt.summary#>'{prepared_expansion_v1,contraction}'=$3::text::jsonb
           AND NOT EXISTS(SELECT 1 FROM public.dbadmin_runs later WHERE later.created_at>receipt.created_at)",
    ).bind(anchor.0).bind(anchor.1).bind(old).bind(new).bind(fingerprint.is_some())
        .execute(&mut connection).await
        .map_err(|error| format!("persist DbAdmin contraction receipt: {}", database.diagnostic(&error)))?
        .rows_affected();
    if count != 1 {
        return Err("prepared DbAdmin contraction receipt no longer belongs to the active expansion".into());
    }
    Ok(next)
}
