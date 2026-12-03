//! PostgreSQL operations used by DbAdmin during schema convergence.

use std::io::{BufRead, Write};

use crate::atlas_sync::AtlasRequest;
use crate::{APPLICATION_NAME, JOURNAL_TABLES};
use crate::atlas_target::{CleanupRequest, TargetRequest};
use crate::enum_upgrade::EnumRequest;
use crate::journal::{self, JournalRun};
use galaris_database::{Connection, Postgres, Settings, Transaction, query, query_scalar, raw_sql};
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequiredColumn {
    #[serde(alias = "table_name")]
    pub(crate) table: String,
    #[serde(alias = "column_name")]
    pub(crate) column: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequiredColumnsRequest {
    database: Settings,
    columns: Vec<RequiredColumn>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogRequest {
    database: Settings,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SchemaCatalogRequest {
    database: Settings,
    database_name: String,
    login: String,
    role: String,
    search_path: String,
}

pub fn run(command: &str, input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let frame = receive(input)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("could not start PostgreSQL runtime: {error}"))?;
    let result = match command {
        "dbadmin-required-columns" => {
            let request: RequiredColumnsRequest = serde_json::from_value(frame)
                .map_err(|_| "invalid DbAdmin required-column request")?;
            serde_json::json!(runtime.block_on(check_columns(&request.database, &request.columns))?)
        }
        "dbadmin-unsupported-objects" => {
            let request: CatalogRequest =
                serde_json::from_value(frame).map_err(|_| "invalid DbAdmin catalog request")?;
            serde_json::json!(runtime.block_on(unsupported_objects(&request.database))?)
        }
        "dbadmin-schema-catalog" => {
            let request: SchemaCatalogRequest =
                serde_json::from_value(frame).map_err(|_| "invalid DbAdmin catalog request")?;
            let catalog = runtime.block_on(schema_catalog(&request))?;
            return writeln!(output, "{catalog}")
                .and_then(|()| output.flush())
                .map_err(|_| "could not return DbAdmin schema catalog".to_owned());
        }
        "dbadmin-bootstrap-journal" => {
            let request: CatalogRequest =
                serde_json::from_value(frame).map_err(|_| "invalid DbAdmin journal request")?;
            runtime.block_on(bootstrap_journal(&request.database))?;
            serde_json::json!(true)
        }
        "dbadmin-materialize-target" => {
            let request: TargetRequest = serde_json::from_value(frame)
                .map_err(|_| "invalid DbAdmin Atlas target request")?;
            runtime.block_on(request.materialize())?;
            serde_json::json!(true)
        }
        "dbadmin-atlas-sync" => {
            let request: AtlasRequest = serde_json::from_value(frame)
                .map_err(|_| "invalid DbAdmin Atlas synchronization request")?;
            serde_json::json!(runtime.block_on(request.run())?)
        }
        "dbadmin-schema-plan" => {
            let request: TargetRequest = serde_json::from_value(frame)
                .map_err(|_| "invalid DbAdmin schema plan request")?;
            let plan = runtime.block_on(request.plan())?;
            return writeln!(output, "{plan}")
                .and_then(|()| output.flush())
                .map_err(|_| "could not return DbAdmin schema plan".to_owned());
        }
        "dbadmin-clean-target" => {
            let request: CleanupRequest = serde_json::from_value(frame)
                .map_err(|_| "invalid DbAdmin Atlas target cleanup request")?;
            runtime.block_on(request.cleanup())?;
            serde_json::json!(true)
        }
        "dbadmin-prepare-enums" => {
            let request: EnumRequest = serde_json::from_value(frame)
                .map_err(|error| format!("invalid DbAdmin ENUM request: {error}"))?;
            runtime.block_on(request.run())?;
            serde_json::json!(true)
        }
        "dbadmin-persist-result" => {
            let request: JournalRun =
                serde_json::from_value(frame).map_err(|_| "invalid DbAdmin journal run")?;
            runtime.block_on(request.persist())?;
            serde_json::json!(true)
        }
        "dbadmin-merge-dataset" => {
            let request: crate::dataset_merge::Request = serde_json::from_value(frame)
                .map_err(|_| "invalid DbAdmin dataset request")?;
            serde_json::json!(runtime.block_on(request.run())?)
        }
        "dbadmin-latest-summary" => {
            let request: CatalogRequest =
                serde_json::from_value(frame).map_err(|_| "invalid DbAdmin status request")?;
            let summary = runtime.block_on(journal::latest(&request.database))?;
            return writeln!(output, "{}", summary.as_deref().unwrap_or("null"))
                .and_then(|()| output.flush())
                .map_err(|_| "could not return DbAdmin status".to_owned());
        }
        _ => return Err("unknown DbAdmin PostgreSQL command".into()),
    };
    send(output, result).map_err(str::to_owned)
}

pub(crate) async fn bootstrap_journal(database: &Settings) -> Result<(), String> {
    let mut connection = database
        .connect_for_write(APPLICATION_NAME)
        .await
        .map_err(|error| format!("DbAdmin journal connection: {error}"))?;
    let mut transaction = connection.begin().await.map_err(|error| {
        format!(
            "begin DbAdmin journal bootstrap: {}",
            database.diagnostic(&error)
        )
    })?;
    if let Err(cause) = bootstrap_journal_in(&mut transaction, database).await {
        return match transaction.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\nrollback DbAdmin journal bootstrap: {}", database.diagnostic(&error))),
        };
    }
    transaction.commit().await.map_err(|error| {
        format!("commit DbAdmin journal bootstrap: {}", database.diagnostic(&error))
    })
}

pub(crate) async fn bootstrap_journal_in(
    transaction: &mut Transaction<'_, Postgres>,
    database: &Settings,
) -> Result<(), String> {
    raw_sql("SET LOCAL search_path TO public")
        .execute(&mut **transaction)
        .await
        .map_err(|error| format!("configure DbAdmin journal bootstrap: {}", database.diagnostic(&error)))?;
    for (name, ddl) in JOURNAL_TABLES {
        let exists = query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_class c
            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname = 'public' AND c.relname = $1 AND c.relkind IN ('r', 'p', 'f', 'v', 'm'))",
        )
        .bind(name)
        .fetch_one(&mut **transaction)
        .await
        .map_err(|error| format!("inspect DbAdmin journal: {}", database.diagnostic(&error)))?;
        if exists {
            continue;
        }
        raw_sql(ddl)
            .execute(&mut **transaction)
            .await
            .map_err(|error| format!("create DbAdmin journal {name}: {}", database.diagnostic(&error)))?;
    }
    Ok(())
}

