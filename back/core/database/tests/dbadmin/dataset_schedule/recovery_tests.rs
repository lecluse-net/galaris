use sqlx::PgPool;

use crate::modules::ModuleDataset;
use crate::{
    core::{
        database,
        dbadmin::{
            DbAdminError, Settings, model,
            module_actions::{ModuleAction, Phase, Requirement},
            synchronize_modules,
        },
    },
    modules::Module,
};

const TABLE: &str = "dbadmin_dataset_recovery_probe";
const OPTIONAL: &str = "recovery.optional";

const TARGET: model::Model = model::Model {
    table: TABLE,
    columns: &[
        model::Column::required("id", "integer"),
        model::Column::required("independent_value", "text").default("'filled'"),
        model::Column::required("dependent_value", "text"),
        model::Column::required("unattributed_value", "text"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[],
    indexes: &[],
};

static RECOVERY: Module = Module {
    models: &[&TARGET],
    datasets: &[
        ModuleDataset {
            key: "recovery.independent",
            depends_on: &[],
            required: true,
            backfills: &[(TABLE, "independent_value")],
            apply: |context| {
                Box::pin(async move {
                    sqlx::query(
                        "UPDATE public.dbadmin_dataset_recovery_probe
                    SET independent_value='filled' WHERE independent_value IS NULL",
                    )
                    .execute(context.connection)
                    .await?;
                    Ok(())
                })
            },
        },
        ModuleDataset {
            key: OPTIONAL,
            depends_on: &[],
            required: false,
            backfills: &[(TABLE, "dependent_value")],
            apply: |context| {
                Box::pin(async move {
                    sqlx::query("UPDATE public.dbadmin_dataset_recovery_probe
                    SET dependent_value='canonical' WHERE id=2 AND dependent_value IS DISTINCT FROM 'canonical'")
                    .execute(&mut *context.connection).await?;
                    let ready: bool = sqlx::query_scalar(
                        "SELECT ready FROM public.dbadmin_dataset_recovery_control",
                    )
                    .fetch_one(context.connection)
                    .await?;
                    if !ready {
                        return Err(DbAdminError::Message(
                            "Synthetic optional source unavailable",
                        ));
                    }
                    Ok(())
                })
            },
        },
    ],
    ..Module::new("recovery.datasets")
};

const EXTRA: ModuleDataset = ModuleDataset {
    key: "recovery.extra",
    depends_on: &[],
    required: true,
    backfills: &[(TABLE, "missing_value")],
    apply: |_| Box::pin(async { Ok(()) }),
};
static UNKNOWN_BACKFILL: Module = Module {
    datasets: &[EXTRA],
    ..Module::new("recovery.unknown_owner")
};
static DUPLICATE_BACKFILL: Module = Module {
    datasets: &[ModuleDataset {
        backfills: &[(TABLE, "independent_value")],
        ..EXTRA
    }],
    ..Module::new("recovery.duplicate_owner")
};

type Row = (i32, String, String, String, String);

async fn rows(pool: &PgPool) -> Vec<Row> {
    sqlx::query_as(
        "SELECT id,independent_value,dependent_value,unattributed_value,xmin::text
        FROM public.dbadmin_dataset_recovery_probe ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn staged(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns
        WHERE table_schema='public' AND table_name='dbadmin_dataset_recovery_probe'
          AND is_nullable='YES' ORDER BY column_name",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

const DEFAULT_TABLE: &str = "dbadmin_dataset_default_probe";
const DEFAULT_ACTION_KEY: &str = "recovery.backfill_existing_default";
const DEFAULT_TARGET: model::Model = model::Model {
    table: DEFAULT_TABLE,
    columns: &[
        model::Column::required("id", "integer"),
        model::Column::required("legacy_value", "text").default("'ready'"),
        model::Column::required("fresh_value", "text").default("'fresh'"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[],
    indexes: &[],
};
static DEFAULT_WITHOUT_ACTION: Module = Module {
    models: &[&DEFAULT_TARGET],
    ..Module::new("recovery.defaults")
};
const DEFAULT_REPAIR: ModuleAction = ModuleAction {
    key: DEFAULT_ACTION_KEY,
    phase: Phase::AfterExpand,
    required: true,
    contractions: &[],
    requires_schema: &[Requirement {
        table: DEFAULT_TABLE,
        column: Some("legacy_value"),
    }],
    predicate: |delta| delta.requires_backfill(DEFAULT_TABLE, "legacy_value"),
    apply: |connection, _| {
        Box::pin(async move {
            sqlx::query(
                "UPDATE public.dbadmin_dataset_default_probe SET legacy_value='recovered'
                    WHERE legacy_value IS NULL",
            )
            .execute(connection)
            .await?;
            Ok(())
        })
    },
    postcondition: |connection, _| {
        Box::pin(async move {
            Ok(sqlx::query_scalar(
                "SELECT NOT EXISTS(SELECT FROM public.dbadmin_dataset_default_probe
                    WHERE legacy_value IS NULL)",
            )
            .fetch_one(connection)
            .await?)
        })
    },
};
static DEFAULT_WITH_REPAIR: Module = Module {
    actions: &[&DEFAULT_REPAIR],
    ..DEFAULT_WITHOUT_ACTION
};

async fn assert_existing_default_is_staged(pool: &PgPool, settings: &Settings) {
    sqlx::raw_sql(
        "CREATE TABLE public.dbadmin_dataset_default_probe (
            id integer PRIMARY KEY, legacy_value text DEFAULT 'ready');
        INSERT INTO public.dbadmin_dataset_default_probe (id, legacy_value) VALUES (1,NULL);",
    )
    .execute(pool)
    .await
    .unwrap();
    let expected = [format!("{DEFAULT_TABLE}.legacy_value")];
    let preview = synchronize_modules(
        pool,
        settings,
        "test",
        true,
        [&DEFAULT_WITHOUT_ACTION],
    )
    .await
    .unwrap();
    assert_eq!(preview.verdict, "converged", "{:?}", preview.issues);
    assert_eq!(preview.required_columns, expected);
    let fresh_column_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM information_schema.columns
        WHERE table_schema='public' AND table_name=$1 AND column_name='fresh_value')",
    )
    .bind(DEFAULT_TABLE)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(!fresh_column_exists, "preview must not add the new column");

    let pending = synchronize_modules(
        pool,
        settings,
        "test",
        false,
        [&DEFAULT_WITHOUT_ACTION],
    )
    .await
    .unwrap();
    assert_eq!(pending.verdict, "converged", "{:?}", pending.issues);
    assert_eq!(pending.required_columns, expected);
    assert!(pending.warnings.iter().any(|message| message.contains("legacy_value") && message.contains("23502")));
    assert!(pending.issues.is_empty());
    let result: (Option<String>, String) = sqlx::query_as(
        "SELECT legacy_value,fresh_value
        FROM public.dbadmin_dataset_default_probe WHERE id=1",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(result, (None, "fresh".into()));
    let columns: Vec<(String, String, bool)> = sqlx::query_as("SELECT column_name::text,is_nullable::text,column_default IS NOT NULL
        FROM information_schema.columns WHERE table_schema='public' AND table_name=$1 AND column_name <> 'id'
        ORDER BY column_name").bind(DEFAULT_TABLE).fetch_all(pool).await.unwrap();
    assert_eq!(
        columns,
        [
            ("fresh_value".into(), "NO".into(), true),
            ("legacy_value".into(), "YES".into(), true),
        ]
    );

    let resolved = synchronize_modules(
        pool,
        settings,
        "test",
        false,
        [&DEFAULT_WITH_REPAIR],
    )
    .await
    .unwrap();
    assert_eq!(resolved.verdict, "converged", "{:?}", resolved.issues);
    assert!(resolved.required_columns.is_empty());
    let state: (String, String, String) = sqlx::query_as(
        "SELECT legacy_value,fresh_value,xmin::text
        FROM public.dbadmin_dataset_default_probe WHERE id=1",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((&*state.0, &*state.1), ("recovered", "fresh"));
    let tightened: bool = sqlx::query_scalar("SELECT is_nullable='NO' AND column_default IS NOT NULL
        FROM information_schema.columns WHERE table_schema='public' AND table_name=$1 AND column_name='legacy_value'")
        .bind(DEFAULT_TABLE).fetch_one(pool).await.unwrap();
    assert!(tightened);
    let replay = synchronize_modules(
        pool,
        settings,
        "test",
        false,
        [&DEFAULT_WITH_REPAIR],
    )
    .await
    .unwrap();
    assert_eq!(replay.verdict, "converged", "{:?}", replay.issues);
    assert!(!replay.schema_changed);
    let unchanged: (String, String, String) = sqlx::query_as(
        "SELECT legacy_value,fresh_value,xmin::text
        FROM public.dbadmin_dataset_default_probe WHERE id=1",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(unchanged, state);
    assert!(replay.actions.iter().all(|a| a.key != DEFAULT_ACTION_KEY || a.status == "already_satisfied"));
}

#[tokio::test]
#[ignore = "requires an empty disposable PostgreSQL database named dbadmin_dataset_recovery_test"]
async fn degraded_dataset_resumes_without_rewriting_independent_rows() {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.database.name, "dbadmin_dataset_recovery_test");
    let pool = database::pool(&settings.database);
    for (invalid, diagnostic) in [
        (&UNKNOWN_BACKFILL, "unknown or non-staged backfill"),
        (&DUPLICATE_BACKFILL, "Duplicate DbAdmin backfill owner"),
    ] {
        let Err(error) = synchronize_modules(
            &pool,
            &settings,
            "test",
            false,
            [&RECOVERY, invalid],
        )
        .await
        else {
            panic!("Invalid backfill declaration was accepted");
        };
        assert!(error.to_string().contains(diagnostic), "{error}");
        assert_eq!(pool.size(), 0, "reject before opening a database session");
    }
    sqlx::raw_sql("CREATE TABLE public.dbadmin_dataset_recovery_probe (
           id integer PRIMARY KEY, independent_value text, dependent_value text, unattributed_value text);
        INSERT INTO public.dbadmin_dataset_recovery_probe VALUES
           (1,NULL,'stable','legacy-1'),(2,NULL,'legacy','legacy-2');
        CREATE TABLE public.dbadmin_dataset_recovery_control (ready bool NOT NULL);
        INSERT INTO public.dbadmin_dataset_recovery_control VALUES (false);")
        .execute(&pool).await.unwrap();

    let degraded = synchronize_modules(&pool, &settings, "test", false, [&RECOVERY])
        .await
        .unwrap();
    assert_eq!(degraded.verdict, "degraded", "{:?}", degraded.issues);
    let initial = rows(&pool).await;
    assert_eq!(
        (initial[0].1.as_str(), initial[1].1.as_str()),
        ("filled", "filled")
    );
    assert_eq!(
        (initial[0].2.as_str(), initial[1].2.as_str()),
        ("stable", "legacy")
    );
    assert_eq!(
        staged(&pool).await,
        ["dependent_value", "unattributed_value"],
        "a successful independent backfill must harden without hardening the failed or unproven branches"
    );
    assert_eq!(
        degraded.required_columns,
        [
            format!("{TABLE}.dependent_value"),
            format!("{TABLE}.unattributed_value"),
        ]
    );
    assert!(degraded.issues.iter().any(|issue| issue.contains(OPTIONAL)));
    sqlx::query("UPDATE public.dbadmin_dataset_recovery_control SET ready=true")
        .execute(&pool)
        .await
        .unwrap();
    let converged = synchronize_modules(&pool, &settings, "test", false, [&RECOVERY])
        .await
        .unwrap();
    assert_eq!(converged.verdict, "converged", "{:?}", converged.issues);
    assert!(converged.schema_changed && converged.required_columns.is_empty());
    let recovered = rows(&pool).await;
    assert_eq!(recovered[0], initial[0]);
    assert_eq!(
        (&recovered[1].0, &recovered[1].1, &recovered[1].3),
        (&initial[1].0, &initial[1].1, &initial[1].3)
    );
    assert_eq!(recovered[1].2, "canonical");
    assert!(staged(&pool).await.is_empty());

    let replay = synchronize_modules(&pool, &settings, "test", false, [&RECOVERY])
        .await
        .unwrap();
    assert_eq!(replay.verdict, "converged", "{:?}", replay.issues);
    assert!(!replay.schema_changed);
    assert_eq!(rows(&pool).await, recovered);
    assert_existing_default_is_staged(&pool, &settings).await;
}
