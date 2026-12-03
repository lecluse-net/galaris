//! Durable native admission before any action can change the original schema.

use std::collections::BTreeSet;

use galaris_database::{Connection, Postgres, Settings, Transaction, query, query_scalar};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    APPLICATION_NAME,
    action_journal::{self, PendingPreview, ScheduledAction, Status},
    enum_upgrade::{self, Transition},
    expansion_receipt::ExpansionReceipt,
    native_action::{Catalogue, sql_diagnostic},
    postgres::{self, RequiredColumn},
    synchronize::OperationMode,
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Admission {
    pub(crate) checkpoint: String,
    pub(crate) nullable_columns: Vec<RequiredColumn>,
    pub(crate) enums: Vec<Transition>,
    pub(crate) expansion: ExpansionReceipt,
    next_before: usize,
    enums_done: bool,
}

impl Admission {
    pub(crate) fn new(
        nullable_columns: Vec<RequiredColumn>, enums: Vec<Transition>, expansion: ExpansionReceipt,
    ) -> Self {
        Self { checkpoint: String::new(), nullable_columns, enums, expansion, next_before: 0, enums_done: false }
    }

    fn before(&self) -> Result<&[String], String> {
        self.expansion.contraction.as_ref().map(|proof| proof.before_expand.as_slice())
            .ok_or("native DbAdmin admission has no sealed contraction".into())
    }

    fn validate(&self) -> Result<(), String> {
        if self.next_before > self.before()?.len()
            || (self.enums_done && self.next_before != self.before()?.len())
        {
            return Err("invalid native DbAdmin pre-expansion checkpoint".into());
        }
        Ok(())
    }
}

type Anchor<'a> = (&'a str, &'a str);

pub(crate) async fn read(database: &Settings, anchor: Anchor<'_>) -> Result<Option<Admission>, String> {
    let mut conn = database.connect_read_only(APPLICATION_NAME).await?;
    if !query_scalar::<_, bool>("SELECT pg_catalog.to_regclass('public.dbadmin_runs') IS NOT NULL")
        .fetch_one(&mut conn).await.map_err(|e| sql_diagnostic(database, "locate native DbAdmin admission", &e))?
    {
        return Ok(None);
    }
    // A regenerated preparation must not start another run over an admitted
    // source, including after its admission became an expansion receipt.
    let rows = query_scalar::<_, String>(
        "SELECT CASE WHEN r.summary ? 'native_admission_v1'
                 AND NOT (r.summary ? 'prepared_expansion_v1')
                 AND r.id=substring($1::text,1,32)::uuid AND r.scope_fingerprint=$1 AND r.target_fingerprint=$2
                 AND NOT EXISTS(SELECT 1 FROM public.dbadmin_runs later WHERE later.created_at>r.created_at)
                 THEN (r.summary->'native_admission_v1')::text ELSE '' END
         FROM public.dbadmin_runs r WHERE r.verdict='staged' AND
           (r.summary ? 'native_admission_v1' OR r.summary ? 'native_preparation_v1'
            OR (r.summary->'prepared_expansion_v1') ? 'contraction') LIMIT 2",
    ).bind(anchor.0).bind(anchor.1).fetch_all(&mut conn).await
        .map_err(|e| sql_diagnostic(database, "read native DbAdmin admission", &e))?;
    match rows.as_slice() {
        [] => Ok(None),
        [evidence] if !evidence.is_empty() => {
            let admission: Admission = serde_json::from_str(evidence)
                .map_err(|_| "invalid durable native DbAdmin admission")?;
            admission.validate()?;
            Ok(Some(admission))
        }
        _ => Err("another or superseded native DbAdmin admission owns the upgrade state".into()),
    }
}

