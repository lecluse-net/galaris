//! Real Atlas qualification with a deliberately closed, synthetic catalogue.

use std::{cell::Cell, time::Duration};

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar, raw_sql};
use serde_json::json;

use crate::native_action::{ActionSpec, NativeAction, Trigger, sql_diagnostic};
use crate::synchronize::OperationMode;

use super::{ConnectionRequest, PreparedCatalogue, Request, resume_locked, run, run_locked, run_resume, run_selected, upgrade_preflight};

#[test]
fn operator_cannot_request_contraction_with_an_incomplete_release_or_phase_set() {
    let catalogue = super::Catalogue::default();
    let data = crate::native_data::Catalogue::default();
    let mut request = json!({
        "connection":{"database":{"host":"not-a-database.invalid","port":5432,"database":"synthetic",
            "user":"synthetic","password":"synthetic","statement_timeout_ms":1000,"lock_timeout_ms":1000},
            "lock_timeout_ms":1000,"command_timeout_ms":1000},
        "preparation":{"version":2,"source_fingerprint":"synthetic","target_fingerprint":"synthetic",
            "compiled_action_declarations":[],"legacy_actions":[]},
        "run_compiled_contraction":true,
    });
    let mut output = Vec::new();
    let call = |value: &serde_json::Value, output: &mut Vec<u8>| {
        run(&catalogue, &data, &mut format!("{value}\n").as_bytes(), output).unwrap_err()
    };
    let catalogue_for = |value: &serde_json::Value| {
        let selected = Cell::new(None);
        let error = run_selected(|scope| {
            selected.set(Some(scope));
            Err("catalogue selection probe".into())
        }, &mut format!("{value}\n").as_bytes(), &mut Vec::new()).unwrap_err();
        (selected.get(), error)
    };
    assert!(call(&request, &mut output).contains("requires all compiled pre-contraction phases"));
    let (selected, error) = catalogue_for(&request);
    assert_eq!(selected, None);
    assert!(error.contains("requires all compiled pre-contraction phases"));
    let mut partial = request.clone();
    partial["run_compiled_contraction"] = json!(false);
    assert_eq!(catalogue_for(&partial).0, Some(PreparedCatalogue::Hybrid));
    for key in ["run_compiled_after_expand", "run_compiled_data", "run_compiled_after_dataset"] {
        request[key] = json!(true);
    }
    assert!(call(&request, &mut output).contains("requires the complete release catalogue"));
    assert_eq!(catalogue_for(&request).0, Some(PreparedCatalogue::Standalone));
    let connection = format!("{}\n", request["connection"]);
    assert!(run_resume(&catalogue, &data, &mut connection.as_bytes(), &mut output)
        .unwrap_err().contains("requires the complete release catalogue"));
    assert!(crate::synchronize::run(&catalogue, &data, &mut connection.as_bytes(), &mut output)
        .unwrap_err().contains("requires the complete release catalogue"));
    assert!(output.is_empty());
}

#[derive(Clone, Copy)]
struct Phase(&'static str, &'static str);

impl Phase {
    fn marker(self) -> &'static str {
        if self.0 == "synthetic.before_wait" { "before_wait" } else { self.1 }
    }
}

