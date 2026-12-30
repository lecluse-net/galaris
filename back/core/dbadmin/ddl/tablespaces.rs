use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{Connection, PgConnection, types::Json};

use super::{
    acl::{self, Access, Grant, Privilege},
    ident, literal,
};
use crate::core::dbadmin::{DbAdminError, LOCK_KEY};

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    tablespaces: BTreeMap<String, Definition>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    locations: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    remove_tablespaces: BTreeSet<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    access: Access,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    options: Options,
}

type Options = BTreeMap<OptionName, String>;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum OptionName {
    SeqPageCost,
    RandomPageCost,
    EffectiveIoConcurrency,
    MaintenanceIoConcurrency,
}

impl OptionName {
    fn sql(self) -> &'static str {
        match self {
            Self::SeqPageCost => "seq_page_cost",
            Self::RandomPageCost => "random_page_cost",
            Self::EffectiveIoConcurrency => "effective_io_concurrency",
            Self::MaintenanceIoConcurrency => "maintenance_io_concurrency",
        }
    }

    fn normalized(self, value: &str) -> Option<String> {
        match self {
            Self::SeqPageCost | Self::RandomPageCost => value
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite() && *value >= 0.0)
                .map(|value| {
                    if value == 0.0 {
                        "0".into()
                    } else {
                        value.to_string()
                    }
                }),
            Self::EffectiveIoConcurrency | Self::MaintenanceIoConcurrency => value
                .parse::<u16>()
                .ok()
                .filter(|value| *value <= 1000)
                .map(|value| value.to_string()),
        }
    }
}

#[derive(sqlx::FromRow)]
struct Existing {
    name: String,
    oid: i64,
    location: String,
    access: Json<Access>,
    options: Json<Options>,
}

#[derive(sqlx::FromRow)]
struct Role {
    name: String,
    can_set: bool,
    inherits: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct Plan {
    steps: Vec<Step>,
    pub blockers: Vec<String>,
    applied: usize,
}

#[derive(Debug, Serialize)]
struct Step {
    tablespace: String,
    operation: Operation,
    statements: Vec<String>,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Create,
    Alter,
    Drop,
}

impl Plan {
    fn push(&mut self, name: &str, operation: Operation, statements: Vec<String>) {
        self.steps.push(Step {
            tablespace: name.into(),
            operation,
            statements,
        });
    }
}

impl Manifest {
    pub async fn export(
        connection: &mut PgConnection,
        names: &[String],
    ) -> Result<Self, DbAdminError> {
        let names = names.iter().cloned().collect::<BTreeSet<_>>();
        let limit = identifier_limit(connection).await?;
        for name in &names {
            validate_name(name, limit)?;
        }
        let mut current = existing(connection, &names.iter().cloned().collect::<Vec<_>>()).await?;
        let mut tablespaces = BTreeMap::new();
        for name in names {
            let row = current.remove(&name).ok_or_else(|| {
                DbAdminError::Plan(format!("PostgreSQL tablespace {name:?} does not exist"))
            })?;
            tablespaces.insert(
                name,
                Definition {
                    access: row.access.0,
                    options: row.options.0,
                },
            );
        }
        Ok(Self {
            tablespaces,
            locations: BTreeMap::new(),
            remove_tablespaces: BTreeSet::new(),
        })
    }

