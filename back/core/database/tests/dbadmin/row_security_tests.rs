use sqlx::{Connection, PgConnection, PgPool};

use crate::modules::Module;

use super::{ACTIVE, Settings, catalogue, ddl, model, model_ddl_from, synchronize_catalogue};
use model::{Policy, PolicyCommand, RowSecurity, TableRowSecurity};

const EXTERNAL: model::Model = model::Model {
    table: "dbadmin_rls_external",
    columns: &[model::Column::required("id", "integer")],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[],
    indexes: &[],
};
const DECLARED: model::Model = model::Model {
    table: "dbadmin_rls_declared",
    ..EXTERNAL
};
const READER: &str = "dbadmin module reader";
const SELECT_POLICY: model::Object = model::Object::policy(
    "module selection",
    Policy::new(DECLARED.table, PolicyCommand::Select)
        .to(&[READER])
        .using("id <= 2"),
);
const CHANGED_SELECTION: model::Object = model::Object::policy(
    "module selection",
    Policy::new(DECLARED.table, PolicyCommand::Select)
        .to(&[READER])
        .using("id > 1"),
);
const RESTRICTION: model::Object = model::Object::policy(
    "module restriction",
    Policy::new(DECLARED.table, PolicyCommand::Select)
        .to(&[READER])
        .restrictive()
        .using("id <> 2"),
);
const INSERT_POLICY: model::Object = model::Object::policy(
    "module insertion",
    Policy::new(DECLARED.table, PolicyCommand::Insert)
        .to(&[READER])
        .with_check("id BETWEEN 4 AND 9"),
);

static TABLES: Module = Module {
    models: &[&EXTERNAL, &DECLARED],
    ..Module::new("test.model_row_security")
};
static POLICIES: Module = Module {
    objects: &[&SELECT_POLICY, &RESTRICTION, &INSERT_POLICY],
    row_security: &[TableRowSecurity::new(DECLARED.table, RowSecurity::Forced)],
    ..TABLES
};
static EDITED: Module = Module {
    objects: &[&CHANGED_SELECTION, &RESTRICTION, &INSERT_POLICY],
    row_security: &[TableRowSecurity::new(DECLARED.table, RowSecurity::Enabled)],
    ..TABLES
};
static DISABLED: Module = Module {
    row_security: &[TableRowSecurity::new(DECLARED.table, RowSecurity::Disabled)],
    ..EDITED
};
static FOREIGN_POLICY: Module = Module {
    objects: &[&SELECT_POLICY],
    ..Module::new("test.foreign_row_security")
};

#[test]
fn module_cannot_declare_a_policy_on_another_modules_table() {
    let error = catalogue([&TABLES, &FOREIGN_POLICY])
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("does not own the policy table"));
}