impl NativeAction for Phase {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: self.0, phase: self.1, checksum: "synthetic-contraction-probe-v1",
            required: true, compatible_checksums: &[], requires_schema: &[],
            when_any: &[Trigger::TableRemoved("synthetic_native_upgrade_source")],
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, db: &Settings) -> Result<bool, String> {
        query_scalar("SELECT EXISTS(SELECT 1 FROM galaris_migration.probe_log WHERE phase=$1)")
            .bind(self.marker()).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "verify synthetic upgrade phase", &error))
    }

    async fn apply(&self, tx: &mut Transaction<'_, Postgres>, db: &Settings, _: bool) -> Result<(), String> {
        let statement = match self.1 {
            "before_expand" if self.marker() == "before_wait" => "INSERT INTO galaris_migration.probe_log
                SELECT $1, CASE WHEN EXISTS(SELECT 1 FROM galaris_migration.probe_early_fault)
                                THEN NULL ELSE payload END FROM galaris_migration.probe_log WHERE phase='before_expand'",
            "before_expand" => "INSERT INTO galaris_migration.probe_log SELECT $1,payload FROM public.synthetic_native_upgrade_source",
            "after_expand" => "INSERT INTO galaris_migration.probe_log SELECT $1,payload FROM galaris_migration.probe_log WHERE phase='before_expand'",
            "after_dataset" => "INSERT INTO galaris_migration.probe_log SELECT $1,payload FROM galaris_migration.probe_log WHERE phase='data'",
            "after_contract" => "INSERT INTO galaris_migration.probe_log
                SELECT $1, CASE WHEN EXISTS(SELECT 1 FROM galaris_migration.probe_fault)
                                     OR to_regclass('public.synthetic_native_upgrade_source') IS NOT NULL
                                THEN NULL ELSE payload END FROM galaris_migration.probe_log WHERE phase='after_dataset'",
            _ => panic!("unexpected fixture phase"),
        };
        query(statement).bind(self.marker()).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "write synthetic upgrade phase", &error))?;
        if self.marker() == "before_expand" {
            query("ALTER TABLE public.synthetic_native_upgrade_source ADD COLUMN prepared boolean NOT NULL DEFAULT true")
                .execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(db, "prepare synthetic source schema", &error))?;
        }
        Ok(())
    }
}