    /// Own the detached maintenance session so its cluster-operation lock
    /// is released even when an operation fails or the caller cancels it.
    pub async fn reconcile(
        mut self,
        mut connection: PgConnection,
        prune: bool,
        apply: bool,
    ) -> Result<Plan, DbAdminError> {
        let limit = identifier_limit(&mut connection).await?;
        self.validate(limit)?;
        if apply {
            sqlx::query("SELECT pg_catalog.pg_advisory_lock($1)")
                .bind(LOCK_KEY)
                .execute(&mut connection)
                .await?;
        }
        let mut plan = self.plan(&mut connection, prune).await?;
        if !apply || !plan.blockers.is_empty() {
            return Ok(plan);
        }

        for step in &plan.steps {
            if let Err(error) = step.execute(&mut connection).await {
                let detail = error
                    .as_database_error()
                    .map_or_else(String::new, |error| format!(" ({})", error.message()));
                plan.blockers.push(format!(
                    "Tablespace {:?} {:?} failed after {} completed step(s): {}{detail}",
                    step.tablespace,
                    step.operation,
                    plan.applied,
                    DbAdminError::from(error),
                ));
                return Ok(plan);
            }
            plan.applied += 1;
        }
        match self.plan(&mut connection, prune).await {
            Ok(remaining) if !remaining.steps.is_empty() || !remaining.blockers.is_empty() => {
                plan.blockers.push(
                    "PostgreSQL tablespaces did not converge; inspect and reapply the manifest"
                        .into(),
                );
                plan.blockers.extend(remaining.blockers);
            }
            Err(error) => plan.blockers.push(format!(
                "Could not verify {} completed tablespace step(s): {error}",
                plan.applied
            )),
            _ => {}
        }
        Ok(plan)
    }

    fn validate(&mut self, limit: usize) -> Result<(), DbAdminError> {
        let mut paths = BTreeSet::new();
        for name in self
            .tablespaces
            .keys()
            .chain(self.remove_tablespaces.iter())
        {
            validate_name(name, limit)?;
        }
        for (name, path) in &mut self.locations {
            if !self.tablespaces.contains_key(name) {
                return Err(DbAdminError::Plan(format!(
                    "Location specified for unmanaged tablespace {name:?}"
                )));
            }
            *path = normalize_location(path).ok_or_else(|| {
                DbAdminError::Plan(format!(
                    "Tablespace {name:?} requires an absolute server directory"
                ))
            })?;
            if !paths.insert(path.clone()) {
                return Err(DbAdminError::Plan(format!(
                    "Multiple tablespaces name the same target directory"
                )));
            }
        }
        for (name, definition) in &mut self.tablespaces {
            if self.remove_tablespaces.contains(name) {
                return Err(DbAdminError::Plan(format!(
                    "Tablespace {name:?} is both managed and marked for removal"
                )));
            }
            let access = &mut definition.access;
            if !access.valid_for(&[Privilege::Create])
                || !valid_identifier(&access.owner, limit)
                || access.grants.iter().any(|grant| {
                    !valid_identifier(&grant.grantor, limit)
                        || grant
                            .grantee
                            .as_ref()
                            .is_some_and(|role| !valid_identifier(role, limit))
                })
                || access
                    .comment
                    .as_ref()
                    .is_some_and(|comment| comment.contains('\0'))
            {
                return Err(DbAdminError::Plan(format!(
                    "Invalid owner, CREATE grants, or comment for tablespace {name:?}"
                )));
            }
            if access.comment.as_deref() == Some("") {
                access.comment = None;
            }
            normalize_options(name, &mut definition.options)?;
        }
        Ok(())
    }

