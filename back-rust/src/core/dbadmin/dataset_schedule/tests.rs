use std::{
    collections::BTreeMap,
    fmt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use sqlx::PgConnection;
use tracing::{
    Event, Subscriber,
    field::{Field, Visit},
};
use tracing_subscriber::{
    Layer,
    layer::{Context, SubscriberExt},
};

use super::ModuleDataset;
use crate::{
    core::{
        database,
        dbadmin::{
            DbAdminError, Settings, model, models, module_actions::ModuleReconciler,
            synchronize_modules,
        },
    },
    modules::Module,
};

const PROBE: model::Model = model::Model {
    table: "dbadmin_dataset_order_probe",
    columns: &[
        model::Column::required("name", "text"),
        model::Column::required("ordinal", "integer"),
    ],
    constraints: &["PRIMARY KEY (name)", "UNIQUE (ordinal)"],
    foreign_keys: &[],
    indexes: &[],
};

const LEGACY_FIRST_KEY: &str = "fixture.z_legacy";
const UPSTREAM: &str = "fixture.upstream";
const OPTIONAL: &str = "fixture.optional";
const BLOCKED: &str = "fixture.blocked";
const RECONCILER: &str = "fixture.reconciler";
const RECONCILER_FAILURE: &str = "fixture.reconciler_failure";
const DIAGNOSTIC_SECRET: &str = "synthetic-only-dbadmin-test-credential";

#[derive(Default)]
struct TraceFields(BTreeMap<&'static str, String>);

impl Visit for TraceFields {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0.insert(field.name(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name(), value.to_owned());
    }
}

#[derive(Clone, Default)]
struct CapturedTrace(Arc<Mutex<Vec<TraceFields>>>);

impl<S: Subscriber> Layer<S> for CapturedTrace {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut fields = TraceFields::default();
        event.record(&mut fields);
        self.0.lock().unwrap().push(fields);
    }
}

async fn record(connection: &mut PgConnection, name: &str) -> Result<(), DbAdminError> {
    sqlx::query(
        "INSERT INTO public.dbadmin_dataset_order_probe(name,ordinal)
         SELECT $1, COALESCE(max(ordinal),0)+1 FROM public.dbadmin_dataset_order_probe",
    )
    .bind(name)
    .execute(connection)
    .await?;
    Ok(())
}

static JOURNAL: Module = Module {
    models: models::JOURNAL,
    ..Module::new("fixture.journal")
};
static LEGACY_FIRST: Module = Module {
    models: &[&PROBE],
    dataset: Some(|context| Box::pin(record(context.connection, "legacy-first"))),
    ..Module::new(LEGACY_FIRST_KEY)
};
static LEGACY_SECOND: Module = Module {
    dataset: Some(|context| Box::pin(record(context.connection, "legacy-second"))),
    ..Module::new("fixture.a_legacy")
};

const SUCCESS: ModuleDataset = ModuleDataset {
    key: UPSTREAM,
    depends_on: &[],
    required: true,
    backfills: &[],
    apply: |context| Box::pin(record(context.connection, "upstream")),
};

const FAIL: ModuleDataset = ModuleDataset {
    key: OPTIONAL,
    depends_on: &[UPSTREAM],
    required: false,
    backfills: &[],
    apply: |context| {
        Box::pin(async move {
            record(context.connection, "must-rollback").await?;
            let error = sqlx::query("DO $$ BEGIN RAISE EXCEPTION 'synthetic dataset error' USING ERRCODE='GX001'; END $$")
                .execute(context.connection).await.expect_err("fixture SQL exception");
            Err(DbAdminError::Plan(format!(
                "{} {DIAGNOSTIC_SECRET}\0 {} dataset cleanup trailer {DIAGNOSTIC_SECRET}",
                DbAdminError::from(error),
                "ç".repeat(5_000),
            )))
        })
    },
};

static DOWNSTREAM: Module = Module {
    datasets: &[
        ModuleDataset {
            key: "fixture.consumer",
            depends_on: &[UPSTREAM],
            required: true,
            backfills: &[],
            apply: |context| {
                Box::pin(async move {
                    let ready: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT FROM public.dbadmin_dataset_order_probe WHERE name='upstream')",
                ).fetch_one(&mut *context.connection).await?;
                    if !ready {
                        return Err(DbAdminError::Message(
                            "Synthetic upstream dataset was not applied first",
                        ));
                    }
                    record(context.connection, "consumer").await
                })
            },
        },
        FAIL,
        ModuleDataset {
            key: BLOCKED,
            depends_on: &[OPTIONAL],
            apply: |context| Box::pin(record(context.connection, "unexpected-dependent-write")),
            ..FAIL
        },
    ],
    ..Module::new("fixture.downstream")
};
static SOURCE: Module = Module {
    datasets: &[SUCCESS],
    ..Module::new("fixture.source")
};
static INDEPENDENT: Module = Module {
    datasets: &[ModuleDataset {
        key: "fixture.independent",
        apply: |context| Box::pin(record(context.connection, "independent")),
        ..SUCCESS
    }],
    reconcilers: &[
        &ModuleReconciler {
            key: RECONCILER,
            depends_on: &[BLOCKED],
            required: false,
            apply: |connection| Box::pin(record(connection, "unexpected-reconciler-write")),
        },
        &ModuleReconciler {
            key: RECONCILER_FAILURE,
            depends_on: &[],
            required: false,
            apply: |connection| {
                Box::pin(async move {
                    record(connection, "reconciler-must-rollback").await?;
                    Err(DbAdminError::Plan(format!(
                        "reconciler failure {DIAGNOSTIC_SECRET}\0"
                    )))
                })
            },
        },
        &ModuleReconciler {
            key: "fixture.z_independent_reconciler",
            depends_on: &[],
            required: true,
            apply: |connection| Box::pin(record(connection, "independent-reconciler")),
        },
    ],
    ..Module::new("fixture.independent_module")
};
static REQUIRE_FAILURE: Module = Module {
    datasets: &[ModuleDataset {
        required: true,
        ..FAIL
    }],
    ..Module::new("fixture.require_failure")
};