pub(crate) async fn begin(
    database: &Settings, anchor: Anchor<'_>, source: &str, preparation: &Value,
    admission: &mut Admission, schedule: &[ScheduledAction], mode: OperationMode,
) -> Result<(), String> {
    let mut conn = database.connect_for_write(APPLICATION_NAME).await?;
    let mut tx = conn.begin().await.map_err(|e| sql_diagnostic(database, "begin native DbAdmin admission", &e))?;
    let work = async {
        if postgres::public_fingerprint_in(&mut tx, database).await? != source {
            return Err("public schema changed before native DbAdmin admission".into());
        }
        postgres::bootstrap_journal_in(&mut tx, database).await?;
        for entry in schedule.iter().filter(|entry| entry.triggered) {
            action_journal::write(&mut tx, database, &entry.action, Status::Deferred, None, true).await?;
        }
        admission.checkpoint = postgres::public_fingerprint_in(&mut tx, database).await?;
        let summary = json!({
            "verdict":"staged", "issues":0, "fatal_issues":0, "actions":0, "required_columns_remaining":[],
            "native_preparation_v1":preparation, "native_admission_v1":admission,
        });
        query("INSERT INTO public.dbadmin_runs
              (id,mode,verdict,scope_fingerprint,target_fingerprint,started_at,finished_at,summary)
              VALUES(substring($1::text,1,32)::uuid,$4,'staged',$1,$2,now(),now(),$3::text::jsonb)")
            .bind(anchor.0).bind(anchor.1).bind(summary.to_string()).bind(mode.as_str()).execute(&mut *tx).await
            .map_err(|e| sql_diagnostic(database, "persist native DbAdmin admission", &e))?;
        Ok(())
    }.await;
    finish_tx(tx, database, work).await
}

fn check_pending(admission: &Admission, pending: &[PendingPreview]) -> Result<(), String> {
    let before = admission.before()?;
    let contraction = admission.expansion.contraction.as_ref().unwrap();
    let mut still_open = BTreeSet::new();
    for row in pending {
        let key = row.key();
        let sealed = match row.phase() {
            "before_expand" => &before[admission.next_before..],
            "after_expand" => admission.expansion.after_expand.as_slice(),
            "after_dataset" => admission.expansion.after_dataset.as_deref().unwrap_or_default(),
            "after_contract" => contraction.after_contract.as_slice(),
            _ => &[],
        };
        if !row.compiled() || row.blocker().is_some() || !sealed.iter().any(|entry| entry == key) {
            return Err(format!("DbAdmin action {key:?} is outside the native admission"));
        }
        still_open.insert(key);
    }
    if before[admission.next_before..].iter().chain(&admission.expansion.after_expand)
        .chain(admission.expansion.after_dataset.as_deref().unwrap_or_default())
        .chain(&contraction.after_contract).any(|key| !still_open.contains(key.as_str()))
    {
        return Err("a sealed native DbAdmin obligation closed before its admitted phase".into());
    }
    Ok(())
}

/// Atlas determines every statement. SQLx applies the checked statements and
/// records the actual post-expansion fingerprint in the very same transaction.
pub(crate) async fn apply_expansion(
    database: &Settings, anchor: Anchor<'_>, admission: Admission, statements: &[String],
) -> Result<ExpansionReceipt, String> {
    if !admission.enums_done { return Err("native DbAdmin expansion still has unfinished pre-expansion work".into()); }
    let mut conn = database.connect_for_write(APPLICATION_NAME).await?;
    let mut tx = conn.begin().await.map_err(|e| sql_diagnostic(database, "begin native Atlas expansion", &e))?;
    let work = async {
        let expected = encoded(&admission)?;
        verify_checkpoint(&mut tx, database, &admission).await?;
        // Prepared queries also reject a second command in one SQL statement.
        // Keep position and SQLSTATE, never raw DDL or data values in errors.
        for (index, statement) in statements.iter().enumerate() {
            query(statement).persistent(false).execute(&mut *tx).await.map_err(|e| {
                sql_diagnostic(database, &format!("apply native Atlas expansion statement {}", index+1), &e)
            })?;
        }
        let mut receipt = admission.expansion;
        receipt.public_fingerprint = postgres::public_fingerprint_in(&mut tx, database).await?;
        let columns: Vec<_> = admission.nullable_columns.iter().map(|column| format!("{}.{}", column.table, column.column)).collect();
        receipt.verify_expansion = Some(admission.nullable_columns);
        let publication = json!({"prepared_expansion_v1": receipt, "required_columns_remaining": columns});
        let count = query("UPDATE public.dbadmin_runs r
             SET summary=(summary - 'native_admission_v1') || $4::text::jsonb
             WHERE r.id=substring($1::text,1,32)::uuid AND r.scope_fingerprint=$1 AND r.target_fingerprint=$2
               AND r.verdict='staged' AND r.summary->'native_admission_v1'=$3::text::jsonb
               AND NOT (r.summary ? 'prepared_expansion_v1')
               AND NOT EXISTS(SELECT 1 FROM public.dbadmin_runs later WHERE later.created_at>r.created_at)")
            .bind(anchor.0).bind(anchor.1).bind(expected).bind(publication.to_string())
            .execute(&mut *tx).await.map_err(|e| sql_diagnostic(database, "persist native Atlas expansion receipt", &e))?
            .rows_affected();
        if count != 1 { return Err("native Atlas expansion no longer belongs to its admission".into()); }
        Ok(receipt)
    }.await;
    finish_tx(tx, database, work).await
}

pub(crate) async fn finish_prefix(
    database: &Settings, anchor: Anchor<'_>, catalogue: &Catalogue, schedule: &[ScheduledAction],
    admission: &mut Admission, stage: &std::cell::Cell<&'static str>,
) -> Result<(), String> {
    admission.validate()?;
    let keys: Vec<_> = admission.before()?.iter().chain(&admission.expansion.after_expand)
        .chain(admission.expansion.after_dataset.as_deref().unwrap_or_default())
        .chain(&admission.expansion.contraction.as_ref().unwrap().after_contract)
        .collect();
    let declarations = keys.into_iter().map(|key| schedule.iter()
        .find(|entry| entry.native && &entry.action.key == key).map(|entry| &entry.action)
        .ok_or_else(|| format!("unknown native DbAdmin action {key:?} in admission")))
        .collect::<Result<Vec<_>, _>>()?;
    action_journal::verify_phase_receipts(database, &declarations).await?;
    check_pending(admission, &action_journal::preview_schedule(database, schedule).await?)?;
    let mut conn = database.connect_for_write(APPLICATION_NAME).await?;
    while let Some(key) = admission.before()?.get(admission.next_before).cloned() {
        stage.set("before_expand");
        let mut tx = conn.begin().await.map_err(|e| sql_diagnostic(database, "begin native DbAdmin pre-expansion action", &e))?;
        let work = async {
            let previous = encoded(admission)?;
            verify_checkpoint(&mut tx, database, admission).await?;
            let receipt = catalogue.execute_sealed_before_expand(database, &key, &mut tx).await?;
            let failure = if matches!(receipt.status, "applied" | "already_satisfied") {
                admission.next_before += 1;
                None
            } else {
                let reason = receipt.message.as_deref().unwrap_or("no successful action receipt");
                Some(format!("cannot expand after DbAdmin action {key:?} returned {}: {reason}", receipt.status))
            };
            if let Err(checkpoint) = persist(&mut tx, database, anchor, &previous, admission).await {
                return Err(match failure { Some(primary) => format!("{primary}\n{checkpoint}"), None => checkpoint });
            }
            Ok(failure)
        }.await;
        if let Some(failure) = finish_tx(tx, database, work).await? {
            return Err(failure);
        }
    }
    if !admission.enums_done {
        stage.set("prepare_enums");
        let mut tx = conn.begin().await.map_err(|e| sql_diagnostic(database, "begin native DbAdmin ENUM checkpoint", &e))?;
        let work = async {
            let previous = encoded(admission)?;
            verify_checkpoint(&mut tx, database, admission).await?;
            enum_upgrade::apply_embedded(&mut tx, database, &admission.enums).await?;
            admission.enums_done = true;
            persist(&mut tx, database, anchor, &previous, admission).await
        }.await;
        finish_tx(tx, database, work).await?;
    }
    Ok(())
}

fn encoded(admission: &Admission) -> Result<String, String> {
    serde_json::to_string(admission).map_err(|_| "encode native DbAdmin admission".into())
}

async fn verify_checkpoint(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, admission: &Admission,
) -> Result<(), String> {
    if postgres::public_fingerprint_in(tx, database).await? != admission.checkpoint {
        return Err("public schema no longer matches the native DbAdmin pre-expansion checkpoint".into());
    }
    Ok(())
}

async fn persist(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, anchor: Anchor<'_>, previous: &str, admission: &mut Admission,
) -> Result<(), String> {
    admission.checkpoint = postgres::public_fingerprint_in(tx, database).await?;
    let next = encoded(admission)?;
    let count = query("UPDATE public.dbadmin_runs r SET summary=jsonb_set(summary,'{native_admission_v1}',$4::text::jsonb)
          WHERE r.id=substring($1::text,1,32)::uuid AND r.scope_fingerprint=$1 AND r.target_fingerprint=$2
          AND r.verdict='staged' AND r.summary->'native_admission_v1'=$3::text::jsonb
          AND NOT (r.summary ? 'prepared_expansion_v1')
          AND NOT EXISTS(SELECT 1 FROM public.dbadmin_runs later WHERE later.created_at>r.created_at)")
        .bind(anchor.0).bind(anchor.1).bind(previous).bind(next)
        .execute(&mut **tx).await.map_err(|e| sql_diagnostic(database, "persist native DbAdmin checkpoint", &e))?
        .rows_affected();
    if count != 1 { return Err("native DbAdmin checkpoint no longer belongs to the active admission".into()); }
    Ok(())
}

async fn finish_tx<T>(
    tx: Transaction<'_, Postgres>, database: &Settings, result: Result<T, String>,
) -> Result<T, String> {
    match result {
        Ok(value) => tx.commit().await.map(|()| value)
            .map_err(|e| sql_diagnostic(database, "commit native DbAdmin checkpoint", &e)),
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", sql_diagnostic(database, "roll back native DbAdmin checkpoint", &error))),
        },
    }
}
