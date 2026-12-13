use sqlx::Connection;

use crate::core::database;

use super::{DefinitionChange, DefinitionKind};
use crate::core::dbadmin::{
    DiagnosticPolicy, ResultSummary, Settings, ddl, model, models,
    module_actions::{ModuleAction, Phase, Schedule, TransitionSet},
};

const TABLE: &str = "dbadmin_definition_entries";
const FK: &str = "dbadmin_definition_parent_fk";
const UNIQUE: &str = "dbadmin_definition_label_unique";
const KEY: &str = "test.dbadmin.named_definitions";

const REPAIR: ModuleAction = ModuleAction {
    key: KEY,
    phase: Phase::BeforeExpand,
    checksum: "fixture-reference-preparation-v1",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: &[],
    requires_schema: &[],
    predicate: |delta| {
        delta.definitions().iter().any(|change| {
            change.table_name == TABLE
                && matches!(
                    (change.kind, change.object_name),
                    (DefinitionKind::ForeignKey, FK) | (DefinitionKind::Index, UNIQUE)
                )
                && change.target_definition.is_some()
        })
    },
    apply: |connection, _| {
        Box::pin(async move {
            sqlx::query(
                "UPDATE public.dbadmin_definition_entries
                 SET parent_id=NULL, label=label || id::text WHERE parent_id=99",
            )
            .execute(connection)
            .await?;
            Ok(())
        })
    },
    postcondition: |connection, _| {
        Box::pin(async move {
            Ok(sqlx::query_scalar(
                "SELECT NOT EXISTS(SELECT FROM public.dbadmin_definition_entries WHERE parent_id=99)
                    AND NOT EXISTS(SELECT FROM public.dbadmin_definition_entries GROUP BY label HAVING count(*)>1)",
            )
            .fetch_one(connection)
            .await?)
        })
    },
};