static INDEPENDENT_DATASET_RAN: AtomicBool = AtomicBool::new(false);
static INDEPENDENT_RECONCILER_RAN: AtomicBool = AtomicBool::new(false);
static DEPENDENT_DATASET_RAN: AtomicBool = AtomicBool::new(false);
const INDEPENDENT_AFTER_FAILURE: &str = "fixture.independent_after_required_failure";
const DEPENDENT_AFTER_FAILURE: &str = "fixture.dependent_after_required_failure";
static AFTER_REQUIRED_FAILURE: Module = Module {
    datasets: &[
        ModuleDataset {
            key: DEPENDENT_AFTER_FAILURE,
            depends_on: &[OPTIONAL],
            required: false,
            backfills: &[],
            apply: |context| {
                Box::pin(async move {
                    DEPENDENT_DATASET_RAN.store(true, Ordering::Relaxed);
                    record(context.connection, "unexpected-dependent-after-required").await
                })
            },
        },
        ModuleDataset {
            key: INDEPENDENT_AFTER_FAILURE,
            apply: |context| {
                Box::pin(async move {
                    record(context.connection, "independent-after-required").await?;
                    INDEPENDENT_DATASET_RAN.store(true, Ordering::Relaxed);
                    Ok(())
                })
            },
            ..SUCCESS
        },
    ],
    reconcilers: &[&ModuleReconciler {
        key: "fixture.reconciler_after_required_failure",
        depends_on: &[INDEPENDENT_AFTER_FAILURE],
        required: true,
        apply: |connection| {
            Box::pin(async move {
                record(connection, "reconciler-after-required").await?;
                INDEPENDENT_RECONCILER_RAN.store(true, Ordering::Relaxed);
                Ok(())
            })
        },
    }],
    ..Module::new("fixture.after_required_failure")
};

static UNKNOWN: Module = Module {
    datasets: &[ModuleDataset {
        depends_on: &["fixture.missing"],
        ..SUCCESS
    }],
    ..Module::new("fixture.unknown")
};
static CYCLE: Module = Module {
    datasets: &[
        ModuleDataset {
            depends_on: &[OPTIONAL],
            ..SUCCESS
        },
        FAIL,
    ],
    ..Module::new("fixture.cycle")
};
static DUPLICATE: Module = Module {
    datasets: &[ModuleDataset {
        key: LEGACY_FIRST_KEY,
        ..SUCCESS
    }],
    ..Module::new("fixture.duplicate")
};

