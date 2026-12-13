use sqlx::{PgConnection, PgPool};

use crate::{core::database, modules::Module};

use super::{
    ACTIVE, DbAdminError, Settings, catalogue,
    contraction::Contractions,
    ddl::Kind,
    model,
    module_actions::{Contraction, ModuleAction, Phase, Requirement},
    synchronize_catalogue,
};

#[test]
fn disallow_distinct_retirements_of_the_same_canonical_column() {
    let standard = Contraction::Column {
        table: "destination",
        column: "legacy_column",
    };
    let renamed = Contraction::RenamedColumn {
        from_table: "previous",
        table: "destination",
        column: "legacy_column",
    };
    assert!(matches!(
        Contractions::validate_declarations([standard, renamed]),
        Err(DbAdminError::Plan(message))
            if message.contains("Conflicting contraction declarations for column public.destination.legacy_column")
    ));
    assert!(Contractions::validate_declarations([renamed, renamed]).is_ok());
}

const TABLE: &str = "dbadmin_contraction_entries";
const RETIRED: &str = "dbadmin_contraction_legacy";
const OLD: model::Model = model::Model {
    table: TABLE,
    columns: &[
        model::Column::required("id", "serial"),
        model::Column::required("legacy_value", "integer").default("1"),
        model::Column::required("can_retire", "boolean"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "CONSTRAINT legacy_value_positive CHECK (legacy_value > 0)",
    ],
    foreign_keys: &[],
    indexes: &[],
};
const LEGACY: model::Model = model::Model {
    table: RETIRED,
    columns: &[
        model::Column::required("id", "integer"),
        model::Column::required("legacy_extra", "integer"),
    ],
    constraints: &["CONSTRAINT legacy_entry_key PRIMARY KEY (id)"],
    ..OLD
};
const TARGET: model::Model = model::Model {
    columns: &[
        model::Column::required("id", "serial"),
        model::Column::required("current_value", "integer"),
        model::Column::required("can_retire", "boolean"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    ..OLD
};
const RETIREMENTS: &[Contraction] = &[
    Contraction::Column {
        table: TABLE,
        column: "legacy_value",
    },
    Contraction::Object {
        table: TABLE,
        kind: Kind::CheckConstraint,
        name: "legacy_value_positive",
    },
    Contraction::Table { table: RETIRED },
    Contraction::Object {
        table: RETIRED,
        kind: Kind::PrimaryConstraint,
        name: "legacy_entry_key",
    },
];
const COPY: ModuleAction = ModuleAction {
    key: "test.contraction.copy",
    phase: Phase::AfterExpand,
    checksum: "fixture-copy-v1",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: RETIREMENTS,
    requires_schema: &[
        Requirement {
            table: TABLE,
            column: Some("legacy_value"),
        },
        Requirement {
            table: TABLE,
            column: Some("current_value"),
        },
        Requirement {
            table: RETIRED,
            column: Some("legacy_extra"),
        },
    ],
    predicate: |delta| delta.column_removed(TABLE, "legacy_value") && delta.table_removed(RETIRED),
    apply: |connection, _| Box::pin(copy_values(connection)),
    postcondition: |connection, _| Box::pin(prove_values(connection)),
};
const UNSCHEDULED: ModuleAction = ModuleAction {
    key: "test.contraction.separate_guard",
    phase: Phase::AfterDataset,
    predicate: |_| false,
    ..COPY
};
const INVALIDATES_COPY: ModuleAction = ModuleAction {
    key: "test.contraction.later_action",
    phase: Phase::AfterDataset,
    contractions: &[],
    apply: |connection, _| {
        Box::pin(async move {
            sqlx::query("UPDATE public.dbadmin_contraction_entries SET current_value = 33")
                .execute(connection)
                .await?;
            Ok(())
        })
    },
    postcondition: |connection, _| {
        Box::pin(async move {
            Ok(sqlx::query_scalar(
                "SELECT current_value = 33 FROM public.dbadmin_contraction_entries",
            )
            .fetch_one(connection)
            .await?)
        })
    },
    ..COPY
};
const RENAMES_SOURCE: ModuleAction = ModuleAction {
    key: "test.contraction.renames_source",
    phase: Phase::BeforeExpand,
    contractions: &[],
    requires_schema: &[Requirement {
        table: TABLE,
        column: Some("legacy_value"),
    }],
    apply: |connection, _| {
        Box::pin(async move {
            sqlx::query(
                "ALTER TABLE public.dbadmin_contraction_entries RENAME COLUMN legacy_value TO current_value",
            )
            .execute(connection)
            .await?;
            Ok(())
        })
    },
    postcondition: |connection, _| {
        Box::pin(async move {
            Ok(sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM pg_attribute
                 WHERE attrelid = 'public.dbadmin_contraction_entries'::regclass
                   AND attname = 'current_value' AND NOT attisdropped)",
            )
            .fetch_one(connection)
            .await?)
        })
    },
    ..COPY
};
static BEFORE: Module = Module {
    models: &[&OLD, &LEGACY],
    ..Module::new("test.contraction")
};
static AFTER: Module = Module {
    models: &[&TARGET],
    actions: &[&COPY],
    ..Module::new("test.contraction")
};
static WITH_UNSCHEDULED: Module = Module {
    actions: &[&COPY, &UNSCHEDULED],
    ..AFTER
};
static WITH_INVALIDATION: Module = Module {
    actions: &[&COPY, &INVALIDATES_COPY],
    ..AFTER
};
static WITH_RENAME: Module = Module {
    actions: &[&COPY, &RENAMES_SOURCE],
    ..AFTER
};

async fn copy_values(connection: &mut PgConnection) -> Result<(), DbAdminError> {
    sqlx::query(
        "UPDATE public.dbadmin_contraction_entries current
         SET current_value = current.legacy_value + old.legacy_extra
         FROM public.dbadmin_contraction_legacy old WHERE old.id = current.id",
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query("INSERT INTO contraction_external.audit DEFAULT VALUES")
        .execute(connection)
        .await?;
    Ok(())
}

async fn prove_values(connection: &mut PgConnection) -> Result<bool, DbAdminError> {
    Ok(sqlx::query_scalar(
        "SELECT NOT EXISTS (
            SELECT 1 FROM public.dbadmin_contraction_legacy old
            FULL JOIN public.dbadmin_contraction_entries current USING (id)
            WHERE current.can_retire IS DISTINCT FROM true OR old.id IS NULL
               OR current.current_value IS DISTINCT FROM current.legacy_value + old.legacy_extra
         )",
    )
    .fetch_one(connection)
    .await?)
}

async fn assert_old_state(pool: &PgPool) {
    let unchanged: (i32, i32, bool, bool, bool, i64) = sqlx::query_as(
        "SELECT e.legacy_value, o.legacy_extra,
            EXISTS (SELECT FROM pg_constraint WHERE conrelid = 'public.dbadmin_contraction_entries'::regclass
                    AND conname = 'legacy_value_positive'),
            NOT EXISTS (SELECT FROM pg_attribute WHERE attrelid = 'public.dbadmin_contraction_entries'::regclass
                        AND attname = 'current_value' AND NOT attisdropped),
            to_regclass('public.fixture_legacy_contraction_id_seq') IS NOT NULL,
            (SELECT count(*) FROM contraction_external.audit)
         FROM public.dbadmin_contraction_entries e JOIN public.dbadmin_contraction_legacy o USING (id)",
    ).fetch_one(pool).await.unwrap();
    assert_eq!(unchanged, (8, 24, true, true, true, 0));
}

#[tokio::test]
#[ignore = "requires an empty disposable PostgreSQL database named dbadmin_contraction_test"]
async fn requires_backfill_and_exact_contraction_scope() {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.database.name, "dbadmin_contraction_test");
    let pool = database::pool(&settings.database);
    let empty: bool =
        sqlx::query_scalar("SELECT NOT EXISTS (SELECT FROM pg_tables WHERE schemaname = 'public')")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(empty, "use an empty disposable database");
    let baseline = catalogue(ACTIVE.iter().chain([&BEFORE])).unwrap();
    let model = catalogue(ACTIVE.iter().chain([&AFTER])).unwrap();
    let with_unscheduled = catalogue(ACTIVE.iter().chain([&WITH_UNSCHEDULED])).unwrap();
    let with_invalidation = catalogue(ACTIVE.iter().chain([&WITH_INVALIDATION])).unwrap();
    let with_rename = catalogue(ACTIVE.iter().chain([&WITH_RENAME])).unwrap();
    let first = synchronize_catalogue(&pool, &settings, "test", false, &baseline)
        .await
        .unwrap();
    assert_eq!(first.verdict, "converged", "{:?}", first.issues);
    sqlx::raw_sql(
        "CREATE SCHEMA contraction_external;
         CREATE TABLE contraction_external.audit (marker boolean DEFAULT true);
         ALTER SEQUENCE public.dbadmin_contraction_entries_id_seq RENAME TO fixture_legacy_contraction_id_seq;
         ALTER TABLE ONLY public.dbadmin_contraction_entries ALTER COLUMN legacy_value
             SET DEFAULT nextval('public.fixture_legacy_contraction_id_seq');
         INSERT INTO public.dbadmin_contraction_entries VALUES (42, 8, false);
         INSERT INTO public.dbadmin_contraction_legacy VALUES (42, 24);",
    )
    .execute(&pool)
    .await
    .unwrap();

    let dry = synchronize_catalogue(&pool, &settings, "test", true, &model)
        .await
        .unwrap();
    assert!(dry.schema_changed && dry.actions.is_empty() && dry.issues.is_empty());
    assert_old_state(&pool).await;

    let rejected = synchronize_catalogue(&pool, &settings, "test", false, &with_unscheduled)
        .await
        .unwrap();
    assert_eq!(rejected.verdict, "fatal");
    assert!(
        rejected
            .issues
            .iter()
            .any(|issue| issue.contains("not scheduled")),
        "{:?}",
        rejected.issues
    );
    assert_old_state(&pool).await;

    let rejected = synchronize_catalogue(&pool, &settings, "test", false, &model)
        .await
        .unwrap();
    assert_eq!(rejected.verdict, "fatal");
    assert!(
        rejected
            .issues
            .iter()
            .any(|issue| issue.contains("Postcondition")),
        "{:?}",
        rejected.issues
    );
    assert_old_state(&pool).await;

    sqlx::query("UPDATE public.dbadmin_contraction_entries SET can_retire = true")
        .execute(&pool)
        .await
        .unwrap();
    // The old default would let a stale expansion recreate the retired column
    // and make the copy accept a new value computed from that default.
    let rejected = synchronize_catalogue(&pool, &settings, "test", false, &with_rename)
        .await
        .unwrap();
    assert_eq!(rejected.verdict, "fatal");
    assert!(
        rejected.issues.iter().any(|issue| {
            issue.contains("Contraction source disappeared before retirement")
                && issue.contains("legacy_value")
        }),
        "{:?}",
        rejected.issues
    );
    assert_old_state(&pool).await;

    let rejected = synchronize_catalogue(&pool, &settings, "test", false, &with_invalidation)
        .await
        .unwrap();
    assert_eq!(rejected.verdict, "fatal");
    assert!(
        rejected.issues.iter().any(|issue| {
            issue.contains("Postcondition for required contraction action test.contraction.copy")
        }),
        "{:?}",
        rejected.issues
    );
    assert_old_state(&pool).await;

    sqlx::query(
        "CREATE VIEW contraction_external.legacy_view AS
             SELECT legacy_value FROM public.dbadmin_contraction_entries;",
    )
    .execute(&pool)
    .await
    .unwrap();
    let rejected = synchronize_catalogue(&pool, &settings, "test", false, &model)
        .await
        .unwrap();
    assert_eq!(rejected.verdict, "fatal");
    assert!(
        rejected.issues.iter().any(|issue| issue.contains("2BP01")),
        "{:?}",
        rejected.issues
    );
    assert_old_state(&pool).await;

    sqlx::raw_sql(
        "DROP VIEW contraction_external.legacy_view;
         CREATE STATISTICS public.unmanaged_legacy_stats (dependencies)
             ON id, legacy_value FROM public.dbadmin_contraction_entries;",
    )
    .execute(&pool)
    .await
    .unwrap();
    let rejected = synchronize_catalogue(&pool, &settings, "test", false, &model)
        .await
        .unwrap();
    assert_eq!(rejected.verdict, "fatal");
    assert!(
        rejected
            .issues
            .iter()
            .any(|issue| issue.contains("unmanaged_legacy_stats")),
        "{:?}",
        rejected.issues
    );
    assert_old_state(&pool).await;

    sqlx::raw_sql(
        "DROP STATISTICS public.unmanaged_legacy_stats;
         ALTER TABLE public.dbadmin_contraction_entries ADD COLUMN unmanaged integer DEFAULT 1;
         CREATE SEQUENCE contraction_external.rename_audit;
         CREATE FUNCTION contraction_external.audit_rename() RETURNS event_trigger
             LANGUAGE plpgsql AS $$ BEGIN
                 IF EXISTS (SELECT FROM pg_event_trigger_ddl_commands() WHERE object_identity IN (
                     'public.dbadmin_contraction_entries_id_seq', 'public.dbadmin_issues_id_seq'
                 )) THEN
                     PERFORM nextval('contraction_external.rename_audit');
                 END IF;
             END; $$;
         CREATE EVENT TRIGGER audit_fixture_sequence_rename ON ddl_command_end
             WHEN TAG IN ('ALTER SEQUENCE') EXECUTE FUNCTION contraction_external.audit_rename();",
    )
    .execute(&pool)
    .await
    .unwrap();
    let rejected = synchronize_catalogue(&pool, &settings, "test", false, &model)
        .await
        .unwrap();
    assert_eq!(rejected.verdict, "fatal");
    assert!(
        rejected
            .issues
            .iter()
            .any(|issue| issue.contains("authorization") && issue.contains("unmanaged")),
        "{:?}",
        rejected.issues
    );
    assert_old_state(&pool).await;
    let rename_ran: bool = sqlx::query_scalar("SELECT is_called FROM contraction_external.rename_audit")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!rename_ran, "a known blocker must prevent the real ALTER SEQUENCE");

    sqlx::raw_sql(
        "ALTER TABLE public.dbadmin_contraction_entries DROP COLUMN unmanaged;
         DROP TABLE public.dbadmin_action_revisions;
         ALTER SEQUENCE public.dbadmin_issues_id_seq RENAME TO fixture_legacy_issues_id_seq;
         SELECT setval('contraction_external.rename_audit', 1, false);",
    )
        .execute(&pool)
        .await
        .unwrap();
    let applied = synchronize_catalogue(&pool, &settings, "test", false, &model)
        .await
        .unwrap();
    assert_eq!(applied.verdict, "converged", "{:?}", applied.issues);
    assert!(applied.schema_changed);
    let rename_effect: (i64, bool) =
        sqlx::query_as("SELECT last_value, is_called FROM contraction_external.rename_audit")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(rename_effect, (2, true), "only the two real renames may fire the event trigger");
    let journal_repaired: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.dbadmin_action_revisions') IS NOT NULL
            AND pg_get_serial_sequence('public.dbadmin_issues','id')::regclass
                = 'public.dbadmin_issues_id_seq'::regclass",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(journal_repaired);
    let after: (i32, bool, bool, bool, bool, i64) = sqlx::query_as(
        "SELECT current_value,
            to_regclass('public.dbadmin_contraction_legacy') IS NULL,
            NOT EXISTS (SELECT FROM pg_constraint WHERE conrelid = 'public.dbadmin_contraction_entries'::regclass
                        AND conname = 'legacy_value_positive'),
            NOT EXISTS (SELECT FROM pg_attribute WHERE attrelid = 'public.dbadmin_contraction_entries'::regclass
                        AND attname = 'legacy_value' AND NOT attisdropped),
            pg_get_serial_sequence('public.dbadmin_contraction_entries', 'id')::regclass
                = 'public.dbadmin_contraction_entries_id_seq'::regclass,
            (SELECT count(*) FROM contraction_external.audit)
         FROM public.dbadmin_contraction_entries",
    ).fetch_one(&pool).await.unwrap();
    assert_eq!(after, (32, true, true, true, true, 1));

    let replay = synchronize_catalogue(&pool, &settings, "test", false, &model)
        .await
        .unwrap();
    assert_eq!(replay.verdict, "converged", "{:?}", replay.issues);
    assert!(!replay.schema_changed);
    let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM contraction_external.audit")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(applied, 1);
}