/// Environment deliberately names a disposable database. Do not run against
/// the development database, even when explicitly selecting ignored tests.
#[tokio::test]
#[ignore = "requires an empty dbadmin_contraction_probe PostgreSQL database and the real Atlas executable"]
async fn real_atlas_contraction_resumes_only_the_unfinished_phase() {
    let db = Settings::new(
        "127.0.0.1".into(), 5432, "dbadmin_contraction_probe".into(), "testuser".into(),
        std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password"),
        60_000, 10_000,
    );
    let mut session = db.connect_for_write("galaris-dbadmin-contraction-probe").await.unwrap();
    assert!(query_scalar::<_, bool>(
        "SELECT NOT EXISTS(SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
          WHERE n.nspname='public') AND to_regnamespace('galaris_migration') IS NULL",
    ).fetch_one(&mut session).await.unwrap(), "the test database must be empty");
    raw_sql("CREATE ROLE dbadmin_probe_reader;
        CREATE ROLE dbadmin_probe_other;
        CREATE TYPE public.taskstatus AS ENUM ('CREATE', 'PAUSE', 'BRIEFING', 'EXEC', 'PLAN', 'SUCCESS', 'ERROR');
        REVOKE USAGE ON TYPE public.taskstatus FROM PUBLIC;
        GRANT USAGE ON TYPE public.taskstatus TO dbadmin_probe_reader;
        CREATE TABLE public.synthetic_native_upgrade_source(payload text NOT NULL,
            state public.taskstatus NOT NULL DEFAULT 'BRIEFING');
        INSERT INTO public.synthetic_native_upgrade_source(payload) VALUES ('retained synthetic payload');
        CREATE SCHEMA galaris_migration;
        CREATE TABLE galaris_migration.probe_log(phase text PRIMARY KEY, payload text NOT NULL);
        CREATE TABLE galaris_migration.probe_fault(flag bool);
        INSERT INTO galaris_migration.probe_fault VALUES (true);
        CREATE TABLE galaris_migration.probe_early_fault(flag bool);
        INSERT INTO galaris_migration.probe_early_fault VALUES (true)")
        .execute(&mut session).await.unwrap();

    let mut catalogue = super::Catalogue::default();
    for action in [
        Phase("synthetic.before", "before_expand"), Phase("synthetic.expanded", "after_expand"),
        Phase("synthetic.before_wait", "before_expand"),
        Phase("synthetic.after_data", "after_dataset"), Phase("synthetic.contracted", "after_contract"),
    ] {
        catalogue.register("synthetic", action).unwrap();
    }
    let mut data = crate::native_data::Catalogue::default();
    data.register_reconciler("synthetic", "synthetic.data", &[], true, async |ctx| {
        let mut connection = ctx.database.connect_for_write("galaris-dbadmin-synthetic-data").await?;
        query("INSERT INTO galaris_migration.probe_log
            SELECT 'data',payload FROM galaris_migration.probe_log WHERE phase='after_expand'
            ON CONFLICT (phase) DO NOTHING")
            .execute(&mut connection).await.map(|_| ())
            .map_err(|error| sql_diagnostic(ctx.database, "publish synthetic data", &error))
    }).unwrap();
    let connection = || ConnectionRequest { database: db.clone(), lock_timeout_ms: 10_000, command_timeout_ms: 60_000 };
    let observed = upgrade_preflight::compare(&connection()).await.unwrap();
    let frame = json!({
        "connection":{"database":{"host":"127.0.0.1","port":5432,"database":"dbadmin_contraction_probe",
            "user":"testuser","password":std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").unwrap(),
            "statement_timeout_ms":60000,"lock_timeout_ms":10000},
            "lock_timeout_ms":10000,"command_timeout_ms":60000},
        "preparation":{"version":2,"source_fingerprint":observed.source_fingerprint,
            "target_fingerprint":observed.raw["fingerprint"],"compiled_action_declarations":catalogue.declarations(),
            "legacy_actions":[],"data":{"compiled_data_declarations":data.declarations(),
                "contributions":data.compiled_candidates()}},
        "run_compiled_after_expand":true,"run_compiled_data":true,
        "run_compiled_after_dataset":true,"run_compiled_contraction":true,
    });
    // The production CLI checks the full embedded inventory before calling
    // this coordinator. The fixture executes the same lock, Atlas, journals
    // and handlers with its explicitly synthetic, fully native catalogue.
    let invoke = || run_locked(serde_json::from_value::<Request>(frame.clone()).unwrap(), &catalogue, &data);
    let resume = || resume_locked(connection(), &catalogue, &data);
    let synchronize = || crate::synchronize::synchronize_locked(
        connection(), &catalogue, &data, OperationMode::Development,
    );
    assert!(resume().await.unwrap_err().contains("no native DbAdmin preparation is available for recovery"));
    let cause = synchronize().await.unwrap_err();
    assert!(cause.contains("synthetic.before_wait") && cause.contains("SQLSTATE 23502"), "{cause}");
    assert!(query_scalar::<_, bool>("SELECT prepared FROM public.synthetic_native_upgrade_source")
        .fetch_one(&mut session).await.unwrap());
    assert!(query_scalar::<_, bool>("SELECT
        mode='development' AND summary#>>'{native_admission_v1,next_before}'='1' AND NOT (summary ? 'prepared_expansion_v1')
        FROM public.dbadmin_runs").fetch_one(&mut session).await.unwrap());
    let regenerate = || async {
        let mut regenerated = frame.clone();
        regenerated["preparation"]["source_fingerprint"] =
            json!(upgrade_preflight::compare(&connection()).await.unwrap().source_fingerprint);
        run_locked(serde_json::from_value::<Request>(regenerated).unwrap(), &catalogue, &data).await
    };
    assert!(regenerate().await.unwrap_err().contains("owns the upgrade state"));
    query("UPDATE public.dbadmin_runs SET summary=jsonb_set(summary,
            '{native_preparation_v1,source_fingerprint}', to_jsonb('tampered'::text))")
        .execute(&mut session).await.unwrap();
    assert!(resume().await.unwrap_err().contains("does not match its admission"));
    query("UPDATE public.dbadmin_runs SET summary=jsonb_set(summary,
            '{native_preparation_v1,source_fingerprint}', to_jsonb($1::text))")
        .bind(frame["preparation"]["source_fingerprint"].as_str().unwrap())
        .execute(&mut session).await.unwrap();
    query("CREATE TABLE public.synthetic_unknown_early_drift(id int)").execute(&mut session).await.unwrap();
    assert!(resume().await.unwrap_err().contains("no longer matches the native DbAdmin pre-expansion checkpoint"));
    query("DROP TABLE public.synthetic_unknown_early_drift").execute(&mut session).await.unwrap();
    query("DELETE FROM galaris_migration.probe_early_fault").execute(&mut session).await.unwrap();

    // Simulate process loss immediately after the transaction containing both
    // the real Atlas expansion and the expansion receipt commits.
    let original = serde_json::from_value::<Request>(frame.clone()).unwrap();
    let digest = crate::expansion_receipt::fingerprint(&db, &original.preparation).await.unwrap();
    let anchor = (digest.as_str(), original.preparation.target_fingerprint.as_str());
    crate::sync_lock::with_lock(&db, Duration::from_secs(10), async {
        let current = upgrade_preflight::compare(&original.connection).await?;
        let schedule = crate::action_journal::resolve_schedule(&catalogue.compiled_candidates(), &catalogue, &current.delta)?;
        let stage = Cell::new("probe");
        let target = Cell::new(None);
        let mut admission = crate::upgrade_admission::read(&db, anchor).await?.unwrap();
        crate::upgrade_admission::finish_prefix(&db, anchor, &catalogue, &schedule, &mut admission, &stage).await?;
        assert!(query_scalar::<_, bool>(
            "SELECT state::text='DISPATCH' AND
                has_type_privilege('dbadmin_probe_reader', 'public.taskstatus', 'USAGE') AND
                NOT has_type_privilege('dbadmin_probe_other', 'public.taskstatus', 'USAGE')
                FROM public.synthetic_native_upgrade_source",
        ).fetch_one(&mut session).await.unwrap());
        assert!(query_scalar::<_, bool>("SELECT summary#>>'{native_admission_v1,enums_done}'='true'
            FROM public.dbadmin_runs").fetch_one(&mut session).await.unwrap());
        let injected = ["CREATE TABLE public.synthetic_partial_expansion(id int)".into(),
                        "ALTER TABLE public.synthetic_missing_relation ADD COLUMN note text".into()];
        let failure = crate::upgrade_admission::apply_expansion(&db, anchor, admission, &injected).await.err().unwrap();
        assert!(failure.contains("statement 2: SQLSTATE 42P01"), "{failure}");
        assert!(query_scalar::<_, bool>("SELECT to_regclass('public.synthetic_partial_expansion') IS NULL")
            .fetch_one(&mut session).await.unwrap());
        assert!(crate::expansion_receipt::read(&db, anchor.0, anchor.1).await?.is_none());
        let admission = crate::upgrade_admission::read(&db, anchor).await?.unwrap();
        let plan = super::native_atlas(&original.connection, admission.nullable_columns.clone(), &target).await?;
        let statements = plan.plan_expansion().await?;
        assert!(!statements.is_empty());
        let expanded = crate::upgrade_admission::apply_expansion(&db, anchor, admission, &statements).await?;
        assert!(expanded.verify_expansion.is_some());
        assert!(query_scalar::<_, bool>("SELECT prepared FROM public.synthetic_native_upgrade_source")
            .fetch_one(&mut session).await.unwrap());
        Ok(())
    }).await.unwrap();

    assert!(regenerate().await.unwrap_err().contains("owns the upgrade state"));
    let cause = synchronize().await.unwrap_err();
    assert!(cause.contains("after_contract") && cause.contains("SQLSTATE 23502"), "{cause}");
    assert!(query_scalar::<_, bool>(
        "SELECT to_regclass('public.synthetic_native_upgrade_source') IS NULL AND
            (SELECT summary#>>'{prepared_expansion_v1,contraction,intent}'='true' AND verdict='staged' FROM public.dbadmin_runs)",
    ).fetch_one(&mut session).await.unwrap());
    assert_eq!(query_scalar::<_, i64>("SELECT count(*) FROM galaris_migration.probe_log")
        .fetch_one(&mut session).await.unwrap(), 5);

    raw_sql("CREATE TABLE public.synthetic_unknown_drift(note text NOT NULL);
        INSERT INTO public.synthetic_unknown_drift VALUES ('must not be dropped on recovery')")
        .execute(&mut session).await.unwrap();
    assert!(invoke().await.unwrap_err().contains("verification found remaining changes"));
    assert_eq!(query_scalar::<_, String>("SELECT note FROM public.synthetic_unknown_drift")
        .fetch_one(&mut session).await.unwrap(), "must not be dropped on recovery");
    query("DROP TABLE public.synthetic_unknown_drift").execute(&mut session).await.unwrap();

    raw_sql("CREATE TABLE galaris_migration.original_receipt AS
        SELECT * FROM dbadmin_actions WHERE key='synthetic.before';
        CREATE TABLE galaris_migration.original_revision AS
        SELECT * FROM dbadmin_action_revisions WHERE action_key='synthetic.before';
        DELETE FROM public.dbadmin_actions WHERE key='synthetic.before'")
        .execute(&mut session).await.unwrap();
    assert!(invoke().await.unwrap_err().contains("missing or changed DbAdmin phase receipt for \"synthetic.before\""));
    raw_sql("INSERT INTO public.dbadmin_actions SELECT * FROM galaris_migration.original_receipt;
        INSERT INTO public.dbadmin_action_revisions SELECT * FROM galaris_migration.original_revision;
        DELETE FROM galaris_migration.probe_fault")
        .execute(&mut session).await.unwrap();
    let resumed = resume().await.unwrap();
    assert_eq!(resumed["verdict"], "converged");
    assert_eq!(resumed["after_contract_actions"], json!([{"key":"synthetic.contracted","status":"applied"}]));
    assert!(query_scalar::<_, bool>(
        "SELECT has_type_privilege('dbadmin_probe_reader', 'public.taskstatus', 'USAGE')
            AND NOT has_type_privilege('dbadmin_probe_other', 'public.taskstatus', 'USAGE')",
    ).fetch_one(&mut session).await.unwrap());
    let stable = || async {
        let mut connection = db.connect_read_only("galaris-dbadmin-read-probe").await.unwrap();
        query_scalar::<_, String>("SELECT
            (SELECT string_agg(phase || ':' || payload || ':' || xmin::text,';' ORDER BY phase) FROM galaris_migration.probe_log)
            || (SELECT verdict || ':' || xmin::text FROM public.dbadmin_runs)")
            .fetch_one(&mut connection).await.unwrap()
    };
    let before = stable().await;
    assert!(before.contains("after_contract:retained synthetic payload"));
    let replay = resume().await.unwrap();
    assert_eq!(replay["schema_changed"], false);
    assert_eq!(replay["after_contract_actions"], json!([]));
    assert_eq!(stable().await, before);
    let current = synchronize().await.unwrap();
    assert_eq!(current["mode"], "native_current");
    assert_eq!(current["schema_changed"], false);
    assert_eq!(stable().await, before);
}

enum CanonicalAction {
    Always,
    ExistingSchema,
}

impl NativeAction for CanonicalAction {
    fn spec(&self) -> ActionSpec {
        let (key, when_any) = match self {
            Self::Always => ("synthetic.always", &[Trigger::Always][..]),
            Self::ExistingSchema => ("synthetic.existing_schema", &[Trigger::TableNotAdded("params")][..]),
        };
        ActionSpec {
            key, phase: "after_expand", checksum: "synthetic-current-v1",
            required: true, compatible_checksums: &[], requires_schema: &["params"],
            when_any,
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, db: &Settings) -> Result<bool, String> {
        query_scalar("SELECT EXISTS(SELECT 1 FROM public.params WHERE name='synthetic-action' AND value='ready')")
            .fetch_one(&mut **tx).await.map_err(|error| sql_diagnostic(db, "verify synthetic canonical action", &error))
    }

    async fn apply(&self, tx: &mut Transaction<'_, Postgres>, db: &Settings, _: bool) -> Result<(), String> {
        query("INSERT INTO public.params(name,value) VALUES ('synthetic-action','ready')
              ON CONFLICT(name) DO UPDATE SET value=excluded.value")
            .execute(&mut **tx).await.map(|_| ())
            .map_err(|error| sql_diagnostic(db, "apply synthetic canonical action", &error))
    }
}

#[tokio::test]
#[ignore = "requires an empty dbadmin_native_sync_probe PostgreSQL database and the real Atlas executable"]
async fn real_atlas_synchronize_installs_resumes_and_reconciles_current_data() {
    let database = Settings::new(
        "127.0.0.1".into(), 5432, "dbadmin_native_sync_probe".into(), "testuser".into(),
        std::env::var("GALARIS_DBADMIN_PROBE_PASSWORD").expect("isolated probe password"),
        60_000, 10_000,
    );
    let mut observer = database.connect_for_write("galaris-dbadmin-synchronize-probe").await.unwrap();
    assert!(query_scalar::<_, bool>(
        "SELECT NOT EXISTS(SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
          WHERE n.nspname='public') AND to_regnamespace('galaris_migration') IS NULL",
    ).fetch_one(&mut observer).await.unwrap(), "the test database must be empty");
    raw_sql("CREATE SCHEMA galaris_migration;
        CREATE TABLE galaris_migration.synthetic_install_fault(flag bool);
        INSERT INTO galaris_migration.synthetic_install_fault VALUES(true)")
        .execute(&mut observer).await.unwrap();

    let mut actions = super::Catalogue::default();
    actions.register("synthetic", CanonicalAction::Always).unwrap();
    actions.register("synthetic", CanonicalAction::ExistingSchema).unwrap();
    let mut data = crate::native_data::Catalogue::default();
    data.register_dataset("synthetic", "synthetic.default", &[], true, async |db| {
        let mut connection = db.connect_for_write("galaris-dbadmin-install-probe-data").await?;
        let blocked: bool = query_scalar("SELECT EXISTS(SELECT 1 FROM galaris_migration.synthetic_install_fault)")
            .fetch_one(&mut connection).await.map_err(|err| sql_diagnostic(db, "inspect injected installation fault", &err))?;
        if blocked { return Err("injected first dataset failure".into()); }
        let outcome = query(
            "INSERT INTO public.params(name,value) VALUES ('synthetic-reference','sealed default')
               ON CONFLICT(name) DO UPDATE SET value=excluded.value
               WHERE params.value IS DISTINCT FROM excluded.value",
        ).execute(&mut connection).await.map_err(|err| sql_diagnostic(db, "publish synthetic reference", &err))?;
        Ok(crate::dataset_merge::Counts::from_writes(outcome.rows_affected(), 0))
    }).unwrap();
    let execute = || crate::synchronize::synchronize_locked(ConnectionRequest {
        database: database.clone(), lock_timeout_ms: 10_000, command_timeout_ms: 60_000,
    }, &actions, &data, OperationMode::Development);

    let interrupted = execute().await.unwrap_err();
    assert!(interrupted.contains("required dataset synthetic.default: injected first dataset failure"), "{interrupted}");
    let admitted: String = query_scalar(
        "SELECT id::text FROM public.dbadmin_runs WHERE mode='development' AND verdict='staged' AND summary ? 'fresh_install_v1'",
    ).fetch_one(&mut observer).await.unwrap();
    let action_receipt = || async {
        let mut session = database.connect_read_only("galaris-dbadmin-synchronize-observer").await.unwrap();
        query_scalar::<_, String>("SELECT status || ':' || attempts::text || ':' || xmin::text
            FROM public.dbadmin_actions WHERE key='synthetic.always'")
            .fetch_one(&mut session).await.unwrap()
    };
    let original_receipt = action_receipt().await;
    assert!(original_receipt.starts_with("applied:1:"));
    query("DELETE FROM galaris_migration.synthetic_install_fault").execute(&mut observer).await.unwrap();
    let installed = execute().await.unwrap();
    assert_eq!(installed["mode"], "native_installation");
    assert_eq!(installed["verdict"], "converged");
    assert_eq!(installed["schema_changed"], false, "installation DDL committed in the first attempt");
    assert_eq!(query_scalar::<_, String>("SELECT id::text FROM public.dbadmin_runs WHERE mode='development' AND verdict='converged'")
        .fetch_one(&mut observer).await.unwrap(), admitted);
    assert_eq!(action_receipt().await, original_receipt);

    query("DELETE FROM public.params WHERE name='synthetic-reference'").execute(&mut observer).await.unwrap();
    query("INSERT INTO public.dbadmin_actions (key,phase,checksum,status)
           VALUES ('synthetic.unknown','after_expand','v1','deferred')")
        .execute(&mut observer).await.unwrap();
    let refused = execute().await.unwrap_err();
    assert!(refused.contains("unadmitted DbAdmin action \"synthetic.unknown\""), "{refused}");
    assert!(query_scalar::<_, bool>("SELECT NOT EXISTS(SELECT 1 FROM public.params WHERE name='synthetic-reference')")
        .fetch_one(&mut observer).await.unwrap(), "reject unknown obligations before data maintenance");
    query("DELETE FROM public.dbadmin_actions WHERE key='synthetic.unknown'")
        .execute(&mut observer).await.unwrap();
    let current = execute().await.unwrap();
    assert_eq!(current["mode"], "native_current");
    assert!(query_scalar::<_, bool>(
        "SELECT NOT EXISTS(SELECT 1 FROM public.dbadmin_actions WHERE key='synthetic.existing_schema')
            AND NOT EXISTS(SELECT 1 FROM public.dbadmin_action_revisions WHERE action_key='synthetic.existing_schema')",
    ).fetch_one(&mut observer).await.unwrap(), "an already-satisfied current-schema check is not a new migration");
    assert_eq!(query_scalar::<_, String>("SELECT value FROM public.params WHERE name='synthetic-reference'")
        .fetch_one(&mut observer).await.unwrap(), "sealed default");
    let database_state = || async {
        let mut session = database.connect_read_only("galaris-dbadmin-synchronize-observer").await.unwrap();
        query_scalar::<_, String>("SELECT
            (SELECT string_agg(name || ':' || value || ':' || xmin::text,';' ORDER BY name) FROM public.params)
            || (SELECT string_agg(id::text || ':' || verdict || ':' || xmin::text,';' ORDER BY id) FROM public.dbadmin_runs)")
            .fetch_one(&mut session).await.unwrap()
    };
    let repaired = database_state().await;
    let replay = execute().await.unwrap();
    assert_eq!(replay["schema_changed"], false);
    assert_eq!(action_receipt().await, original_receipt);
    assert_eq!(database_state().await, repaired);

    // The historical index had fewer indexed columns. Atlas represents the
    // replacement as two statements, one of which removes a source index.
    // Only contraction may replace it.
    raw_sql("DROP INDEX public.ix_calendar_feeds_due;
             CREATE INDEX ix_calendar_feeds_due ON public.calendar_feeds(last_synced_at)")
        .execute(&mut observer).await.unwrap();
    let replaced = execute().await.unwrap();
    assert_eq!(replaced["mode"], "native_converged");
    assert!(query_scalar::<_, bool>(
        "SELECT pg_get_indexdef('public.ix_calendar_feeds_due'::regclass) LIKE '%(active, sync_requested, last_synced_at)'",
    ).fetch_one(&mut observer).await.unwrap());
}