pub(super) async fn check(pool: &PgPool, settings: &Settings, connection: &mut PgConnection) {
    let no_settings = catalogue(ACTIVE.iter().chain([&TABLES])).unwrap();
    let installed = synchronize_catalogue(pool, settings, "test", false, &no_settings)
        .await
        .unwrap();
    assert_eq!(installed.verdict, "converged", "{:?}", installed.issues);
    sqlx::raw_sql(
        r#"
        CREATE ROLE "dbadmin module reader" NOLOGIN;
        INSERT INTO public.dbadmin_rls_external VALUES (1), (2);
        INSERT INTO public.dbadmin_rls_declared VALUES (1), (2), (3);
        GRANT USAGE ON SCHEMA public TO "dbadmin module reader";
        GRANT SELECT, INSERT ON public.dbadmin_rls_external, public.dbadmin_rls_declared
            TO "dbadmin module reader";
        CREATE POLICY external_selection ON public.dbadmin_rls_external FOR SELECT
            TO "dbadmin module reader" USING (id = 1);
        CREATE POLICY external_delete ON public.dbadmin_rls_declared FOR DELETE USING (id < 3);
        ALTER TABLE public.dbadmin_rls_external ENABLE ROW LEVEL SECURITY;
        ALTER TABLE public.dbadmin_rls_external FORCE ROW LEVEL SECURITY;
        "#,
    )
    .execute(&mut *connection)
    .await
    .unwrap();
    let external_sql = "SELECT array_agg(oid::bigint ORDER BY polname) FROM pg_policy
        WHERE (polrelid, polname) IN (
            ('public.dbadmin_rls_external'::regclass, 'external_selection'),
            ('public.dbadmin_rls_declared'::regclass, 'external_delete'))";
    let external_ids: Vec<i64> = sqlx::query_scalar(external_sql)
        .fetch_one(&mut *connection)
        .await
        .unwrap();

    let no_changes = synchronize_catalogue(pool, settings, "test", false, &no_settings)
        .await
        .unwrap();
    assert_eq!(no_changes.verdict, "converged", "{:?}", no_changes.issues);
    assert!(!no_changes.schema_changed);
    assert_eq!(flags(connection, EXTERNAL.table).await, (true, true));
    assert_eq!(visible(connection, EXTERNAL.table).await, [1]);

    let catalog = catalogue(ACTIVE.iter().chain([&POLICIES])).unwrap();
    let ddl = model_ddl_from(connection, &catalog).await.unwrap();
    let ddl = serde_json::to_value(ddl).unwrap();
    let public = &ddl["schemas"]["public"];
    assert_eq!(
        public["tables"][EXTERNAL.table]["row_security"]["preserve"],
        true
    );
    assert_eq!(
        public["tables"][DECLARED.table]["row_security"]["forced"],
        true
    );
    assert!(!ddl.to_string().contains("external_selection"));
    let ddl: ddl::Ddl = serde_json::from_value(ddl).unwrap();
    let preview = ddl::reconcile_json(connection, &ddl, false, false, None, crate::modules::database::WRITES)
        .await
        .unwrap();
    assert!(
        preview.blockers.is_empty() && !preview.is_empty(),
        "{preview:?}"
    );
    assert_eq!(flags(connection, DECLARED.table).await, (false, false));

    let installed = synchronize_catalogue(pool, settings, "test", false, &catalog)
        .await
        .unwrap();
    assert_eq!(installed.verdict, "converged", "{:?}", installed.issues);
    assert!(installed.schema_changed);
    assert_eq!(flags(connection, DECLARED.table).await, (true, true));
    assert_eq!(visible(connection, DECLARED.table).await, [1]);
    assert!(
        ddl::reconcile_json(connection, &ddl, true, true, None, crate::modules::database::WRITES)
            .await
            .unwrap()
            .is_empty()
    );

    let mut role = connection.begin().await.unwrap();
    sqlx::query(r#"SET LOCAL ROLE "dbadmin module reader""#)
        .execute(&mut *role)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.dbadmin_rls_declared VALUES (4)")
        .execute(&mut *role)
        .await
        .unwrap();
    let error = sqlx::query("INSERT INTO public.dbadmin_rls_declared VALUES (50)")
        .execute(&mut *role)
        .await
        .unwrap_err();
    assert_eq!(
        error
            .as_database_error()
            .and_then(|error| error.code())
            .as_deref(),
        Some("42501")
    );
    role.rollback().await.unwrap();

    sqlx::query(
        r#"COMMENT ON POLICY "module selection" ON public.dbadmin_rls_declared IS 'Operator note'"#,
    )
    .execute(&mut *connection)
    .await
    .unwrap();
    let policy_state_sql = "SELECT oid::bigint, obj_description(oid, 'pg_policy') FROM pg_policy
         WHERE polrelid = 'public.dbadmin_rls_declared'::regclass AND polname = 'module selection'";
    let policy_state: (i64, String) = sqlx::query_as(policy_state_sql)
        .fetch_one(&mut *connection)
        .await
        .unwrap();
    let edited = catalogue(ACTIVE.iter().chain([&EDITED])).unwrap();
    let applied = synchronize_catalogue(pool, settings, "test", false, &edited)
        .await
        .unwrap();
    assert_eq!(applied.verdict, "converged", "{:?}", applied.issues);
    assert_eq!(flags(connection, DECLARED.table).await, (true, false));
    assert_eq!(visible(connection, DECLARED.table).await, [3]);
    let current_policy: (i64, String) = sqlx::query_as(policy_state_sql)
        .fetch_one(&mut *connection)
        .await
        .unwrap();
    assert_eq!(current_policy, policy_state);
    assert_eq!(current_policy.1, "Operator note");
    let replay = synchronize_catalogue(pool, settings, "test", false, &edited)
        .await
        .unwrap();
    assert_eq!(replay.verdict, "converged", "{:?}", replay.issues);
    assert!(!replay.schema_changed);

    let disabled = catalogue(ACTIVE.iter().chain([&DISABLED])).unwrap();
    let applied = synchronize_catalogue(pool, settings, "test", false, &disabled)
        .await
        .unwrap();
    assert_eq!(applied.verdict, "converged", "{:?}", applied.issues);
    assert_eq!(flags(connection, DECLARED.table).await, (false, false));
    assert_eq!(visible(connection, DECLARED.table).await, [1, 2, 3]);
    assert_eq!(flags(connection, EXTERNAL.table).await, (true, true));
    assert_eq!(visible(connection, EXTERNAL.table).await, [1]);
    let after_ids: Vec<i64> = sqlx::query_scalar(external_sql)
        .fetch_one(connection)
        .await
        .unwrap();
    assert_eq!(external_ids, after_ids);
}

async fn flags(connection: &mut PgConnection, table: &str) -> (bool, bool) {
    sqlx::query_as(
        "SELECT relrowsecurity, relforcerowsecurity FROM pg_class WHERE oid = $1::regclass",
    )
    .bind(format!("public.{table}"))
    .fetch_one(connection)
    .await
    .unwrap()
}

async fn visible(connection: &mut PgConnection, table: &str) -> Vec<i32> {
    let mut role = connection.begin().await.unwrap();
    sqlx::query(r#"SET LOCAL ROLE "dbadmin module reader""#)
        .execute(&mut *role)
        .await
        .unwrap();
    let ids = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT id FROM public.{} ORDER BY id",
        ddl::ident(table)
    )))
    .fetch_all(&mut *role)
    .await
    .unwrap();
    role.rollback().await.unwrap();
    ids
}