pub(crate) async fn check_columns(database: &Settings, columns: &[RequiredColumn]) -> Result<Vec<bool>, String> {
    if columns.is_empty() {
        return Ok(Vec::new());
    }
    let mut connection = database
        .connect_read_only(APPLICATION_NAME)
        .await
        .map_err(|error| format!("DbAdmin required-column connection: {error}"))?;
    let mut checks = Vec::with_capacity(columns.len());
    for column in columns {
        let table = identifier(&column.table)?;
        let name = identifier(&column.column)?;
        let sql = format!("SELECT EXISTS (SELECT 1 FROM public.{table} WHERE {name} IS NULL)");
        let has_null = query_scalar::<_, bool>(&sql)
            .persistent(false)
            .fetch_one(&mut connection)
            .await
            .map_err(|error| {
                format!(
                    "DbAdmin required-column check: {}",
                    database.diagnostic(&error)
                )
            })?;
        checks.push(has_null);
    }
    Ok(checks)
}

async fn schema_catalog(request: &SchemaCatalogRequest) -> Result<String, String> {
    let database = &request.database;
    let mut connection = database
        .connect_read_only(APPLICATION_NAME)
        .await
        .map_err(|error| format!("DbAdmin catalog connection: {error}"))?;
    let mut transaction = connection.begin().await.map_err(|error| {
        format!(
            "begin DbAdmin schema catalog: {}",
            database.diagnostic(&error)
        )
    })?;
    let context = query_scalar::<_, String>(
        "SELECT pg_catalog.set_config('role', $1, true), pg_catalog.set_config('search_path', $2, true)
         WHERE pg_catalog.current_database()::text = $3 AND session_user::text = $4",
    )
    .bind(&request.role)
    .bind(&request.search_path)
    .bind(&request.database_name)
    .bind(&request.login)
    .fetch_optional(&mut *transaction)
    .await
    .map_err(|error| {
        format!(
            "set DbAdmin catalog context: {}",
            database.diagnostic(&error)
        )
    })?;
    if context.is_none() {
        return Err("DbAdmin catalog connection does not match the host database and login".into());
    }
    read_schema_catalog(&mut transaction, "public", database).await
}