#[tokio::test]
#[ignore = "requires an empty disposable PostgreSQL database named dbadmin_dataset_order_test"]
async fn named_datasets_order_and_isolate_failures() {
    let mut settings = Settings::from_env().unwrap();
    assert_eq!(settings.database.name, "dbadmin_dataset_order_test");
    let pool = database::pool(&settings.database);
    // The test never interpolates the connection credential. Only the
    // operator-facing policy sees this separate, synthetic marker.
    settings.database.password = DIAGNOSTIC_SECRET.to_owned();
    let capture = CapturedTrace::default();
    let traces = capture.clone();
    let subscriber = tracing_subscriber::registry().with(capture);
    let _trace_guard = tracing::subscriber::set_default(subscriber);

    for (invalid, diagnostic) in [
        (&UNKNOWN, "depends on unknown dataset fixture.missing"),
        (
            &CYCLE,
            "dependency cycle: fixture.upstream, fixture.optional",
        ),
        (&DUPLICATE, "Duplicate DbAdmin dataset fixture.z_legacy"),
    ] {
        let Err(error) = synchronize_modules(
            &pool,
            &settings,
            "test",
            false,
            [&JOURNAL, &LEGACY_FIRST, invalid],
        )
        .await
        else {
            panic!("Invalid dataset catalogue was accepted: {diagnostic}");
        };
        assert!(error.to_string().contains(diagnostic), "{error}");
        let untouched: bool = sqlx::query_scalar(
            "SELECT to_regclass('public.dbadmin_dataset_order_probe') IS NULL
             AND to_regclass('public.dbadmin_runs') IS NULL",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(
            untouched,
            "validation must precede all schema or journal writes"
        );
    }

    let result = synchronize_modules(
        &pool,
        &settings,
        "test",
        false,
        [
            &JOURNAL,
            &LEGACY_FIRST,
            &DOWNSTREAM,
            &LEGACY_SECOND,
            &SOURCE,
            &INDEPENDENT,
        ],
    )
    .await
    .unwrap();
    assert_eq!(result.verdict, "degraded", "{:?}", result.issues);
    let order: Vec<String> =
        sqlx::query_scalar("SELECT name FROM public.dbadmin_dataset_order_probe ORDER BY ordinal")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        order,
        [
            "legacy-first",
            "legacy-second",
            "upstream",
            "consumer",
            "independent",
            "independent-reconciler",
        ]
    );
    let diagnostics: Vec<(String, String, bool, String)> = sqlx::query_as(
        "SELECT phase,object_name,fatal,message FROM public.dbadmin_issues
         WHERE run_id=$1::text::uuid ORDER BY phase,object_name",
    )
    .bind(&result.run_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(diagnostics.len(), 4);
    for (phase, key, diagnostic) in [
        ("dataset", OPTIONAL, "SQLSTATE GX001"),
        ("dataset", BLOCKED, OPTIONAL),
        ("reconciler", RECONCILER, BLOCKED),
        ("reconciler", RECONCILER_FAILURE, "reconciler failure ***"),
    ] {
        assert!(
            diagnostics.iter().any(|entry| {
                entry.0 == phase && entry.1 == key && !entry.2 && entry.3.contains(diagnostic)
            }),
            "{diagnostics:?}"
        );
    }
    for (_, key, _, message) in &diagnostics {
        assert!(!message.contains(DIAGNOSTIC_SECRET) && !message.contains('\0'));
        if key == OPTIONAL {
            assert_eq!(message.chars().count(), 4_000);
            assert!(message.ends_with("dataset cleanup trailer ***"));
        }
    }
    let report = serde_json::to_string(&result).unwrap();
    assert!(!report.contains(DIAGNOSTIC_SECRET));
    assert!(report.contains("SQLSTATE GX001") && report.contains("dataset cleanup trailer ***"));
    {
        let traces = traces.0.lock().unwrap();
        assert!(
            traces
                .iter()
                .flat_map(|event| event.0.values())
                .all(|value| !value.contains(DIAGNOSTIC_SECRET) && !value.contains('\0'))
        );
        assert!(
            traces.iter().any(|event| {
                event
                    .0
                    .get("message")
                    .is_some_and(|v| v.contains("DbAdmin dataset failed"))
                    && event.0.get("dataset").is_some_and(|v| v == OPTIONAL)
                    && event.0.get("error").is_some_and(|v| {
                        v.contains("SQLSTATE GX001) ***")
                            && v.ends_with("dataset cleanup trailer ***")
                    })
            }),
            "no sanitized immediate dataset failure event"
        );
        assert!(traces.iter().any(|event| {
            event
                .0
                .get("issue")
                .is_some_and(|v| v.contains("reconciler failure ***"))
        }));
    }

    sqlx::query("TRUNCATE public.dbadmin_dataset_order_probe")
        .execute(&pool)
        .await
        .unwrap();
    let fatal = synchronize_modules(
        &pool,
        &settings,
        "test",
        false,
        [
            &JOURNAL,
            &LEGACY_FIRST,
            &SOURCE,
            &REQUIRE_FAILURE,
            &AFTER_REQUIRED_FAILURE,
        ],
    )
    .await
    .unwrap();
    assert_eq!(fatal.verdict, "fatal");
    assert!(
        !serde_json::to_string(&fatal)
            .unwrap()
            .contains(DIAGNOSTIC_SECRET)
    );
    assert!(INDEPENDENT_DATASET_RAN.load(Ordering::Relaxed));
    assert!(INDEPENDENT_RECONCILER_RAN.load(Ordering::Relaxed));
    assert!(!DEPENDENT_DATASET_RAN.load(Ordering::Relaxed));
    let rolled_back: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT FROM public.dbadmin_dataset_order_probe)
           AND EXISTS (SELECT FROM public.dbadmin_issues WHERE run_id=$1::text::uuid
                       AND phase='dataset' AND object_name=$2 AND fatal AND message LIKE '%SQLSTATE GX001%')
           AND EXISTS (SELECT FROM public.dbadmin_issues WHERE run_id=$1::text::uuid
                       AND phase='dataset' AND object_name=$3 AND NOT fatal AND message LIKE '%fixture.optional%')
           AND NOT EXISTS (SELECT FROM public.dbadmin_issues WHERE run_id=$1::text::uuid AND strpos(message, $4)>0)",
    ).bind(&fatal.run_id).bind(OPTIONAL).bind(DEPENDENT_AFTER_FAILURE).bind(DIAGNOSTIC_SECRET).fetch_one(&pool).await.unwrap();
    assert!(rolled_back);
}