    async fn plan(&self, connection: &mut PgConnection, prune: bool) -> Result<Plan, DbAdminError> {
        let mut plan = Plan::default();
        if !prune && !self.remove_tablespaces.is_empty() {
            plan.blockers
                .push("Tablespace removal requires --prune".into());
        }
        let names = self
            .tablespaces
            .keys()
            .chain(&self.remove_tablespaces)
            .cloned()
            .collect::<Vec<_>>();
        let current = existing(connection, &names).await?;
        let authority = Authority::inspect(connection, self, &current).await?;
        for (name, desired) in &self.tablespaces {
            let quoted = ident(name);
            let row = current.get(name);
            let path = self.locations.get(name);
            if let Some(row) = row {
                if path.is_some_and(|path| path != &row.location) {
                    plan.blockers.push(format!("Existing tablespace {name:?} uses a different location; PostgreSQL cannot move it in place"));
                    continue;
                }
            } else {
                let Some(path) = path else {
                    plan.blockers.push(format!(
                        "Missing explicit target location for tablespace {name:?}"
                    ));
                    continue;
                };
                if !authority.superuser {
                    plan.blockers.push(format!(
                        "Creating tablespace {name:?} requires a PostgreSQL superuser"
                    ));
                    continue;
                }
                if !available_directory(connection, path).await? {
                    plan.blockers.push(format!("Target directory for tablespace {name:?} must exist, be empty, and be unused by other tablespaces"));
                    continue;
                }
                let options = render_options(desired.options.iter());
                plan.push(
                    name,
                    Operation::Create,
                    vec![format!(
                        "CREATE TABLESPACE {quoted} OWNER {} LOCATION {}{options}",
                        ident(&desired.access.owner),
                        literal(path),
                    )],
                );
            }

            if !authority.check_roles(name, &desired.access, &mut plan.blockers) {
                continue;
            }
            let mut statements = Vec::new();
            if let Some(row) = row {
                compare_options(&quoted, &row.options, &desired.options, &mut statements);
            }
            if row.and_then(|row| row.access.comment.as_ref()) != desired.access.comment.as_ref() {
                let comment = desired
                    .access
                    .comment
                    .as_deref()
                    .map_or("NULL".into(), literal);
                statements.push(format!("COMMENT ON TABLESPACE {quoted} IS {comment}"));
            }
            let owner_changed = row.is_some_and(|row| row.access.owner != desired.access.owner);
            if owner_changed {
                statements.push(format!(
                    "ALTER TABLESPACE {quoted} OWNER TO {}",
                    ident(&desired.access.owner)
                ));
            }
            let current_grants = row.map_or_else(
                || default_grants(&desired.access.owner),
                |row| row.access.grants.clone(),
            );
            if owner_changed || current_grants != desired.access.grants {
                if !authority.check_grantors(name, &desired.access, &mut plan.blockers) {
                    continue;
                }
                statements.push(access_statement(name, &desired.access)?);
            }
            if !statements.is_empty() {
                if let Some(row) = row
                    && !authority.owns(&row.access.owner)
                {
                    plan.blockers.push(format!(
                        "Tablespace {name:?} can only be altered by its owner or a superuser"
                    ));
                    continue;
                }
                if owner_changed && !authority.can_set(&desired.access.owner) {
                    plan.blockers.push(format!("Changing the owner of tablespace {name:?} requires SET ROLE on its new owner"));
                    continue;
                }
                plan.push(name, Operation::Alter, statements);
            }
        }

        if prune {
            for name in &self.remove_tablespaces {
                let Some(row) = current.get(name) else {
                    continue;
                };
                if !authority.owns(&row.access.owner) {
                    plan.blockers.push(format!(
                        "Tablespace {name:?} can only be removed by its owner or a superuser"
                    ));
                } else if occupied(connection, row.oid).await? {
                    plan.blockers.push(format!("Tablespace {name:?} is in use"));
                } else {
                    plan.push(
                        name,
                        Operation::Drop,
                        vec![format!("DROP TABLESPACE {}", ident(name))],
                    );
                }
            }
        }
        Ok(plan)
    }
}

impl Step {
    async fn execute(&self, connection: &mut PgConnection) -> Result<(), sqlx::Error> {
        match self.operation {
            Operation::Create | Operation::Drop => {
                sqlx::query(sqlx::AssertSqlSafe(self.statements[0].as_str())).execute(connection).await?;
            }
            Operation::Alter => {
                let mut transaction = connection.begin().await?;
                for sql in &self.statements {
                    sqlx::query(sqlx::AssertSqlSafe(sql.as_str())).execute(&mut *transaction).await?;
                }
                transaction.commit().await?;
            }
        }
        Ok(())
    }
}

struct Authority {
    superuser: bool,
    roles: BTreeMap<String, Role>,
}

impl Authority {
    async fn inspect(
        connection: &mut PgConnection,
        manifest: &Manifest,
        current: &BTreeMap<String, Existing>,
    ) -> Result<Self, DbAdminError> {
        let names = manifest
            .tablespaces
            .values()
            .flat_map(|definition| {
                [&definition.access.owner].into_iter().chain(
                    definition.access.grants.iter().flat_map(|grant| {
                        [&grant.grantor].into_iter().chain(grant.grantee.as_ref())
                    }),
                )
            })
            .chain(current.values().map(|row| &row.access.owner))
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let roles: Vec<Role> = sqlx::query_as(
            "SELECT rolname::text AS name,
                    pg_catalog.pg_has_role(oid, 'SET') AS can_set,
                    pg_catalog.pg_has_role(oid, 'USAGE') AS inherits
             FROM pg_catalog.pg_roles WHERE rolname::text=ANY($1)",
        )
        .bind(names)
        .fetch_all(&mut *connection)
        .await?;
        let superuser = sqlx::query_scalar(
            "SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname=current_user",
        )
        .fetch_one(connection)
        .await?;
        Ok(Self {
            superuser,
            roles: roles
                .into_iter()
                .map(|role| (role.name.clone(), role))
                .collect(),
        })
    }