pub(crate) async fn read_schema_catalog(
    transaction: &mut Transaction<'_, Postgres>, schema: &str, database: &Settings,
) -> Result<String, String> {
    // Collect the catalog evidence under one PostgreSQL statement snapshot.
    query_scalar(include_str!("schema_catalog.sql"))
        .bind(schema)
        .fetch_one(&mut **transaction)
        .await
        .map_err(|error| {
            format!(
                "read DbAdmin schema catalog: {}",
                database.diagnostic(&error)
            )
        })
}

pub(crate) async fn public_fingerprint_in(
    transaction: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<String, String> {
    query("SET LOCAL search_path TO public").execute(&mut **transaction).await
        .map_err(|error| format!("configure DbAdmin fingerprint session: {}", database.diagnostic(&error)))?;
    let catalogue = read_schema_catalog(transaction, "public", database).await?;
    query_scalar("SELECT pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to($1,'UTF8')),'hex')")
        .bind(catalogue).fetch_one(&mut **transaction).await
        .map_err(|error| format!("fingerprint public DbAdmin schema: {}", database.diagnostic(&error)))
}

pub(crate) async fn unsupported_objects(database: &Settings) -> Result<Vec<String>, String> {
    let mut connection = database
        .connect_read_only(APPLICATION_NAME)
        .await
        .map_err(|error| format!("DbAdmin catalog connection: {error}"))?;
    // Extension members and internal constraint triggers belong to their owners.
    // Collect only actionable objects in public which the target cannot describe.
    query_scalar(
        r"
        SELECT 'routine ' || p.oid::regprocedure::text AS object
        FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
        WHERE n.nspname='public' AND NOT EXISTS (
            SELECT 1 FROM pg_depend d WHERE d.classid='pg_proc'::regclass
            AND d.objid=p.oid AND d.deptype='e')
        UNION ALL
        SELECT 'trigger ' || c.relname || '.' || t.tgname
        FROM pg_trigger t JOIN pg_class c ON c.oid=t.tgrelid
        JOIN pg_namespace n ON n.oid=c.relnamespace
        WHERE n.nspname='public' AND NOT t.tgisinternal
        AND NOT EXISTS (SELECT 1 FROM pg_depend d
            WHERE d.classid='pg_trigger'::regclass AND d.objid=t.oid AND d.deptype='e')
        UNION ALL
        SELECT 'relation ' || c.relname FROM pg_class c
        JOIN pg_namespace n ON n.oid=c.relnamespace
        WHERE n.nspname='public' AND c.relkind IN ('v','m','f','p')
        AND NOT EXISTS (SELECT 1 FROM pg_depend d
            WHERE d.classid='pg_class'::regclass AND d.objid=c.oid AND d.deptype='e')
        UNION ALL
        SELECT 'policy ' || c.relname || '.' || p.polname
        FROM pg_policy p JOIN pg_class c ON c.oid=p.polrelid
        JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public'
        ORDER BY object LIMIT 50
        ",
    )
    .fetch_all(&mut connection)
    .await
    .map_err(|error| format!("DbAdmin catalog check: {}", database.diagnostic(&error)))
}

pub(crate) fn identifier(value: &str) -> Result<String, String> {
    if value.is_empty() || value.contains('\0') {
        return Err("invalid PostgreSQL identifier in DbAdmin required-column request".into());
    }
    Ok(format!("\"{}\"", value.replace('"', "\"\"")))
}
