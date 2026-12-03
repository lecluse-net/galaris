//! Verify and apply a full Atlas pass only after the required columns are filled.
//! Ownership of phase proofs, the advisory lock, the durable contraction intent
//! and the final run verdict stays with the upgrade coordinator.

use std::cell::Cell;

use galaris_database::{Connection, Row, Settings, query};

use crate::atlas_sync::{Applied, AtlasSync};
use crate::atlas_target::TargetRequest;
use crate::postgres::{self, RequiredColumn};
use crate::upgrade_preflight::{self, Request};
use crate::{APPLICATION_NAME, CANONICAL_SQL};

#[derive(PartialEq, Eq)]
struct Fingerprints {
    public: String,
    target: String,
}

/// An in-process observation, not a durable authorization for contraction.
/// The request borrow prevents applying it to a different database on replay.
pub(crate) struct Admission<'a> {
    request: &'a Request,
    observed: Fingerprints,
    required_columns: Vec<RequiredColumn>,
}

pub(crate) struct Contracted {
    pub(crate) schema_changed: bool,
    pub(crate) public_fingerprint: String,
}

fn require_target(expected: &str, observed: Option<&str>) -> Result<(), String> {
    if observed != Some(expected) {
        return Err("prepared DbAdmin contraction no longer matches the canonical target".into());
    }
    Ok(())
}

fn require_expanded(expected: &str, observed: &str) -> Result<(), String> {
    if expected != observed {
        return Err("prepared DbAdmin contraction no longer matches the expanded public schema".into());
    }
    Ok(())
}

fn require_filled(columns: &[RequiredColumn], contains_null: &[bool]) -> Result<(), String> {
    if columns.len() != contains_null.len() {
        return Err("incomplete required-column proof for DbAdmin contraction".into());
    }
    if let Some((column, _)) = columns.iter().zip(contains_null).find(|(_, missing)| **missing) {
        return Err(format!("cannot contract while public.{}.{} contains NULL values", column.table, column.column));
    }
    Ok(())
}

async fn check_filled(database: &Settings, columns: &[RequiredColumn]) -> Result<(), String> {
    require_filled(columns, &postgres::check_columns(database, columns).await?)
}

/// The caller remains responsible for proving the complete release data graph
/// and all prior action receipts, under the monitored advisory lock.
pub(crate) async fn admit<'a>(
    request: &'a Request, expanded_fingerprint: &str, target_fingerprint: &str,
) -> Result<Admission<'a>, String> {
    request.validate()?;
    let comparison = upgrade_preflight::compare(request).await?;
    require_target(target_fingerprint, comparison.raw["fingerprint"].as_str())?;
    require_expanded(expanded_fingerprint, &comparison.source_fingerprint)?;
    check_filled(&request.database, &comparison.required_columns).await?;
    Ok(Admission {
        request,
        observed: Fingerprints { public: comparison.source_fingerprint, target: target_fingerprint.to_owned() },
        required_columns: comparison.required_columns,
    })
}