#[tokio::test]
#[ignore = "requires an empty disposable PostgreSQL database named dbadmin_definition_test"]
async fn named_definitions_schedule_before_expand() {
    let settings = Settings::from_env().unwrap();
    let diagnostics = DiagnosticPolicy::new(&settings.database.password);
    assert_eq!(settings.database.name, "dbadmin_definition_test");
    let pool = database::pool(&settings.database);
    let mut connection = pool.acquire().await.unwrap();
    let mut transaction = connection.begin().await.unwrap();
    let required = model::StagedColumns::new();
    sqlx::raw_sql(&model::render(models::JOURNAL, &[], &required))
        .execute(&mut *transaction)
        .await
        .unwrap();
    sqlx::raw_sql(
        "CREATE TABLE public.dbadmin_definition_parent (id integer PRIMARY KEY);
         CREATE TABLE public.dbadmin_definition_entries (
            id integer PRIMARY KEY, parent_id integer, stable_id integer, switch_id integer,
            label varchar(12) DEFAULT 'old', note text,
            CONSTRAINT dbadmin_definition_legacy_stable
                FOREIGN KEY (stable_id) REFERENCES public.dbadmin_definition_parent(id),
            CONSTRAINT dbadmin_definition_switch
                FOREIGN KEY (switch_id) REFERENCES public.dbadmin_definition_parent(id));
         CREATE INDEX dbadmin_definition_covering ON public.dbadmin_definition_entries
            USING btree (label varchar_pattern_ops) INCLUDE (id) WITH (fillfactor=70);
         CREATE INDEX dbadmin_definition_retired ON public.dbadmin_definition_entries (note);
         CREATE INDEX dbadmin_definition_stable_note ON public.dbadmin_definition_entries (note) WHERE note IS NOT NULL;
         CREATE TABLE public.dbadmin_definition_external (id integer PRIMARY KEY);
         INSERT INTO public.dbadmin_definition_parent VALUES (7);
         INSERT INTO public.dbadmin_definition_entries(id,parent_id,stable_id,label)
            VALUES (1,99,7,'duplicate'), (2,99,7,'duplicate');

         CREATE SCHEMA dbadmin_definition_target;
         CREATE TABLE dbadmin_definition_target.dbadmin_definition_parent (id integer PRIMARY KEY);
         CREATE TABLE dbadmin_definition_target.dbadmin_definition_entries (
            id integer PRIMARY KEY, parent_id integer, stable_id integer, switch_id integer,
            label varchar(40) DEFAULT 'new', note text,
            CONSTRAINT dbadmin_definition_parent_fk FOREIGN KEY (parent_id)
                REFERENCES dbadmin_definition_target.dbadmin_definition_parent(id) ON DELETE CASCADE,
            CONSTRAINT dbadmin_definition_stable FOREIGN KEY (stable_id)
                REFERENCES dbadmin_definition_target.dbadmin_definition_parent(id),
            CONSTRAINT dbadmin_definition_switch FOREIGN KEY (switch_id)
                REFERENCES dbadmin_definition_target.dbadmin_definition_parent(id) ON UPDATE CASCADE DEFERRABLE INITIALLY DEFERRED,
            CONSTRAINT dbadmin_definition_note_unique UNIQUE (note));
         CREATE INDEX dbadmin_definition_covering ON dbadmin_definition_target.dbadmin_definition_entries
            USING btree (label varchar_pattern_ops) INCLUDE (id) WITH (fillfactor=80);
         CREATE UNIQUE INDEX dbadmin_definition_label_unique ON dbadmin_definition_target.dbadmin_definition_entries (label);
         CREATE INDEX dbadmin_definition_stable_note ON dbadmin_definition_target.dbadmin_definition_entries (note) WHERE note IS NOT NULL;",
    )
    .execute(&mut *transaction)
    .await
    .unwrap();

    ddl::search_path(&mut transaction, "public").await.unwrap();
    let live = ddl::inspect_schema(&mut transaction, "public")
        .await
        .unwrap();
    ddl::model_objects::deparse_path(&mut transaction, "dbadmin_definition_target")
        .await
        .unwrap();
    let target = ddl::inspect_schema(&mut transaction, "dbadmin_definition_target")
        .await
        .unwrap();
    let delta = TransitionSet::new(&live, &target, &required);
    let changes = delta.definitions();
    assert!(
        changes.iter().all(|change| change.table_name == TABLE),
        "{changes:?}"
    );
    let change = |kind, name| -> &DefinitionChange<'_> {
        changes
            .iter()
            .find(|change| change.kind == kind && change.object_name == name)
            .unwrap_or_else(|| panic!("missing {kind:?} for {name}: {changes:?}"))
    };
    let data_type = change(DefinitionKind::ColumnType, "label");
    assert_eq!(data_type.live_definition, Some("character varying(12)"));
    assert_eq!(data_type.target_definition, Some("character varying(40)"));
    let default = change(DefinitionKind::ColumnDefault, "label");
    assert!(default.live_definition.unwrap().contains("'old'"));
    assert!(default.target_definition.unwrap().contains("'new'"));
    let covering = change(DefinitionKind::Index, "dbadmin_definition_covering");
    assert!(
        covering
            .live_definition
            .unwrap()
            .contains("fillfactor='70'")
            || covering.live_definition.unwrap().contains("fillfactor=70")
    );
    let covering_target = covering.target_definition.unwrap();
    assert!(
        covering_target.contains("fillfactor='80'") || covering_target.contains("fillfactor=80")
    );
    assert!(
        covering_target.contains("varchar_pattern_ops") && covering_target.contains("INCLUDE (id)")
    );
    assert_eq!(
        change(DefinitionKind::Index, "dbadmin_definition_retired").target_definition,
        None
    );
    assert_eq!(change(DefinitionKind::ForeignKey, FK).live_definition, None);
    assert!(
        change(DefinitionKind::ForeignKey, FK)
            .target_definition
            .unwrap()
            .contains("ON DELETE CASCADE")
    );
    let updated_fk = change(DefinitionKind::ForeignKey, "dbadmin_definition_switch");
    assert!(!updated_fk.live_definition.unwrap().contains("CASCADE"));
    assert!(
        updated_fk
            .target_definition
            .unwrap()
            .contains("ON UPDATE CASCADE DEFERRABLE INITIALLY DEFERRED")
    );
    assert!(
        change(DefinitionKind::Index, UNIQUE)
            .target_definition
            .unwrap()
            .starts_with("CREATE UNIQUE INDEX")
    );
    assert!(
        change(
            DefinitionKind::UniqueConstraint,
            "dbadmin_definition_note_unique"
        )
        .target_definition
        .unwrap()
        .starts_with("UNIQUE")
    );
    assert!(
        !changes
            .iter()
            .any(|change| change.object_name.contains("_stable"))
    );
    assert!(
        TransitionSet::new(&target, &target, &required)
            .definitions()
            .is_empty()
    );

    let mut summary = ResultSummary {
        run_id: String::new(),
        mode: "test",
        verdict: "fatal",
        schema_changed: false,
        required_columns: Vec::new(),
        issues: Vec::new(),
        actions: Vec::new(),
        schema_projections: Vec::new(),
        issue_records: Vec::new(),
    };
    let registered = [&REPAIR];
    let schedule = Schedule::prepare(
        &mut transaction,
        &registered,
        &delta,
        &mut summary,
        diagnostics,
        false,
    )
    .await
    .unwrap();
    assert_eq!(schedule.before_expand_keys().collect::<Vec<_>>(), [KEY]);
    assert!(
        !(REPAIR.postcondition)(&mut transaction, &delta)
            .await
            .unwrap()
    );
    schedule.stage(&mut transaction).await.unwrap();
    assert!(
        schedule
            .run(
                &mut transaction,
                Phase::BeforeExpand,
                &delta,
                &mut summary,
                diagnostics
            )
            .await
            .unwrap()
    );
    assert!(summary.issues.is_empty());

    // Both would reject the legacy rows before the scheduled repair.
    sqlx::raw_sql(
        "ALTER TABLE public.dbadmin_definition_entries ADD CONSTRAINT dbadmin_definition_parent_fk
             FOREIGN KEY (parent_id) REFERENCES public.dbadmin_definition_parent(id) ON DELETE CASCADE;
         CREATE UNIQUE INDEX dbadmin_definition_label_unique ON public.dbadmin_definition_entries (label);",
    )
    .execute(&mut *transaction)
    .await
    .unwrap();
    ddl::search_path(&mut transaction, "public").await.unwrap();
    let continued = ddl::inspect_schema(&mut transaction, "public")
        .await
        .unwrap();
    let replay_delta = TransitionSet::new(&continued, &target, &required);
    assert!(
        !replay_delta.definitions().is_empty(),
        "unrelated changes are still pending"
    );
    let replay = Schedule::prepare(
        &mut transaction,
        &registered,
        &replay_delta,
        &mut summary,
        diagnostics,
        false,
    )
    .await
    .unwrap();
    assert!(
        replay.is_empty(),
        "equal FK and uniqueness must not re-trigger the repair"
    );
    let (phase, status, attempts): (String, String, i32) =
        sqlx::query_as("SELECT phase,status,attempts FROM public.dbadmin_actions WHERE key=$1")
            .bind(KEY)
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
    assert_eq!(
        (phase.as_str(), status.as_str(), attempts),
        ("before_expand", "applied", 1)
    );
    transaction.rollback().await.unwrap();
}