    fn owns(&self, owner: &str) -> bool {
        self.superuser || self.roles.get(owner).is_some_and(|role| role.inherits)
    }

    fn can_set(&self, role: &str) -> bool {
        self.roles.get(role).is_some_and(|role| role.can_set)
    }

    fn check_roles(&self, tablespace: &str, access: &Access, blockers: &mut Vec<String>) -> bool {
        let roles = [&access.owner]
            .into_iter()
            .chain(
                access
                    .grants
                    .iter()
                    .flat_map(|grant| [&grant.grantor].into_iter().chain(grant.grantee.as_ref())),
            )
            .collect::<BTreeSet<_>>();
        let before = blockers.len();
        for role in roles {
            if !self.roles.contains_key(role) {
                blockers.push(format!(
                    "Unknown PostgreSQL role {role:?} for tablespace {tablespace:?}"
                ));
            }
        }
        blockers.len() == before
    }

    fn check_grantors(
        &self,
        tablespace: &str,
        access: &Access,
        blockers: &mut Vec<String>,
    ) -> bool {
        let roles = [&access.owner]
            .into_iter()
            .chain(access.grants.iter().map(|grant| &grant.grantor))
            .collect::<BTreeSet<_>>();
        let before = blockers.len();
        for role in roles {
            if !self.can_set(role) {
                blockers.push(format!(
                    "Replaying grants for tablespace {tablespace:?} requires SET ROLE {role:?}"
                ));
            }
        }
        blockers.len() == before
    }
}

async fn identifier_limit(connection: &mut PgConnection) -> Result<usize, DbAdminError> {
    let limit: i32 =
        sqlx::query_scalar("SELECT pg_catalog.current_setting('max_identifier_length')::integer")
            .fetch_one(connection)
            .await?;
    usize::try_from(limit).map_err(|_| DbAdminError::Message("Invalid PostgreSQL identifier limit"))
}

fn valid_identifier(value: &str, limit: usize) -> bool {
    !value.is_empty() && value.len() <= limit && !value.contains('\0')
}

fn validate_name(name: &str, limit: usize) -> Result<(), DbAdminError> {
    if !valid_identifier(name, limit) || name.starts_with("pg_") {
        return Err(DbAdminError::Plan(format!(
            "Invalid or system PostgreSQL tablespace {name:?}"
        )));
    }
    Ok(())
}

fn normalize_location(location: &str) -> Option<String> {
    if !location.starts_with('/') || location.contains('\0') {
        return None;
    }
    let mut parts = Vec::new();
    for part in location.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    Some(format!("/{}", parts.join("/")))
}

async fn existing(
    connection: &mut PgConnection,
    names: &[String],
) -> Result<BTreeMap<String, Existing>, DbAdminError> {
    let access = acl::catalog_access(
        "t.spcowner",
        "t.spcacl",
        't',
        "pg_catalog.shobj_description(t.oid,'pg_tablespace')",
    );
    let rows: Vec<Existing> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT t.spcname::text AS name, t.oid::bigint AS oid,
                pg_catalog.pg_tablespace_location(t.oid) AS location,
                {access} AS access,
                coalesce((SELECT jsonb_object_agg(option_name,option_value)
                          FROM pg_catalog.pg_options_to_table(t.spcoptions)), '{{}}'::jsonb) AS options
         FROM pg_catalog.pg_tablespace t WHERE t.spcname::text=ANY($1)"
    ))).bind(names).fetch_all(connection).await?;
    let mut result = BTreeMap::new();
    for mut row in rows {
        normalize_options(&row.name, &mut row.options)?;
        result.insert(row.name.clone(), row);
    }
    Ok(result)
}