async fn read_supported_state(database: &Settings) -> Result<Fingerprints, String> {
    let unsupported = postgres::unsupported_objects(database).await?;
    if !unsupported.is_empty() {
        return Err(format!("DbAdmin contraction refused unsupported public objects: {}", unsupported.join(", ")));
    }
    let mut connection = database.connect_read_only(APPLICATION_NAME).await?;
    let diagnostic = |stage, error| format!("{stage}: {}", database.diagnostic(&error));
    let mut transaction = connection.begin().await
        .map_err(|error| diagnostic("begin DbAdmin contraction schema verification", error))?;
    let result = async {
        // Atlas creates its comparison target even on a dry run. Verify that
        // its target setup cannot install missing extensions in public there.
        if !crate::fresh_schema::public_extensions_ready(&mut transaction, database).await? {
            return Err("DbAdmin contraction requires the already installed public vector and pg_trgm extensions".into());
        }
        // Match TargetRequest's fingerprint representation exactly. The live
        // hash is over catalog evidence; the target hash is over compiled DDL.
        query("SET LOCAL search_path TO public").execute(&mut *transaction).await
            .map_err(|error| diagnostic("configure DbAdmin contraction schema verification", error))?;
        let public = postgres::read_schema_catalog(&mut transaction, "public", database).await?;
        let hashes = query(
            "SELECT pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to($1, 'UTF8')), 'hex') AS public_hash,
                    pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to($2, 'UTF8')), 'hex') AS target_hash",
        ).bind(public).bind(CANONICAL_SQL).fetch_one(&mut *transaction).await
            .map_err(|error| diagnostic("fingerprint DbAdmin contraction schema", error))?;
        let decode = |error| diagnostic("decode DbAdmin contraction fingerprints", error);
        Ok::<_, String>(Fingerprints {
            public: hashes.try_get("public_hash").map_err(decode)?,
            target: hashes.try_get("target_hash").map_err(decode)?,
        })
    }.await;
    match (result, transaction.rollback().await) {
        (result, Ok(())) => result,
        (Ok(_), Err(error)) => Err(diagnostic("close DbAdmin contraction schema verification", error)),
        (Err(primary), Err(error)) => Err(format!("{primary}\n{}",
            diagnostic("close DbAdmin contraction schema verification", error))),
    }
}

fn full_pass(request: &Request, schema: String, dry_run: bool) -> AtlasSync {
    AtlasSync {
        target: TargetRequest {
            database: request.database.clone(), schema, target_sql: None,
            statement_timeout_ms: request.command_timeout_ms, nullable_columns: Vec::new(),
        },
        timeout_ms: request.command_timeout_ms,
        dry_run,
        expansion_config: None,
    }
}

async fn full_atlas(request: &Request, active_target: &Cell<Option<String>>, dry_run: bool) -> Result<Applied, String> {
    let schema = upgrade_preflight::comparison_namespace(&request.database).await?;
    active_target.set(Some(schema.clone()));
    let result = full_pass(request, schema, dry_run).run().await;
    if result.is_ok() {
        active_target.set(None);
    }
    // Keep Atlas's primary error/cleanup evidence and the exact namespace for
    // the outer cleanup path on failure or cancellation.
    result
}

fn require_no_delta(changed: bool) -> Result<(), String> {
    if changed {
        return Err("Atlas final DbAdmin contraction verification found remaining changes".into());
    }
    Ok(())
}

fn confirm_final(before: &Fingerprints, after: Fingerprints) -> Result<String, String> {
    require_target(&before.target, Some(&after.target))?;
    if before.public != after.public {
        return Err("public schema changed during DbAdmin final contraction verification".into());
    }
    Ok(after.public)
}

/// No PUBLIC DDL. This may recover the acknowledgement of an already applied
/// contraction only when the caller has independently verified durable intent.
pub(crate) async fn verify_final(
    request: &Request, target_fingerprint: &str, active_target: &Cell<Option<String>>,
) -> Result<String, String> {
    request.validate()?;
    let before = read_supported_state(&request.database).await?;
    require_target(target_fingerprint, Some(&before.target))?;
    let report = full_atlas(request, active_target, true).await?;
    require_no_delta(report.changed)?;
    let after = read_supported_state(&request.database).await?;
    confirm_final(&before, after)
}

/// Distinguish a real schema upgrade from maintenance of the current data.
/// A dry-run comparison must not install a missing extension in public.
pub(crate) async fn already_current(
    request: &Request, source: &str, target: &str, active_target: &Cell<Option<String>>,
) -> Result<bool, String> {
    let database = &request.database;
    let mut connection = database.connect_read_only(APPLICATION_NAME).await?;
    if !crate::fresh_schema::public_extensions_ready(&mut connection, database).await? {
        return Ok(false);
    }
    let before = read_supported_state(database).await?;
    require_target(target, Some(&before.target))?;
    require_expanded(source, &before.public)?;
    let report = full_atlas(request, active_target, true).await?;
    confirm_final(&before, read_supported_state(database).await?)?;
    Ok(!report.changed)
}

