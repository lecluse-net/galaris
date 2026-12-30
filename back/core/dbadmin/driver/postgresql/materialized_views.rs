use sqlx::{Connection, PgConnection};

use super::qualified;
use crate::core::dbadmin::DbAdminError;

#[derive(sqlx::FromRow)]
pub(in crate::core::dbadmin) struct MaterializedView {
    pub oid: i64,
    pub schema: String,
    pub name: String,
}

pub(in crate::core::dbadmin) enum Refresh {
    Complete(String),
    AwaitingData(DbAdminError),
}

pub(in crate::core::dbadmin) async fn list(
    connection: &mut PgConnection,
    schemas: &[String],
) -> Result<Vec<MaterializedView>, DbAdminError> {
    Ok(sqlx::query_as(
        "SELECT c.oid::bigint AS oid, n.nspname::text AS schema, c.relname::text AS name
         FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind = 'm' AND n.nspname::text = ANY($1) ORDER BY schema, name",
    )
    .bind(schemas)
    .fetch_all(connection)
    .await?)
}

pub(in crate::core::dbadmin) async fn dependencies(
    connection: &mut PgConnection,
    views: &[i64],
) -> Result<Vec<(i64, i64)>, DbAdminError> {
    Ok(sqlx::query_as(
        "WITH RECURSIVE edges AS (
            SELECT DISTINCT r.ev_class::bigint AS origin, d.refobjid::bigint AS dependency
            FROM pg_catalog.pg_rewrite r JOIN pg_catalog.pg_depend d
              ON d.classid = 'pg_catalog.pg_rewrite'::regclass
              AND d.objid = r.oid AND d.refclassid = 'pg_catalog.pg_class'::regclass
            JOIN pg_catalog.pg_class c ON c.oid = d.refobjid
            WHERE c.relkind IN ('v', 'm') AND r.ev_class <> d.refobjid
         ), reachable AS (
            SELECT origin, dependency FROM edges WHERE origin = ANY($1)
            UNION
            SELECT r.origin, e.dependency FROM reachable r JOIN edges e ON e.origin = r.dependency
         )
         SELECT origin, dependency FROM reachable WHERE dependency = ANY($1)",
    )
    .bind(views)
    .fetch_all(connection)
    .await?)
}

impl MaterializedView {
    pub(in crate::core::dbadmin) async fn refresh(
        &self,
        connection: &mut PgConnection,
    ) -> Result<String, DbAdminError> {
        let name = qualified(&self.schema, &self.name);
        sqlx::query(sqlx::AssertSqlSafe(format!("REFRESH MATERIALIZED VIEW {name}")))
            .execute(&mut *connection)
            .await
            .map_err(|error| self.refresh_error(error))?;
        self.verify_identity(connection).await?;
        Ok(name)
    }

    pub(in crate::core::dbadmin) async fn restore_data(
        &self,
        connection: &mut PgConnection,
    ) -> Result<Refresh, DbAdminError> {
        let name = qualified(&self.schema, &self.name);
        let mut attempt = connection.begin().await?;
        // A restore operator may be able to SET ROLE to the owner without
        // inheriting its MAINTAIN privilege. PostgreSQL authorizes the command
        // separately from evaluating the stored query as the view owner.
        let role: Option<String> = sqlx::query_scalar(
            "SELECT CASE WHEN NOT (
                pg_catalog.has_table_privilege(c.oid, 'MAINTAIN')
                AND pg_catalog.has_schema_privilege(c.relnamespace, 'USAGE')
             ) THEN pg_catalog.pg_get_userbyid(c.relowner)::text END
             FROM pg_catalog.pg_class c WHERE c.oid = $1::bigint::oid",
        )
        .bind(self.oid)
        .fetch_one(&mut *attempt)
        .await?;
        let statement = format!("REFRESH MATERIALIZED VIEW {name}");
        let outcome = super::with_local_role(&mut attempt, role.as_deref(), async |connection| {
            sqlx::query(sqlx::AssertSqlSafe(statement.as_str())).execute(connection).await
        })
        .await;
        if let Err(error) = outcome {
            // Some dependencies are known only after evaluating a function
            // in the view query, so allow a retry after other caches populate.
            let awaiting_data = error
                .as_database_error()
                .and_then(|error| error.code())
                .is_some_and(|code| code == "55000");
            let failure = self.refresh_error(error);
            if let Err(rollback) = attempt.rollback().await {
                return Err(DbAdminError::Plan(format!(
                    "{failure}\nCould not roll back materialized view refresh: {}",
                    DbAdminError::from(rollback)
                )));
            }
            return if awaiting_data {
                Ok(Refresh::AwaitingData(failure))
            } else {
                Err(failure)
            };
        }
        self.verify_identity(&mut attempt).await?;
        attempt.commit().await?;
        Ok(Refresh::Complete(name))
    }

    fn refresh_error(&self, cause: sqlx::Error) -> DbAdminError {
        DbAdminError::Plan(format!(
            "Could not refresh PostgreSQL materialized view {}: {}",
            qualified(&self.schema, &self.name),
            DbAdminError::from(cause)
        ))
    }

    async fn verify_identity(&self, connection: &mut PgConnection) -> Result<(), DbAdminError> {
        // REFRESH obtains the relation lock. An ordinary LOCK TABLE cannot
        // lock a materialized view. Abort the batch if this name was replaced.
        let same_identity: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n
              ON n.oid = c.relnamespace
              WHERE n.nspname = $1 AND c.relname = $2 AND c.oid = $3::bigint::oid AND c.relkind = 'm')",
        )
        .bind(&self.schema)
        .bind(&self.name)
        .bind(self.oid)
        .fetch_one(connection)
        .await?;
        if !same_identity {
            let name = qualified(&self.schema, &self.name);
            return Err(DbAdminError::Plan(format!(
                "Materialized view {name} changed while the refresh was running"
            )));
        }
        Ok(())
    }
}