async fn available_directory(
    connection: &mut PgConnection,
    path: &str,
) -> Result<bool, DbAdminError> {
    Ok(sqlx::query_scalar(
        "SELECT CASE WHEN (pg_catalog.pg_stat_file($1,true)).isdir THEN
            NOT EXISTS (SELECT FROM pg_catalog.pg_tablespace t
                        WHERE pg_catalog.pg_tablespace_location(t.oid)=$1)
            AND NOT EXISTS (SELECT FROM pg_catalog.pg_ls_dir($1,true,false))
         ELSE false END",
    )
    .bind(path)
    .fetch_one(connection)
    .await?)
}

async fn occupied(connection: &mut PgConnection, oid: i64) -> Result<bool, DbAdminError> {
    // Relocations are not always in pg_shdepend. Files belonging to every database
    // are checked by pg_tablespace_databases, while catalog-only references are
    // checked in the shared catalog and in the current database.
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM pg_catalog.pg_tablespace_databases($1::bigint::oid))
             OR EXISTS(SELECT FROM pg_catalog.pg_database WHERE dattablespace=$1::bigint::oid)
             OR EXISTS(SELECT FROM pg_catalog.pg_class WHERE reltablespace=$1::bigint::oid)
             OR EXISTS(SELECT FROM pg_catalog.pg_shdepend
                       WHERE refclassid='pg_catalog.pg_tablespace'::regclass
                         AND refobjid=$1::bigint::oid)",
    )
    .bind(oid)
    .fetch_one(connection)
    .await?)
}

fn normalize_options(name: &str, options: &mut Options) -> Result<(), DbAdminError> {
    for (&option, value) in options {
        *value = option.normalized(value).ok_or_else(|| {
            DbAdminError::Plan(format!(
                "Invalid {} for PostgreSQL tablespace {name:?}",
                option.sql(),
            ))
        })?;
    }
    Ok(())
}

fn render_options<'a>(options: impl Iterator<Item = (&'a OptionName, &'a String)>) -> String {
    let values = options
        .map(|(key, value)| format!("{} = {}", key.sql(), literal(value)))
        .collect::<Vec<_>>();
    if values.is_empty() {
        String::new()
    } else {
        format!(" WITH ({})", values.join(", "))
    }
}

fn compare_options(
    quoted: &str,
    current: &Options,
    desired: &Options,
    statements: &mut Vec<String>,
) {
    let removed = current
        .keys()
        .filter(|key| !desired.contains_key(key))
        .map(|key| key.sql())
        .collect::<Vec<_>>();
    if !removed.is_empty() {
        statements.push(format!(
            "ALTER TABLESPACE {quoted} RESET ({})",
            removed.join(", ")
        ));
    }
    let changed = desired
        .iter()
        .filter(|(key, value)| current.get(key) != Some(value))
        .map(|(key, value)| format!("{} = {}", key.sql(), literal(value)))
        .collect::<Vec<_>>();
    if !changed.is_empty() {
        statements.push(format!(
            "ALTER TABLESPACE {quoted} SET ({})",
            changed.join(", ")
        ));
    }
}

fn default_grants(owner: &str) -> BTreeSet<Grant> {
    BTreeSet::from([Grant {
        grantor: owner.into(),
        grantee: Some(owner.into()),
        grantable: false,
        privilege: Some(Privilege::Create),
    }])
}

fn access_statement(name: &str, access: &Access) -> Result<String, DbAdminError> {
    acl::replace(
        &access.grants,
        &access.owner,
        &format!("TABLESPACE {}", ident(name)),
        &format!(
            "SELECT DISTINCT a.grantee FROM pg_catalog.pg_tablespace t
             CROSS JOIN LATERAL pg_catalog.aclexplode(coalesce(t.spcacl,pg_catalog.acldefault('t',t.spcowner))) a
             WHERE t.spcname = {}",
            literal(name),
        ),
    ).ok_or(DbAdminError::Message("Invalid tablespace CREATE grant chain"))
}