/// Apply only after the coordinator has persisted the matching durable intent.
/// An Atlas failure is returned directly, never upgraded to a successful
/// contraction or followed by actions. A retry must reobserve the real state.
pub(crate) async fn apply(
    request: &Request, admission: &Admission<'_>, active_target: &Cell<Option<String>>,
) -> Result<Contracted, String> {
    if !std::ptr::eq(request, admission.request) {
        return Err("DbAdmin contraction admission belongs to a different request".into());
    }
    check_filled(&request.database, &admission.required_columns).await?;
    let current = read_supported_state(&request.database).await?;
    require_target(&admission.observed.target, Some(&current.target))?;
    require_expanded(&admission.observed.public, &current.public)?;
    // Atlas validates a full public-scope plan before starting its apply.
    let report = full_atlas(request, active_target, false).await?;
    let public_fingerprint = verify_final(request, &admission.observed.target, active_target).await?;
    Ok(Contracted { schema_changed: report.changed, public_fingerprint })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(table: &str, column: &str) -> RequiredColumn {
        RequiredColumn { table: table.into(), column: column.into() }
    }

    fn observation(public: &str, target: &str) -> Fingerprints {
        Fingerprints { public: public.into(), target: target.into() }
    }

    #[test]
    fn requires_positive_complete_checks_for_every_canonical_not_null_column() {
        let columns = [column("records", "destination"), column("other", "reference")];
        assert!(require_filled(&columns, &[false, false]).is_ok());
        assert!(require_filled(&[], &[]).is_ok());
        assert!(require_filled(&columns, &[false]).unwrap_err().contains("incomplete"));
        assert!(require_filled(&columns, &[false, false, false]).unwrap_err().contains("incomplete"));
        assert!(require_filled(&columns, &[false, true]).unwrap_err().contains("public.other.reference"));
    }

    #[test]
    fn canonical_and_public_fingerprints_are_bound_to_separate_observations() {
        assert!(require_target("canonical-ddl", Some("canonical-ddl")).is_ok());
        assert!(require_target("canonical-ddl", None).is_err());
        assert!(require_target("canonical-ddl", Some("expanded-catalog")).is_err());
        assert!(require_expanded("expanded-catalog", "expanded-catalog").is_ok());
        assert!(require_expanded("expanded-catalog", "partial-catalog").is_err());
    }

    #[test]
    fn apply_and_final_planning_both_use_the_complete_canonical_target() {
        let request = Request {
            database: Settings::new("synthetic.invalid".into(), 5432, "synthetic".into(), "fixture".into(),
                                    "synthetic-fixture".into(), 10_000, 5_000),
            lock_timeout_ms: 5_000,
            command_timeout_ms: 9_000,
        };
        for dry_run in [false, true] {
            let atlas = full_pass(&request, "dbadmin_dev_00000000000000000000000000000000".into(), dry_run);
            assert_eq!(atlas.dry_run, dry_run);
            assert_eq!(atlas.timeout_ms, request.command_timeout_ms);
            assert!(atlas.expansion_config.is_none());
            assert!(atlas.target.nullable_columns.is_empty());
            assert!(atlas.target.target_sql.is_none());
        }
    }

    #[test]
    fn final_verification_refuses_remaining_atlas_work_and_drift_during_observation() {
        let before = observation("contracted-catalog", "canonical-ddl");
        assert!(require_no_delta(false).is_ok());
        assert!(require_no_delta(true).is_err());
        assert_eq!(confirm_final(&before, observation("contracted-catalog", "canonical-ddl")).unwrap(),
                   "contracted-catalog");
        assert!(confirm_final(&before, observation("drifting-catalog", "canonical-ddl")).is_err());
        assert!(confirm_final(&before, observation("contracted-catalog", "different-ddl")).is_err());
    }
}
