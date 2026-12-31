use sqlx::Connection;

use crate::{core::database, modules::Module};

use super::{ACTIVE, Settings, catalogue, ddl, model, model_ddl_from, synchronize_catalogue};

const TABLE: model::Model = model::Model {
    table: "dbadmin_fixture_entries",
    columns: &[model::Column::required("id", "integer")],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[],
    indexes: &[],
};
const TYPED_ROWS: model::Model = model::Model {
    table: "dbadmin_fixture_typed_rows",
    columns: &[
        model::Column::required("id", "integer"),
        model::Column::optional("amount", r#""dbadmin fixture positive""#),
        model::Column::required("payload", r#""dbadmin fixture valid record""#),
        model::Column::optional(
            "sort_key",
            r#"text COLLATE "dbadmin fixture libc collation""#,
        ),
    ],
    ..TABLE
};
const STAGE: model::Enum = model::Enum {
    name: "dbadmin fixture stage",
    values: &["queued", "done"],
    replacements: None,
};
const POSITIVE: model::Object = model::Object::domain(
    "dbadmin fixture positive",
    model::Domain::new("integer")
        .default("3")
        .not_null()
        .checks(&[("positive_amount", "VALUE > 0")]),
);
const UPDATED_POSITIVE: model::Object = model::Object::domain(
    "dbadmin fixture positive",
    model::Domain::new("integer")
        .default("4")
        .not_null()
        .checks(&[("positive_amount", "VALUE > 0")]),
);
const LABEL: model::Object = model::Object::domain(
    "dbadmin fixture label type",
    model::Domain::new("varchar(32)")
        .collate(r#""dbadmin fixture case folding""#)
        .checks(&[("label_not_blank", "char_length(VALUE) > 0")]),
);
const RECORD: model::Object = model::Object::composite(
    "dbadmin fixture record type",
    &[
        model::CompositeAttribute::new("amount", r#""dbadmin fixture positive""#),
        model::CompositeAttribute::new("stage", r#""dbadmin fixture stage""#),
        model::CompositeAttribute::new("label", r#""dbadmin fixture label type""#)
            .collate(r#""dbadmin fixture binary collation""#),
    ],
);
const VALID_RECORD: model::Object = model::Object::domain(
    "dbadmin fixture valid record",
    model::Domain::new(r#""dbadmin fixture record type""#)
        .not_null()
        .checks(&[("stage_present", "(VALUE).stage IS NOT NULL")]),
);
const CASE_FOLDING: model::Object = model::Object::collation(
    "dbadmin fixture case folding",
    model::Collation::Icu {
        locale: "und-u-ks-level2",
        deterministic: false,
        rules: None,
    },
);
const BINARY_COLLATION: model::Object = model::Object::collation(
    "dbadmin fixture binary collation",
    model::Collation::Builtin(model::BuiltinLocale::CUtf8),
);
const LIBC_COLLATION: model::Object = model::Object::collation(
    "dbadmin fixture libc collation",
    model::Collation::Libc {
        lc_collate: "C",
        lc_ctype: "C",
    },
);
const CACHE_QUERY: &str = "SELECT id, (payload).label AS label FROM dbadmin_fixture_typed_rows;";
const CACHE: model::Object = model::Object::materialized_view(
    "dbadmin_fixture_model_cache",
    CACHE_QUERY,
    model::MaterializedPopulation::Populated,
);
const COLD_CACHE: model::Object = model::Object::materialized_view(
    "dbadmin_fixture_cold_cache",
    CACHE_QUERY,
    model::MaterializedPopulation::Unpopulated,
);
const WARMED_CACHE: model::Object = model::Object::materialized_view(
    "dbadmin_fixture_cold_cache",
    CACHE_QUERY,
    model::MaterializedPopulation::Populated,
);
const TABLE_WITH_DEFAULT: model::Model = model::Model {
    columns: &[
        model::Column::required("id", "integer"),
        model::Column::required("fixture_default", "integer")
            .default_after_objects(r#""dbadmin fixture next"(8)"#),
    ],
    indexes: &[model::Index::new(
        "dbadmin_fixture_entry_default",
        &["fixture_default"],
    )],
    ..TABLE
};
const DEFAULT_ROWS: model::Model = model::Model {
    table: "dbadmin_fixture_default_rows",
    columns: &[
        model::Column::required("id", "integer"),
        model::Column::required("fixture_default", "integer")
            .default_after_objects(r#""dbadmin fixture next"(7)"#),
    ],
    ..TABLE
};
const UNRESOLVED_DEFAULT: model::Model = model::Model {
    table: "dbadmin_fixture_unresolved_default",
    columns: &[
        model::Column::required("id", "integer"),
        model::Column::required("fixture_default", "integer")
            .default_after_objects(r#""dbadmin fixture next"(8::bigint)"#),
    ],
    ..TABLE
};
const DEFAULT_PROVIDER: model::Object = model::Object::function(
    "dbadmin fixture next",
    "integer",
    "(entry integer) RETURNS integer LANGUAGE sql STABLE BEGIN ATOMIC
         SELECT coalesce(max(id), 0) + entry FROM dbadmin_fixture_default_rows;
     END",
);
const UPDATED_DEFAULT_PROVIDER: model::Object = model::Object::function(
    "dbadmin fixture next",
    "integer",
    "(entry integer) RETURNS integer LANGUAGE sql STABLE BEGIN ATOMIC
         SELECT coalesce(max(id), 0) + entry + 100 FROM dbadmin_fixture_default_rows;
     END",
);

const VIEW: model::Object = model::Object::view(
    "dbadmin fixture entry view",
    r#"SELECT id, "dbadmin fixture label"(id) AS label FROM dbadmin_fixture_entries"#,
);
const FUNCTION: model::Object = model::Object::function(
    "dbadmin fixture label",
    "integer",
    "(entry integer) RETURNS text LANGUAGE sql IMMUTABLE RETURN 'v1:' || entry::text",
);
const UPDATED_FUNCTION: model::Object = model::Object::function(
    "dbadmin fixture label",
    "integer",
    "(entry integer) RETURNS text LANGUAGE sql IMMUTABLE RETURN 'v2:' || entry::text",
);
const EXTENSION_OVERLOAD: model::Object = model::Object::function(
    "dbadmin fixture label",
    "vector",
    "(entry public.vector) RETURNS text LANGUAGE sql IMMUTABLE RETURN 'extension:' || entry::text",
);
const INVALID_FUNCTION: model::Object = model::Object::function(
    "dbadmin fixture label",
    "integer",
    "(entry text) RETURNS text LANGUAGE sql IMMUTABLE RETURN entry",
);
const SWAPPED_INVALID_FUNCTION: model::Object = model::Object::function(
    "dbadmin fixture label",
    "text",
    "(entry integer) RETURNS text LANGUAGE sql IMMUTABLE RETURN entry::text",
);
const PROCEDURE: model::Object = model::Object::procedure(
    "dbadmin fixture record",
    "integer",
    "(entry integer) LANGUAGE sql BEGIN ATOMIC INSERT INTO dbadmin_fixture_entries VALUES (entry); END",
);

static MODULE: Module = Module {
    models: &[&TABLE, &DEFAULT_ROWS],
    objects: &[&VIEW],
    ..Module::new("test.model_objects")
};
static TYPES_AND_CACHE: Module = Module {
    models: &[&TYPED_ROWS],
    enums: &[&STAGE],
    // Both layers of types depend on definitions later in the module.
    objects: &[
        &VALID_RECORD,
        &RECORD,
        &POSITIVE,
        &LABEL,
        &CACHE,
        &COLD_CACHE,
        &CASE_FOLDING,
        &BINARY_COLLATION,
        &LIBC_COLLATION,
    ],
    ..Module::new("test.model_types")
};
static WARM_CACHE: Module = Module {
    objects: &[
        &VALID_RECORD,
        &RECORD,
        &UPDATED_POSITIVE,
        &LABEL,
        &CACHE,
        &WARMED_CACHE,
        &CASE_FOLDING,
        &BINARY_COLLATION,
        &LIBC_COLLATION,
    ],
    ..TYPES_AND_CACHE
};
static ROUTINES: Module = Module {
    objects: &[
        &PROCEDURE,
        &FUNCTION,
        &EXTENSION_OVERLOAD,
        &DEFAULT_PROVIDER,
    ],
    ..Module::new("test.model_routines")
};
static UPDATE: Module = Module {
    objects: &[
        &UPDATED_FUNCTION,
        &PROCEDURE,
        &EXTENSION_OVERLOAD,
        &UPDATED_DEFAULT_PROVIDER,
    ],
    ..Module::new("test.model_routines")
};
static UPDATED_MODULE: Module = Module {
    models: &[&TABLE_WITH_DEFAULT, &DEFAULT_ROWS],
    ..MODULE
};
static INVALID: Module = Module {
    objects: &[&INVALID_FUNCTION, &SWAPPED_INVALID_FUNCTION],
    ..Module::new("test.bad_identity")
};
static INVALID_DEFAULT: Module = Module {
    models: &[&UNRESOLVED_DEFAULT],
    ..Module::new("test.bad_default")
};
static DUPLICATE: Module = Module {
    objects: &[&FUNCTION],
    ..Module::new("test.duplicate_identity")
};

const COUNTER_ID: model::Column = model::Column::required("id", "smallint")
    .default(r#"nextval('"dbadmin fixture ticket.seq"'::regclass)"#);
const COUNTER_TABLE: model::Model = model::Model {
    table: "dbadmin_fixture_counters",
    columns: &[
        COUNTER_ID,
        model::Column::required("weight", "integer")
            .generated("GENERATED ALWAYS AS (id * 2) STORED"),
    ],
    ..TABLE
};
const UPDATED_COUNTER_TABLE: model::Model = model::Model {
    columns: &[
        COUNTER_ID,
        model::Column::required("weight", "integer")
            .generated("GENERATED ALWAYS AS (id * 3) STORED"),
    ],
    ..COUNTER_TABLE
};
const TICKET: model::Object = model::Object::sequence(
    "dbadmin fixture ticket.seq",
    model::Sequence::new(model::SequenceType::SmallInt)
        .increment(2)
        .minimum(10)
        .maximum(100)
        .start(41)
        .owned_by("dbadmin_fixture_counters", "id"),
);
const UPDATED_TICKET: model::Object = model::Object::sequence(
    "dbadmin fixture ticket.seq",
    model::Sequence::new(model::SequenceType::SmallInt)
        .increment(3)
        .minimum(10)
        .maximum(100)
        .start(71)
        .owned_by("dbadmin_fixture_counters", "id"),
);
const COUNTDOWN: model::Object = model::Object::sequence(
    "dbadmin fixture countdown",
    model::Sequence::new(model::SequenceType::BigInt)
        .increment(-3)
        .cache(2)
        .cycle(),
);
const TICKET_VIEW: model::Object = model::Object::materialized_view(
    "dbadmin_fixture_ticket_view",
    r#"SELECT '"dbadmin fixture ticket.seq"'::regclass AS sequence"#,
    model::MaterializedPopulation::Populated,
);
const UNMANAGED_SEQUENCE: model::Object = model::Object::sequence(
    "dbadmin_external_sequence",
    model::Sequence::new(model::SequenceType::Integer),
);
static SEQUENCES: Module = Module {
    models: &[&COUNTER_TABLE],
    objects: &[&TICKET, &COUNTDOWN, &TICKET_VIEW],
    ..Module::new("test.model_sequences")
};
static UPDATED_SEQUENCES: Module = Module {
    models: &[&UPDATED_COUNTER_TABLE],
    objects: &[&UPDATED_TICKET, &COUNTDOWN, &TICKET_VIEW],
    ..SEQUENCES
};
static SEQUENCE_COLLISION: Module = Module {
    objects: &[&UNMANAGED_SEQUENCE],
    ..Module::new("test.sequence_collision")
};

const TRIGGER_SOURCE: model::Model = model::Model {
    table: "dbadmin_fixture_triggered_rows",
    columns: &[
        model::Column::required("id", "integer"),
        model::Column::required("payload", "text"),
    ],
    ..TABLE
};
const TRIGGER_SECONDARY: model::Model = model::Model {
    table: "dbadmin_fixture_other_triggered_rows",
    ..TRIGGER_SOURCE
};
const TRIGGER_HANDLER: model::Object = model::Object::function(
    "dbadmin fixture annotate",
    "",
    r#"() RETURNS trigger LANGUAGE plpgsql AS $$
       BEGIN
           IF TG_WHEN = 'AFTER' THEN
               IF length(NEW.payload) < 3 THEN
                   RAISE check_violation USING MESSAGE = 'Payload is too short';
               END IF;
               RETURN NULL;
           END IF;
           NEW.payload := NEW.payload || ':' || TG_ARGV[0];
           PERFORM nextval('public.model_object_fixture_shadow_activity');
           RETURN NEW;
       END $$"#,
);
const PRIMARY_TRIGGER: model::Object = model::Object::trigger(
    "stamp, note",
    model::Trigger::new(
        TRIGGER_SOURCE.table,
        model::TriggerTiming::Before,
        "INSERT",
        r#"FOR EACH ROW WHEN (NEW.id > 0) EXECUTE FUNCTION "dbadmin fixture annotate"('owned')"#,
    )
    .mode(model::TriggerMode::Always),
);
const SECONDARY_TRIGGER: model::Object = model::Object::trigger(
    "stamp, note",
    model::Trigger::new(
        TRIGGER_SECONDARY.table,
        model::TriggerTiming::Before,
        "INSERT",
        r#"FOR EACH ROW EXECUTE FUNCTION "dbadmin fixture annotate"('disabled')"#,
    )
    .mode(model::TriggerMode::Disabled),
);
const PAYLOAD_CONSTRAINT: model::Object = model::Object::trigger(
    "payload length",
    model::Trigger::new(
        TRIGGER_SECONDARY.table,
        model::TriggerTiming::After,
        "INSERT",
        r#"DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION "dbadmin fixture annotate"()"#,
    )
    .constraint(),
);
static TRIGGER_TABLES: Module = Module {
    models: &[&TRIGGER_SOURCE, &TRIGGER_SECONDARY],
    ..Module::new("test.model_triggers")
};
static DECLARED_TRIGGERS: Module = Module {
    objects: &[
        &PRIMARY_TRIGGER,
        &SECONDARY_TRIGGER,
        &PAYLOAD_CONSTRAINT,
        &TRIGGER_HANDLER,
    ],
    ..TRIGGER_TABLES
};

#[test]
fn module_ownership_rejects_duplicate_routine_identity() {
    let error = catalogue([&ROUTINES, &DUPLICATE])
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("test.model_routines") && error.contains("test.duplicate_identity"));
}

#[tokio::test]
#[ignore = "requires an empty disposable PostgreSQL database named dbadmin_model_objects_test"]
async fn declared_objects_converge_on_postgresql() {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.database.name, "dbadmin_model_objects_test");
    let pool = database::pool(&settings.database);
    let mut connection = pool.acquire().await.unwrap();
    let empty: bool =
        sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM pg_tables WHERE schemaname = 'public')")
            .fetch_one(&mut *connection)
            .await
            .unwrap();
    assert!(empty, "use an empty disposable database");
    super::reference_tests::compare_compilers(&mut connection).await;

    sqlx::raw_sql(
        r#"
        CREATE FUNCTION public."dbadmin fixture label"(entry text) RETURNS text
            LANGUAGE sql IMMUTABLE RETURN 'external:' || entry;
        CREATE FUNCTION public."dbadmin fixture next"(entry bigint) RETURNS integer
            LANGUAGE sql IMMUTABLE RETURN -999;
        CREATE VIEW public.dbadmin_untouched_view AS
            SELECT public."dbadmin fixture label"('untouched'::text) AS label;
        CREATE TYPE public.dbadmin_external_pair AS (label text);
        CREATE MATERIALIZED VIEW public.dbadmin_external_cache AS SELECT 'external-cache'::text AS label;
        CREATE COLLATION public.dbadmin_external_collation (provider = builtin, locale = 'C');
        COMMENT ON COLLATION public.dbadmin_external_collation IS 'external collation';
        CREATE SEQUENCE public.model_object_fixture_shadow_activity;
        CREATE FUNCTION public.model_object_fixture_observe_shadow() RETURNS event_trigger
            LANGUAGE plpgsql AS $$
            BEGIN
                IF tg_event = 'ddl_command_start' THEN
                    PERFORM nextval('public.model_object_fixture_shadow_activity');
                ELSIF EXISTS (SELECT FROM pg_event_trigger_ddl_commands()
                              WHERE schema_name ~ '^dbadmin_rust_[0-9a-f]{32}$') THEN
                    PERFORM nextval('public.model_object_fixture_shadow_activity');
                END IF;
            END;
            $$;
        CREATE EVENT TRIGGER model_object_fixture_shadow_activity ON ddl_command_end
            WHEN TAG IN ('CREATE TABLE')
            EXECUTE FUNCTION public.model_object_fixture_observe_shadow();
        "#,
    )
    .execute(&mut *connection)
    .await
    .unwrap();
    // The dependant view is registered before either overload or the procedure.
    let first = catalogue(ACTIVE.iter().chain([&MODULE, &ROUTINES, &TYPES_AND_CACHE])).unwrap();
    let target = model_ddl_from(&mut connection, &first).await.unwrap();
    let exported = serde_json::to_string(&target).unwrap();
    assert!(exported.contains("CREATE OR REPLACE FUNCTION public."));
    assert!(exported.contains(r#""default_after_objects":true"#));
    assert!(!exported.contains("dbadmin_rust_") && !exported.contains("dbadmin_untouched_view"));
    assert!(
        !exported.contains("dbadmin_external_pair") && !exported.contains("dbadmin_external_cache")
    );
    assert!(!exported.contains("dbadmin_external_collation"));
    assert!(exported.contains(r#""materialized_unpopulated":true"#));
    let initial_diff = ddl::reconcile_json(&mut connection, &target, false, false, None, crate::modules::database::WRITES)
        .await
        .unwrap();
    assert!(initial_diff.blockers.is_empty() && !initial_diff.is_empty());
    rehearse_typed_objects(&mut connection, &exported).await;

    let preview = synchronize_catalogue(&pool, &settings, "test", true, &first)
        .await
        .unwrap();
    assert_eq!(preview.verdict, "converged", "{:?}", preview.issues);
    assert!(preview.schema_changed);
    let applied = synchronize_catalogue(&pool, &settings, "test", false, &first)
        .await
        .unwrap();
    assert_eq!(applied.verdict, "converged", "{:?}", applied.issues);
    assert_no_simulated_ddl(&mut connection).await;
    sqlx::query(
        "CREATE EVENT TRIGGER model_object_fixture_extension_activity ON ddl_command_start
         WHEN TAG IN ('CREATE EXTENSION') EXECUTE FUNCTION public.model_object_fixture_observe_shadow()",
    )
    .execute(&mut *connection)
    .await
    .unwrap();
    seed_typed_objects(&mut connection).await;
    let collation_oid = check_collations(&mut connection).await;
    for (id, expected) in [(10, 7), (20, 17)] {
        let value: i32 = sqlx::query_scalar(
            "INSERT INTO public.dbadmin_fixture_default_rows(id) VALUES ($1) RETURNING fixture_default",
        )
        .bind(id)
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        assert_eq!(value, expected);
    }
    sqlx::raw_sql(
        r#"
        CALL public."dbadmin fixture record"(7);
        CREATE VIEW public.dbadmin_external_consumer AS SELECT label
            FROM public."dbadmin fixture entry view";
        "#,
    )
    .execute(&mut *connection)
    .await
    .unwrap();
    let current: String = sqlx::query_scalar("SELECT label FROM public.dbadmin_external_consumer")
        .fetch_one(&mut *connection)
        .await
        .unwrap();
    assert_eq!(current, "v1:7");
    let unchanged = synchronize_catalogue(&pool, &settings, "test", false, &first)
        .await
        .unwrap();
    assert_eq!(unchanged.verdict, "converged", "{:?}", unchanged.issues);
    assert!(!unchanged.schema_changed);
    assert_no_simulated_ddl(&mut connection).await;
    sqlx::raw_sql(
        "DROP EVENT TRIGGER model_object_fixture_extension_activity;
         DROP EVENT TRIGGER model_object_fixture_shadow_activity;",
    )
    .execute(&mut *connection)
    .await
    .unwrap();

    let domain_identity: i64 =
        sqlx::query_scalar(r#"SELECT 'public."dbadmin fixture positive"'::regtype::oid::bigint"#)
            .fetch_one(&mut *connection)
            .await
            .unwrap();
    let updated = catalogue(ACTIVE.iter().chain([&UPDATED_MODULE, &UPDATE, &WARM_CACHE])).unwrap();
    let applied = synchronize_catalogue(&pool, &settings, "test", false, &updated)
        .await
        .unwrap();
    assert_eq!(applied.verdict, "converged", "{:?}", applied.issues);
    assert!(applied.schema_changed);
    let (unchanged_domain, stored_amount): (bool, i32) = sqlx::query_as(
        r#"SELECT pg_typeof(amount)::oid::bigint = $1, amount::integer
           FROM public.dbadmin_fixture_typed_rows WHERE id = 1"#,
    )
    .bind(domain_identity)
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert!(unchanged_domain);
    assert_eq!(stored_amount, 3);
    let mut rehearsal = connection.begin().await.unwrap();
    let new_amount: i32 = sqlx::query_scalar(
        "INSERT INTO public.dbadmin_fixture_typed_rows(id, payload)
         SELECT 2, payload FROM public.dbadmin_fixture_typed_rows WHERE id = 1
         RETURNING amount::integer",
    )
    .fetch_one(&mut *rehearsal)
    .await
    .unwrap();
    rehearsal.rollback().await.unwrap();
    assert_eq!(new_amount, 4);
    let target = model_ddl_from(&mut connection, &updated).await.unwrap();
    recheck_definitions(&mut connection, &target).await;
    check_typed_objects(&mut connection).await;
    assert_eq!(check_collations(&mut connection).await, collation_oid);

    // Replay the serialized model target through the ordinary JSON DDL entry point.
    // The added column must see the replacement routine while backfilling row 7.
    sqlx::raw_sql(
        r#"
        ALTER TABLE public.dbadmin_fixture_entries DROP COLUMN fixture_default;
        CREATE OR REPLACE FUNCTION public."dbadmin fixture next"(entry integer) RETURNS integer
            LANGUAGE sql STABLE RETURN -1;
        "#,
    )
    .execute(&mut *connection)
    .await
    .unwrap();
    let target: ddl::Ddl = serde_json::from_slice(&serde_json::to_vec(&target).unwrap()).unwrap();
    let replayed = ddl::reconcile_json(&mut connection, &target, true, false, None, crate::modules::database::WRITES)
        .await
        .unwrap();
    assert!(replayed.blockers.is_empty() && !replayed.is_empty());
    recheck_definitions(&mut connection, &target).await;
    check_typed_objects(&mut connection).await;
    assert_eq!(check_collations(&mut connection).await, collation_oid);
    check_collation_compatibility(&mut connection, &target).await;

    let invalid = catalogue(ACTIVE.iter().chain([&INVALID])).unwrap();
    let error = model_ddl_from(&mut connection, &invalid)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("test.bad_identity") && error.contains("(integer)"));
    let rejected = synchronize_catalogue(&pool, &settings, "test", false, &invalid)
        .await
        .unwrap();
    assert_eq!(rejected.verdict, "fatal");
    assert!(
        rejected
            .issues
            .iter()
            .any(|issue| issue.contains("test.bad_identity"))
    );
    recheck_definitions(&mut connection, &target).await;

    // The bigint overload exists in live public, but the model compiler
    // must not accidentally use it as a dependency in the scratch schema.
    let unresolved =
        catalogue(
            ACTIVE
                .iter()
                .chain([&UPDATED_MODULE, &UPDATE, &WARM_CACHE, &INVALID_DEFAULT]),
        )
        .unwrap();
    let rejected = synchronize_catalogue(&pool, &settings, "test", false, &unresolved)
        .await
        .unwrap();
    assert_eq!(rejected.verdict, "fatal");
    assert!(rejected.issues.iter().any(|issue| {
        issue.contains("dbadmin_fixture_unresolved_default.fixture_default")
            && issue.contains("SQLSTATE 42883")
    }));
    let absent: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.dbadmin_fixture_unresolved_default') IS NULL",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert!(absent);
    recheck_definitions(&mut connection, &target).await;
    Box::pin(check_declared_sequences(&pool, &settings, &mut connection)).await;
    Box::pin(check_declared_triggers(&pool, &settings, &mut connection)).await;
    Box::pin(super::row_security_tests::check(&pool, &settings, &mut connection)).await;
    Box::pin(check_declared_column_options(&pool, &settings, &mut connection)).await;
}

async fn check_declared_column_options(
    pool: &sqlx::PgPool,
    settings: &Settings,
    connection: &mut sqlx::PgConnection,
) {
    const TUNED: model::Model = model::Model {
        table: "dbadmin_fixture_column_options",
        columns: &[
            model::Column::required("id", "integer"),
            model::Column::required("payload", "text")
                .storage(model::ColumnStorage::External)
                .compression(model::ColumnCompression::Pglz)
                .statistics_target(75)
                .planner_options(&[("n_distinct", Some("7"))]),
        ],
        ..TABLE
    };
    const RESET: model::Model = model::Model {
        columns: &[
            model::Column::required("id", "integer"),
            model::Column::required("payload", "text")
                .storage(model::ColumnStorage::Default)
                .statistics_target(-1)
                .planner_options(&[("n_distinct", None)]),
        ],
        ..TUNED
    };
    static TUNED_MODULE: Module = Module {
        models: &[&TUNED],
        ..Module::new("test.column_options")
    };
    static RESET_MODULE: Module = Module {
        models: &[&RESET],
        ..Module::new("test.column_options")
    };
    let catalogue = catalogue(ACTIVE.iter().chain([&TUNED_MODULE])).unwrap();
    let target = model_ddl_from(connection, &catalogue).await.unwrap();
    let json = serde_json::to_value(&target).unwrap();
    let path = "/schemas/public/tables/dbadmin_fixture_column_options/columns/1/options";
    assert_eq!(json.pointer(path), Some(&serde_json::json!({
        "storage": "external", "compression": "pglz", "statistics_target": 75,
        "planner_options": { "n_distinct": "7" }
    })));
    let applied = synchronize_catalogue(pool, settings, "test", false, &catalogue).await.unwrap();
    assert_eq!(applied.verdict, "converged", "{:?}", applied.issues);
    assert!(applied.schema_changed);
    sqlx::raw_sql("INSERT INTO public.dbadmin_fixture_column_options VALUES (1, 'stored');
        ALTER TABLE ONLY public.dbadmin_fixture_column_options ALTER COLUMN payload
        SET (n_distinct_inherited=17);")
        .execute(&mut *connection).await.unwrap();
    let stable = synchronize_catalogue(pool, settings, "test", false, &catalogue).await.unwrap();
    assert_eq!(stable.verdict, "converged", "{:?}", stable.issues);
    assert!(!stable.schema_changed);

    let reset = super::catalogue(ACTIVE.iter().chain([&RESET_MODULE])).unwrap();
    let target = model_ddl_from(connection, &reset).await.unwrap();
    let json = serde_json::to_value(&target).unwrap();
    assert_eq!(json.pointer(path), Some(&serde_json::json!({
        "storage": "default", "statistics_target": -1, "planner_options": { "n_distinct": null }
    })));
    let applied = synchronize_catalogue(pool, settings, "test", false, &reset).await.unwrap();
    assert_eq!(applied.verdict, "converged", "{:?}", applied.issues);
    assert!(applied.schema_changed);
    let state: (String, String, Option<i16>, Option<String>, String, String) = sqlx::query_as(
        "SELECT attstorage::text, attcompression::text, attstattarget,
                (SELECT option_value FROM pg_options_to_table(attoptions) WHERE option_name = 'n_distinct'),
                (SELECT option_value FROM pg_options_to_table(attoptions) WHERE option_name = 'n_distinct_inherited'),
                (SELECT payload FROM public.dbadmin_fixture_column_options WHERE id = 1)
         FROM pg_attribute WHERE attrelid = 'public.dbadmin_fixture_column_options'::regclass
           AND attname = 'payload'",
    ).fetch_one(&mut *connection).await.unwrap();
    assert_eq!(state, ("x".into(), "p".into(), None, None, "17".into(), "stored".into()));
    let stable = synchronize_catalogue(pool, settings, "test", false, &reset).await.unwrap();
    assert_eq!(stable.verdict, "converged", "{:?}", stable.issues);
    assert!(!stable.schema_changed);
}

async fn check_declared_sequences(
    pool: &sqlx::PgPool,
    settings: &Settings,
    connection: &mut sqlx::PgConnection,
) {
    sqlx::raw_sql(
        "CREATE TABLE public.dbadmin_external_counter (id integer);
         CREATE SEQUENCE public.dbadmin_external_sequence AS integer
         OWNED BY public.dbadmin_external_counter.id;",
    )
    .execute(&mut *connection)
    .await
    .unwrap();
    let first = catalogue(ACTIVE.iter().chain([&SEQUENCES])).unwrap();
    let exported = model_ddl_from(connection, &first).await.unwrap();
    let encoded = serde_json::to_string(&exported).unwrap();
    assert!(!encoded.contains("dbadmin_rust_") && !encoded.contains("dbadmin_external_sequence"));
    let mut rehearsal = connection.begin().await.unwrap();
    let target: ddl::Ddl = serde_json::from_str(&encoded).unwrap();
    let applied = ddl::reconcile_json(&mut rehearsal, &target, true, false, None, crate::modules::database::WRITES)
        .await
        .unwrap();
    assert!(applied.blockers.is_empty() && !applied.is_empty());
    let owner: bool = sqlx::query_scalar(
        r#"SELECT pg_get_serial_sequence('public.dbadmin_fixture_counters', 'id')::regclass
            = 'public."dbadmin fixture ticket.seq"'::regclass"#,
    )
    .fetch_one(&mut *rehearsal)
    .await
    .unwrap();
    assert!(owner);
    let countdown: i64 = sqlx::query_scalar(
        r#"SELECT nextval('public."dbadmin fixture countdown"'::regclass)"#,
    )
    .fetch_one(&mut *rehearsal)
    .await
    .unwrap();
    assert_eq!(countdown, -1);
    assert!(
        ddl::reconcile_json(&mut rehearsal, &target, true, false, None, crate::modules::database::WRITES)
            .await
            .unwrap()
            .is_empty()
    );
    rehearsal.rollback().await.unwrap();

    let installed = synchronize_catalogue(pool, settings, "test", false, &first)
        .await
        .unwrap();
    assert_eq!(installed.verdict, "converged", "{:?}", installed.issues);
    let insert = "INSERT INTO public.dbadmin_fixture_counters DEFAULT VALUES RETURNING id, weight";
    let first_entry: (i16, i32) = sqlx::query_as(insert)
        .fetch_one(&mut *connection)
        .await
        .unwrap();
    assert_eq!(first_entry, (41, 82));
    let sequence_oid: i64 =
        sqlx::query_scalar(r#"SELECT 'public."dbadmin fixture ticket.seq"'::regclass::oid::bigint"#)
            .fetch_one(&mut *connection)
            .await
            .unwrap();

    let view_oid: i64 = sqlx::query_scalar(
        "SELECT 'public.dbadmin_fixture_ticket_view'::regclass::oid::bigint",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    sqlx::query(r#"ALTER SEQUENCE public."dbadmin fixture ticket.seq" RENAME TO "fixture legacy ticket""#)
        .execute(&mut *connection)
        .await
        .unwrap();
    let updated = catalogue(ACTIVE.iter().chain([&UPDATED_SEQUENCES])).unwrap();
    let installed = synchronize_catalogue(pool, settings, "test", false, &updated)
        .await
        .unwrap();
    assert_eq!(installed.verdict, "converged", "{:?}", installed.issues);
    assert!(installed.schema_changed);
    let current: (i64, i64, i64) = sqlx::query_as(
        r#"SELECT seqrelid::bigint, seqstart, seqincrement FROM pg_sequence
           WHERE seqrelid = 'public."dbadmin fixture ticket.seq"'::regclass"#,
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert_eq!(current, (sequence_oid, 71, 3));
    let view_identity: (i64, i64) = sqlx::query_as(
        "SELECT 'public.dbadmin_fixture_ticket_view'::regclass::oid::bigint, sequence::oid::bigint
         FROM public.dbadmin_fixture_ticket_view",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert_eq!(view_identity, (view_oid, sequence_oid));
    let stored_weight: i32 =
        sqlx::query_scalar("SELECT weight FROM public.dbadmin_fixture_counters WHERE id = 41")
            .fetch_one(&mut *connection)
            .await
            .unwrap();
    assert_eq!(stored_weight, 123);
    let next_entry: (i16, i32) = sqlx::query_as(insert)
        .fetch_one(&mut *connection)
        .await
        .unwrap();
    assert_eq!(next_entry, (44, 132));
    let replayed = synchronize_catalogue(pool, settings, "test", false, &updated)
        .await
        .unwrap();
    assert_eq!(replayed.verdict, "converged", "{:?}", replayed.issues);
    assert!(!replayed.schema_changed);

    let collision = catalogue(ACTIVE.iter().chain([&SEQUENCE_COLLISION])).unwrap();
    let rejected = synchronize_catalogue(pool, settings, "test", false, &collision)
        .await
        .unwrap();
    assert_eq!(rejected.verdict, "fatal");
    assert!(rejected.issues.iter().any(|issue| {
        issue.contains("belongs to a column outside the Rust model catalogue")
            && issue.contains("dbadmin_external_sequence")
    }));
    let owner: bool = sqlx::query_scalar(
        "SELECT pg_get_serial_sequence('public.dbadmin_external_counter', 'id')::regclass
            = 'public.dbadmin_external_sequence'::regclass",
    )
    .fetch_one(connection)
    .await
    .unwrap();
    assert!(owner);
}

async fn check_declared_triggers(
    pool: &sqlx::PgPool,
    settings: &Settings,
    connection: &mut sqlx::PgConnection,
) {
    let tables_only = catalogue(ACTIVE.iter().chain([&TRIGGER_TABLES])).unwrap();
    let installed = synchronize_catalogue(pool, settings, "test", false, &tables_only)
        .await
        .unwrap();
    assert_eq!(installed.verdict, "converged", "{:?}", installed.issues);
    sqlx::raw_sql(
        r#"
        CREATE FUNCTION public.dbadmin_external_trigger_handler() RETURNS trigger
            LANGUAGE plpgsql AS $$ BEGIN NEW.payload := NEW.payload || ':external'; RETURN NEW; END $$;
        CREATE TRIGGER unmanaged BEFORE INSERT ON public.dbadmin_fixture_triggered_rows
            FOR EACH ROW EXECUTE FUNCTION public.dbadmin_external_trigger_handler();
        CREATE POLICY unmanaged ON public.dbadmin_fixture_triggered_rows USING (id > 0);
        "#,
    )
    .execute(&mut *connection)
    .await
    .unwrap();
    let external_sql = "SELECT
        (SELECT oid::bigint FROM pg_trigger WHERE tgrelid = 'public.dbadmin_fixture_triggered_rows'::regclass
            AND tgname = 'unmanaged' AND tgenabled = 'O'),
        (SELECT oid::bigint FROM pg_policy WHERE polrelid = 'public.dbadmin_fixture_triggered_rows'::regclass
            AND polname = 'unmanaged')";
    let external_identity: (i64, i64) = sqlx::query_as(external_sql)
        .fetch_one(&mut *connection)
        .await
        .unwrap();

    // Even an empty list of declared triggers must override table dependencies.
    let without_triggers = model_ddl_from(connection, &tables_only).await.unwrap();
    let json = serde_json::to_string(&without_triggers).unwrap();
    assert!(json.contains(r#""table_dependencies":true"#));
    let without_triggers: ddl::Ddl = serde_json::from_str(&json).unwrap();
    assert!(
        ddl::reconcile_json(connection, &without_triggers, true, true, None, crate::modules::database::WRITES)
            .await
            .unwrap()
            .is_empty()
    );

    sqlx::query(
        "CREATE EVENT TRIGGER model_trigger_fixture_compile_watch ON ddl_command_start
         WHEN TAG IN ('CREATE TRIGGER') EXECUTE FUNCTION public.model_object_fixture_observe_shadow()",
    )
    .execute(&mut *connection)
    .await
    .unwrap();
    let declared = catalogue(ACTIVE.iter().chain([&DECLARED_TRIGGERS])).unwrap();
    let target = model_ddl_from(connection, &declared).await.unwrap();
    let json = serde_json::to_string(&target).unwrap();
    assert!(!json.contains("dbadmin_rust_") && !json.contains("dbadmin_external_trigger_handler"));
    let target: ddl::Ddl = serde_json::from_str(&json).unwrap();
    let preview = synchronize_catalogue(pool, settings, "test", true, &declared)
        .await
        .unwrap();
    assert_eq!(preview.verdict, "converged", "{:?}", preview.issues);
    assert!(preview.schema_changed);
    assert_no_simulated_ddl(connection).await;
    sqlx::query("DROP EVENT TRIGGER model_trigger_fixture_compile_watch")
        .execute(&mut *connection)
        .await
        .unwrap();

    let modes_sql = "SELECT array_agg(tgenabled::text ORDER BY tgrelid::regclass::text)
        FROM pg_trigger WHERE tgname = 'stamp, note' AND tgrelid IN (
            'public.dbadmin_fixture_triggered_rows'::regclass,
            'public.dbadmin_fixture_other_triggered_rows'::regclass
        )";
    let mut rehearsal = connection.begin().await.unwrap();
    let applied = ddl::reconcile_json(&mut rehearsal, &target, true, true, None, crate::modules::database::WRITES)
        .await
        .unwrap();
    assert!(applied.blockers.is_empty() && !applied.is_empty(), "{applied:?}");
    let modes: Vec<String> = sqlx::query_scalar(modes_sql)
        .fetch_one(&mut *rehearsal)
        .await
        .unwrap();
    assert_eq!(modes, ["D", "A"]);
    rehearsal.rollback().await.unwrap();

    let installed = synchronize_catalogue(pool, settings, "test", false, &declared)
        .await
        .unwrap();
    assert_eq!(installed.verdict, "converged", "{:?}", installed.issues);
    assert!(installed.schema_changed);
    assert!(
        ddl::reconcile_json(connection, &target, true, true, None, crate::modules::database::WRITES)
            .await
            .unwrap()
            .is_empty()
    );
    let modes: Vec<String> = sqlx::query_scalar(modes_sql)
        .fetch_one(&mut *connection)
        .await
        .unwrap();
    assert_eq!(modes, ["D", "A"]);
    let preserved: (i64, i64) = sqlx::query_as(external_sql)
        .fetch_one(&mut *connection)
        .await
        .unwrap();
    assert_eq!(preserved, external_identity);

    let payload: String = sqlx::query_scalar(
        "INSERT INTO public.dbadmin_fixture_triggered_rows VALUES (1, 'source') RETURNING payload",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert_eq!(payload, "source:owned:external");
    let payload: String = sqlx::query_scalar(
        "INSERT INTO public.dbadmin_fixture_other_triggered_rows VALUES (1, 'secondary') RETURNING payload",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert_eq!(payload, "secondary");
    let mut invalid = connection.begin().await.unwrap();
    sqlx::query("INSERT INTO public.dbadmin_fixture_other_triggered_rows VALUES (2, 'x')")
        .execute(&mut *invalid)
        .await
        .unwrap();
    let error = invalid.commit().await.unwrap_err();
    assert_eq!(
        error.as_database_error().and_then(|error| error.code()).as_deref(),
        Some("23514"),
    );
    let invalid_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM public.dbadmin_fixture_other_triggered_rows WHERE id = 2)",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert!(!invalid_exists);
    let mut replica = connection.begin().await.unwrap();
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *replica)
        .await
        .unwrap();
    let payload: String = sqlx::query_scalar(
        "INSERT INTO public.dbadmin_fixture_triggered_rows VALUES (2, 'replica') RETURNING payload",
    )
    .fetch_one(&mut *replica)
    .await
    .unwrap();
    assert_eq!(payload, "replica:owned");
    replica.rollback().await.unwrap();
}

async fn assert_no_simulated_ddl(connection: &mut sqlx::PgConnection) {
    let unchanged: bool =
        sqlx::query_scalar("SELECT NOT is_called FROM public.model_object_fixture_shadow_activity")
            .fetch_one(connection)
            .await
            .unwrap();
    assert!(
        unchanged,
        "a simulated or redundant CREATE triggered a side effect"
    );
}

async fn rehearse_typed_objects(connection: &mut sqlx::PgConnection, exported: &str) {
    let target: ddl::Ddl = serde_json::from_str(exported).unwrap();
    let mut rehearsal = connection.begin().await.unwrap();
    let plan = ddl::reconcile_json(&mut rehearsal, &target, true, false, None, crate::modules::database::WRITES)
        .await
        .unwrap();
    assert!(plan.blockers.is_empty() && !plan.is_empty());
    let (typed, populated, cold): (bool, bool, bool) = sqlx::query_as(
        r#"SELECT
            (SELECT atttypid = 'public."dbadmin fixture valid record"'::regtype
               FROM pg_attribute WHERE attrelid = 'public.dbadmin_fixture_typed_rows'::regclass
                AND attname = 'payload'),
            (SELECT relispopulated FROM pg_class WHERE oid = 'public.dbadmin_fixture_model_cache'::regclass),
            (SELECT NOT relispopulated FROM pg_class WHERE oid = 'public.dbadmin_fixture_cold_cache'::regclass)"#,
    )
    .fetch_one(&mut *rehearsal)
    .await
    .unwrap();
    assert!(typed && populated && cold);
    let second = ddl::reconcile_json(&mut rehearsal, &target, true, false, None, crate::modules::database::WRITES)
        .await
        .unwrap();
    assert!(second.is_empty(), "{second:?}");
    rehearsal.rollback().await.unwrap();
}

async fn seed_typed_objects(connection: &mut sqlx::PgConnection) {
    let (amount, label): (i32, String) = sqlx::query_as(
        r#"INSERT INTO public.dbadmin_fixture_typed_rows(id, payload)
           VALUES (1, ROW(5, 'queued', 'typed label')::public."dbadmin fixture record type")
           RETURNING amount::integer, (payload).label::text"#,
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert_eq!((amount, label.as_str()), (3, "typed label"));
    let error = sqlx::query(
        "INSERT INTO public.dbadmin_fixture_typed_rows(id, amount, payload)
         SELECT 2, -1, payload FROM public.dbadmin_fixture_typed_rows WHERE id = 1",
    )
    .execute(&mut *connection)
    .await
    .unwrap_err();
    assert_eq!(
        error
            .as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("23514")
    );
    sqlx::raw_sql(
        r#"
        CREATE ROLE model_object_fixture_owner NOLOGIN;
        CREATE ROLE model_object_fixture_reader NOLOGIN;
        GRANT USAGE, CREATE ON SCHEMA public TO model_object_fixture_owner;
        GRANT SELECT ON public.dbadmin_fixture_typed_rows TO model_object_fixture_owner;
        ALTER DOMAIN public."dbadmin fixture positive" OWNER TO model_object_fixture_owner;
        ALTER TYPE public."dbadmin fixture record type" OWNER TO model_object_fixture_owner;
        REVOKE USAGE ON DOMAIN public."dbadmin fixture positive" FROM PUBLIC;
        REVOKE USAGE ON TYPE public."dbadmin fixture record type" FROM PUBLIC;
        GRANT USAGE ON DOMAIN public."dbadmin fixture positive" TO model_object_fixture_reader;
        GRANT USAGE ON TYPE public."dbadmin fixture record type" TO model_object_fixture_reader;
        ALTER COLLATION public."dbadmin fixture case folding" OWNER TO model_object_fixture_owner;
        COMMENT ON COLLATION public."dbadmin fixture case folding" IS 'database collation comment';
        COMMENT ON TABLE public.dbadmin_fixture_typed_rows IS 'database table comment';
        COMMENT ON COLUMN public.dbadmin_fixture_typed_rows.sort_key IS 'database column comment';
        ALTER MATERIALIZED VIEW public.dbadmin_fixture_cold_cache OWNER TO model_object_fixture_owner;
        GRANT SELECT ON public.dbadmin_fixture_cold_cache TO model_object_fixture_reader;
        REFRESH MATERIALIZED VIEW public.dbadmin_fixture_model_cache;
        "#,
    )
    .execute(&mut *connection)
    .await
    .unwrap();
}

async fn check_collations(connection: &mut sqlx::PgConnection) -> i64 {
    let (oid, domain, composite, column, case_insensitive, metadata): (i64, bool, bool, bool, bool, bool) =
        sqlx::query_as(
            r#"SELECT c.oid::bigint,
                (SELECT typcollation = c.oid FROM pg_type
                 WHERE oid = 'public."dbadmin fixture label type"'::regtype),
                (SELECT attcollation = 'public."dbadmin fixture binary collation"'::regcollation
                 FROM pg_attribute WHERE attrelid = 'public."dbadmin fixture record type"'::regclass
                 AND attname = 'label'),
                (SELECT attcollation = 'public."dbadmin fixture libc collation"'::regcollation
                 FROM pg_attribute WHERE attrelid = 'public.dbadmin_fixture_typed_rows'::regclass
                 AND attname = 'sort_key'),
                'typed label'::public."dbadmin fixture label type" =
                    'TYPED LABEL'::public."dbadmin fixture label type",
                pg_get_userbyid(c.collowner) = 'model_object_fixture_owner'
                    AND obj_description(c.oid, 'pg_collation') = 'database collation comment'
                    AND obj_description('public.dbadmin_fixture_typed_rows'::regclass, 'pg_class') =
                        'database table comment'
                    AND (SELECT col_description(attrelid, attnum) = 'database column comment'
                         FROM pg_attribute WHERE attrelid = 'public.dbadmin_fixture_typed_rows'::regclass
                         AND attname = 'sort_key')
                    AND obj_description('public.dbadmin_external_collation'::regcollation, 'pg_collation') =
                        'external collation'
               FROM pg_collation c WHERE c.oid = 'public."dbadmin fixture case folding"'::regcollation"#,
        )
        .fetch_one(connection)
        .await
        .unwrap();
    assert!(domain && composite && column, "collation bindings changed");
    assert!(case_insensitive, "ICU comparisons should ignore case");
    assert!(metadata, "external catalogue metadata changed");
    oid
}

async fn check_collation_compatibility(connection: &mut sqlx::PgConnection, target: &ddl::Ddl) {
    let mut incompatible = target.clone();
    let collation = incompatible
        .schemas
        .get_mut("public")
        .unwrap()
        .objects
        .values_mut()
        .find(|object| object.name == CASE_FOLDING.name)
        .unwrap();
    let changed = collation
        .definition
        .replace("DETERMINISTIC = false", "DETERMINISTIC = true");
    assert_ne!(collation.definition, changed);
    collation.definition = changed;
    let refused = ddl::reconcile_json(connection, &incompatible, false, false, None, crate::modules::database::WRITES)
        .await
        .unwrap();
    assert!(refused.blockers.iter().any(|message| {
        message.contains("Changing a collation definition needs a migration action")
    }));

    // Historical files can still explicitly clear the catalogue comments.
    let mut legacy = serde_json::to_value(target).unwrap();
    assert_eq!(
        legacy
            .as_object_mut()
            .unwrap()
            .remove("preserve_unspecified_comments"),
        Some(serde_json::Value::Bool(true)),
    );
    let legacy_collation = legacy["schemas"]["public"]["objects"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .find(|object| object["name"] == CASE_FOLDING.name)
        .unwrap();
    assert!(legacy_collation.get("owner").is_none() && legacy_collation.get("comment").is_none());
    legacy_collation["comment"] = serde_json::Value::Null;
    let legacy: ddl::Ddl = serde_json::from_value(legacy).unwrap();
    let mut rehearsal = connection.begin().await.unwrap();
    let applied = ddl::reconcile_json(&mut rehearsal, &legacy, true, false, None, crate::modules::database::WRITES)
        .await
        .unwrap();
    assert!(applied.blockers.is_empty() && !applied.is_empty());
    let removed: bool = sqlx::query_scalar(
        r#"SELECT obj_description('public."dbadmin fixture case folding"'::regcollation, 'pg_collation') IS NULL
            AND obj_description('public.dbadmin_fixture_typed_rows'::regclass, 'pg_class') IS NULL
            AND (SELECT col_description(attrelid, attnum) IS NULL
                 FROM pg_attribute WHERE attrelid = 'public.dbadmin_fixture_typed_rows'::regclass
                 AND attname = 'sort_key')"#,
    )
    .fetch_one(&mut *rehearsal)
    .await
    .unwrap();
    assert!(removed);
    rehearsal.rollback().await.unwrap();
}

async fn check_typed_objects(connection: &mut sqlx::PgConnection) {
    let (populated, warmed, external): (String, String, String) = sqlx::query_as(
        "SELECT (SELECT label::text FROM public.dbadmin_fixture_model_cache),
                (SELECT label::text FROM public.dbadmin_fixture_cold_cache),
                (SELECT label FROM public.dbadmin_external_cache)",
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert_eq!(populated, "typed label");
    assert_eq!(warmed, "typed label");
    assert_eq!(external, "external-cache");
    let (type_acl, view_acl, external_type): (bool, bool, bool) = sqlx::query_as(
        r#"SELECT (
                SELECT count(*) = 2 AND bool_and(
                    pg_get_userbyid(typowner) = 'model_object_fixture_owner'
                    AND has_type_privilege('model_object_fixture_reader', oid, 'USAGE'))
                FROM pg_type WHERE oid IN (
                    'public."dbadmin fixture positive"'::regtype,
                    'public."dbadmin fixture record type"'::regtype)),
            (
                SELECT pg_get_userbyid(relowner) = 'model_object_fixture_owner'
                    AND has_table_privilege('model_object_fixture_reader', oid, 'SELECT')
                FROM pg_class WHERE oid = 'public.dbadmin_fixture_cold_cache'::regclass),
            to_regtype('public.dbadmin_external_pair') IS NOT NULL"#,
    )
    .fetch_one(connection)
    .await
    .unwrap();
    assert!(type_acl && view_acl && external_type);
}

async fn recheck_definitions(connection: &mut sqlx::PgConnection, target: &ddl::Ddl) {
    let (active, external, vector, backfilled, compiler_schemas): (
        String,
        String,
        String,
        i32,
        i64,
    ) = sqlx::query_as(
        r#"SELECT (SELECT label FROM public.dbadmin_external_consumer),
                (SELECT label FROM public.dbadmin_untouched_view),
                public."dbadmin fixture label"('[1,2]'::public.vector),
                (SELECT fixture_default FROM public.dbadmin_fixture_entries WHERE id=7),
                (SELECT count(*) FROM pg_namespace WHERE nspname ~ '^dbadmin_rust_[0-9a-f]{32}$')"#,
    )
    .fetch_one(&mut *connection)
    .await
    .unwrap();
    assert_eq!(active, "v2:7");
    assert_eq!(external, "external:untouched");
    assert_eq!(vector, "extension:[1,2]");
    assert_eq!(backfilled, 128);
    assert_eq!(compiler_schemas, 0);
    let mut desired = serde_json::to_value(target).unwrap();
    desired["migrations"] = serde_json::json!([{
        "name": "ignore-default-scheduling-as-a-column-change",
        "schema": "public",
        "when": {"change": "change-column", "table": "dbadmin_fixture_entries", "column": "fixture_default"},
        "after": ["SELECT 1 / 0"]
    }]);
    let desired = serde_json::from_value(desired).unwrap();
    let pending = ddl::reconcile_json(connection, &desired, false, false, None, crate::modules::database::WRITES)
        .await
        .unwrap();
    assert!(pending.is_empty(), "{pending:?}");
}
