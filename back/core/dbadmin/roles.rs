use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{Connection, FromRow, PgConnection};

use super::{
    DbAdminError, LOCK_KEY,
    ddl::{ident, literal},
};

mod rename;
mod settings;

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    roles: BTreeMap<String, Definition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    memberships: Vec<Membership>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    rename_roles: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    remove_roles: BTreeSet<String>,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Definition {
    superuser: bool,
    inherit: bool,
    create_role: bool,
    create_db: bool,
    login: bool,
    replication: bool,
    bypass_rls: bool,
    connection_limit: i32,
    valid_until: Option<String>,
    comment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    settings: Option<settings::Parameters>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    database_settings: BTreeMap<String, settings::Parameters>,
}

impl Default for Definition {
    fn default() -> Self {
        Self {
            superuser: false,
            inherit: true,
            create_role: false,
            create_db: false,
            login: false,
            replication: false,
            bypass_rls: false,
            connection_limit: -1,
            valid_until: None,
            comment: None,
            settings: None,
            database_settings: BTreeMap::new(),
        }
    }
}

impl Definition {
    fn options(&self, current: &Self) -> Vec<String> {
        let mut options = [
            ("SUPERUSER", self.superuser, current.superuser),
            ("INHERIT", self.inherit, current.inherit),
            ("CREATEROLE", self.create_role, current.create_role),
            ("CREATEDB", self.create_db, current.create_db),
            ("LOGIN", self.login, current.login),
            ("REPLICATION", self.replication, current.replication),
            ("BYPASSRLS", self.bypass_rls, current.bypass_rls),
        ]
        .into_iter()
        .filter(|&(_, wanted, existing)| wanted != existing)
        .map(|(keyword, wanted, _)| format!("{}{keyword}", if wanted { "" } else { "NO" }))
        .collect::<Vec<_>>();
        if self.connection_limit != current.connection_limit {
            options.push(format!("CONNECTION LIMIT {}", self.connection_limit));
        }
        if self.valid_until != current.valid_until {
            options.push(format!(
                "VALID UNTIL {}",
                literal(self.valid_until.as_deref().unwrap_or("infinity"))
            ));
        }
        options
    }
}

#[derive(Debug, Clone, Deserialize, FromRow, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Membership {
    role: String,
    member: String,
    grantor: String,
    admin: bool,
    inherit: bool,
    set: bool,
}

type GrantKey = (String, String, String);

impl Membership {
    fn key(&self) -> GrantKey {
        (self.role.clone(), self.member.clone(), self.grantor.clone())
    }

    fn grant(&self) -> String {
        format!(
            "GRANT {} TO {} WITH ADMIN {}, INHERIT {}, SET {} GRANTED BY {}",
            ident(&self.role),
            ident(&self.member),
            self.admin,
            self.inherit,
            self.set,
            ident(&self.grantor)
        )
    }

    fn revoke(&self, admin_only: bool) -> String {
        let scope = if admin_only { "ADMIN OPTION FOR " } else { "" };
        format!(
            "REVOKE {scope}{} FROM {} GRANTED BY {} RESTRICT",
            ident(&self.role),
            ident(&self.member),
            ident(&self.grantor)
        )
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Plan {
    pub steps: Vec<String>,
    pub blockers: Vec<String>,
}

async fn set_context(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        "SET LOCAL search_path TO pg_catalog;
         SET LOCAL TIME ZONE 'UTC';
         SET LOCAL DateStyle TO 'ISO, YMD'",
    )
    .execute(connection)
    .await?;
    Ok(())
}

async fn definitions(
    connection: &mut PgConnection,
    names: &[String],
) -> Result<BTreeMap<String, Definition>, sqlx::Error> {
    Ok(
        sqlx::query_as::<_, (String, sqlx::types::Json<Definition>)>(
            "SELECT rolname::text, to_jsonb(attributes)
         FROM pg_roles
         CROSS JOIN LATERAL (
           SELECT rolsuper AS superuser, rolinherit AS inherit, rolcreaterole AS create_role,
                  rolcreatedb AS create_db, rolcanlogin AS login, rolreplication AS replication,
                  rolbypassrls AS bypass_rls, rolconnlimit AS connection_limit,
                  NULLIF(rolvaliduntil, 'infinity')::text AS valid_until,
                  shobj_description(oid, 'pg_authid') AS comment
         ) attributes
         WHERE rolname::text = ANY($1)",
        )
        .bind(names)
        .fetch_all(connection)
        .await?
        .into_iter()
        .map(|(name, definition)| (name, definition.0))
        .collect(),
    )
}

async fn memberships(connection: &mut PgConnection) -> Result<Vec<Membership>, sqlx::Error> {
    sqlx::query_as(
        "SELECT r.rolname::text AS role, m.rolname::text AS member, g.rolname::text AS grantor,
                a.admin_option AS admin, a.inherit_option AS inherit, a.set_option AS set
         FROM pg_auth_members a
         JOIN pg_roles r ON r.oid = a.roleid
         JOIN pg_roles m ON m.oid = a.member
         JOIN pg_roles g ON g.oid = a.grantor
         ORDER BY r.rolname, m.rolname, g.rolname",
    )
    .fetch_all(connection)
    .await
}

async fn validate<'a>(
    connection: &mut PgConnection,
    managed: impl Iterator<Item = &'a String>,
    references: impl Iterator<Item = &'a String>,
) -> Result<usize, DbAdminError> {
    let max: i32 = sqlx::query_scalar("SELECT current_setting('max_identifier_length')::int")
        .fetch_one(connection)
        .await?;
    let max = max as usize;
    for (name, is_managed) in managed
        .map(|name| (name, true))
        .chain(references.map(|name| (name, false)))
    {
        if name.is_empty()
            || name.len() > max
            || name.contains('\0')
            || is_managed && name.starts_with("pg_")
        {
            return Err(DbAdminError::Plan(format!(
                "Invalid managed role or membership identifier {name:?}"
            )));
        }
    }
    Ok(max)
}

impl Manifest {
    pub async fn export(
        connection: &mut PgConnection,
        names: &[String],
    ) -> Result<Self, DbAdminError> {
        let mut tx = connection.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
        set_context(&mut tx).await?;
        validate(&mut tx, names.iter(), std::iter::empty()).await?;
        let mut roles = definitions(&mut tx, names).await?;
        for name in names {
            if !roles.contains_key(name) {
                return Err(DbAdminError::Plan(format!(
                    "Unknown PostgreSQL role {name:?}"
                )));
            }
        }
        let mut captured_settings = settings::inspect(&mut tx, names).await?;
        for (name, definition) in &mut roles {
            let scopes = captured_settings.remove(name).unwrap_or_default();
            definition.settings = Some(scopes.global);
            definition.database_settings = scopes.databases;
        }
        let memberships = memberships(&mut tx)
            .await?
            .into_iter()
            .filter(|membership| roles.contains_key(&membership.member))
            .collect();
        tx.commit().await?;
        Ok(Self {
            roles,
            memberships,
            rename_roles: BTreeMap::new(),
            remove_roles: BTreeSet::new(),
        })
    }

    pub async fn reconcile(
        mut self,
        connection: &mut PgConnection,
        prune: bool,
        apply: bool,
    ) -> Result<Plan, DbAdminError> {
        let mut tx = connection.begin().await?;
        if !apply {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
                .execute(&mut *tx)
                .await?;
        }
        set_context(&mut tx).await?;
        if apply {
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(LOCK_KEY)
                .execute(&mut *tx)
                .await?;
        }
        let identifier_limit = validate(
            &mut tx,
            self.roles
                .keys()
                .chain(self.remove_roles.iter())
                .chain(self.rename_roles.keys())
                .chain(self.rename_roles.values()),
            self.memberships
                .iter()
                .flat_map(|grant| [&grant.role, &grant.grantor]),
        )
        .await?;
        rename::validate(&self)?;
        for (name, definition) in &mut self.roles {
            if definition.connection_limit < -1
                || definition
                    .comment
                    .as_ref()
                    .is_some_and(|comment| comment.contains('\0'))
            {
                return Err(DbAdminError::Plan(format!(
                    "Invalid attributes for role {name:?}"
                )));
            }
            if definition.comment.as_deref() == Some("") {
                definition.comment = None;
            }
            if let Some(expiry) = &definition.valid_until {
                definition.valid_until =
                    sqlx::query_scalar("SELECT NULLIF($1::text::timestamptz, 'infinity')::text")
                        .bind(expiry)
                        .fetch_one(&mut *tx)
                        .await?;
            }
            if let Some(global) = &mut definition.settings {
                settings::normalize(name, global, identifier_limit)?;
            }
            for (database, configuration) in &mut definition.database_settings {
                if database.is_empty() || database.contains('\0') {
                    return Err(DbAdminError::Plan(format!(
                        "Invalid database identifier {database:?} for role {name:?}"
                    )));
                }
                settings::normalize(name, configuration, identifier_limit)?;
            }
        }
        let plan = self.plan(&mut tx, prune).await?;
        if apply && plan.blockers.is_empty() {
            for (index, step) in plan.steps.iter().enumerate() {
                sqlx::query(sqlx::AssertSqlSafe(step.as_str())).execute(&mut *tx).await.map_err(|error| {
                    DbAdminError::Plan(format!(
                        "Role reconciliation statement {} failed: {}",
                        index + 1,
                        DbAdminError::from(error)
                    ))
                })?;
            }
            let remaining = self.plan(&mut tx, prune).await?;
            if !remaining.steps.is_empty() || !remaining.blockers.is_empty() {
                return Err(DbAdminError::Message(
                    "PostgreSQL role changes did not converge",
                ));
            }
        }
        tx.commit().await?;
        Ok(plan)
    }

    async fn plan(&self, connection: &mut PgConnection, prune: bool) -> Result<Plan, DbAdminError> {
        let mut plan = Plan::default();
        if !self.remove_roles.is_empty() && !prune {
            plan.blockers.push("Role removal requires --prune".into());
        }
        for name in &self.remove_roles {
            if self.roles.contains_key(name) {
                return Err(DbAdminError::Plan(format!(
                    "Role {name:?} is both managed and marked for removal"
                )));
            }
        }
        let names = self
            .roles
            .keys()
            .chain(self.remove_roles.iter())
            .chain(self.rename_roles.keys())
            .cloned()
            .collect::<Vec<_>>();
        let mut current = definitions(connection, &names).await?;
        let aliases = rename::plan(self, connection, &current, &mut plan).await?;
        let configured_roles = self
            .roles
            .iter()
            .filter_map(|(name, definition)| {
                (definition.settings.is_some() || !definition.database_settings.is_empty())
                    .then(|| name.clone())
            })
            .chain(aliases.keys().cloned())
            .collect::<Vec<_>>();
        let mut current_settings = settings::inspect(connection, &configured_roles).await?;
        for (source, target) in &aliases {
            if let Some(definition) = current.remove(source) {
                current.insert(target.clone(), definition);
            }
            if let Some(scopes) = current_settings.remove(source) {
                current_settings.insert(target.clone(), scopes);
            }
        }
        let databases = self
            .roles
            .values()
            .flat_map(|definition| definition.database_settings.keys().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        for database in settings::missing_databases(connection, &databases).await? {
            plan.blockers.push(format!(
                "Unknown PostgreSQL database {database:?} referenced by role settings"
            ));
        }
        let defaults = Definition::default();
        let empty = settings::Scopes::default();
        for (name, wanted) in &self.roles {
            let existing = current.get(name);
            let baseline = existing.unwrap_or(&defaults);
            let options = wanted.options(baseline);
            let quoted = ident(name);
            let with = if options.is_empty() {
                String::new()
            } else {
                format!(" WITH {}", options.join(" "))
            };
            if existing.is_none() {
                plan.steps.push(format!("CREATE ROLE {quoted}{with}"));
            } else if !options.is_empty() {
                plan.steps.push(format!("ALTER ROLE {quoted}{with}"));
            }
            if wanted.comment != baseline.comment {
                let comment = wanted
                    .comment
                    .as_deref()
                    .map_or_else(|| "NULL".into(), literal);
                plan.steps
                    .push(format!("COMMENT ON ROLE {quoted} IS {comment}"));
            }
            let configured = current_settings.get(name).unwrap_or(&empty);
            let target = format!("ALTER ROLE {quoted}");
            if let Some(global) = &wanted.settings {
                settings::plan(&target, &configured.global, global, &mut plan.steps);
            }
            for (database, configuration) in &wanted.database_settings {
                settings::plan(
                    &format!("{target} IN DATABASE {}", ident(database)),
                    configured.databases.get(database).unwrap_or(&empty.global),
                    configuration,
                    &mut plan.steps,
                );
            }
        }
        let mut desired = BTreeMap::new();
        let mut external = BTreeSet::new();
        for membership in &self.memberships {
            if !self.roles.contains_key(&membership.member)
                || self.remove_roles.contains(&membership.role)
                || self.remove_roles.contains(&membership.grantor)
                || self.rename_roles.contains_key(&membership.role)
                || self.rename_roles.contains_key(&membership.grantor)
                || desired.insert(membership.key(), membership).is_some()
            {
                return Err(DbAdminError::Plan(format!(
                    "Duplicate or out-of-scope membership {:?}",
                    membership.key()
                )));
            }
            for name in [&membership.role, &membership.grantor] {
                if !self.roles.contains_key(name) {
                    external.insert(name.clone());
                }
            }
        }
        let external = external.into_iter().collect::<Vec<_>>();
        for (name, exists) in external.iter().zip(
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT FROM pg_roles WHERE rolname::text = requested.name)
                 FROM unnest($1::text[]) WITH ORDINALITY AS requested(name, position)
                 ORDER BY requested.position",
            )
            .bind(&external)
            .fetch_all(&mut *connection)
            .await?,
        ) {
            if !exists {
                plan.blockers.push(format!(
                    "Missing PostgreSQL role {name:?} referenced by a membership"
                ));
            }
        }
        // PostgreSQL records root grants under the bootstrap superuser (OID 10),
        // which need not be named postgres.
        let bootstrap: String =
            sqlx::query_scalar("SELECT rolname::text FROM pg_roles WHERE oid = 10")
                .fetch_one(&mut *connection)
                .await?;
        let mut current_memberships = memberships(connection).await?;
        for membership in &mut current_memberships {
            for name in [
                &mut membership.role,
                &mut membership.member,
                &mut membership.grantor,
            ] {
                if let Some(target) = aliases.get(name) {
                    *name = target.clone();
                }
            }
        }
        self.plan_memberships(
            current_memberships,
            desired,
            aliases.get(&bootstrap).unwrap_or(&bootstrap),
            prune,
            &mut plan,
        );
        if prune {
            for name in &self.remove_roles {
                if current.contains_key(name) {
                    plan.steps.push(format!("DROP ROLE {}", ident(name)));
                }
            }
        }
        Ok(plan)
    }

    fn plan_memberships(
        &self,
        current: Vec<Membership>,
        desired: BTreeMap<GrantKey, &Membership>,
        bootstrap: &str,
        prune: bool,
        plan: &mut Plan,
    ) {
        let mut active = current
            .into_iter()
            .map(|grant| (grant.key(), grant))
            .collect::<BTreeMap<_, _>>();
        let mut revokes = active
            .iter()
            .filter_map(|(key, existing)| match desired.get(key) {
                Some(wanted) if existing.admin && !wanted.admin => Some((key.clone(), true)),
                None if prune && self.roles.contains_key(&existing.member) => {
                    Some((key.clone(), false))
                }
                _ => None,
            })
            .collect::<BTreeMap<_, _>>();
        let mut grants = desired
            .into_iter()
            .filter(|(key, wanted)| {
                let Some(existing) = active.get(key) else {
                    return true;
                };
                existing.inherit != wanted.inherit
                    || existing.set != wanted.set
                    || !existing.admin && wanted.admin
            })
            .collect::<BTreeMap<_, _>>();

        while !grants.is_empty() || !revokes.is_empty() {
            if let Some((key, grant)) = grants.iter().find(|&(key, grant)| {
                // Downgrades go through REVOKE RESTRICT before altering other flags.
                !revokes.contains_key(key)
                    && can_grant(grant, &active, bootstrap)
                    && (active.contains_key(key) || !reaches(&grant.role, &grant.member, &active))
            }) {
                let key = key.clone();
                plan.steps.push(grant.grant());
                active.insert(key.clone(), (*grant).clone());
                grants.remove(&key);
                continue;
            }
            if let Some((key, &admin_only)) =
                revokes.iter().find(|&(key, _)| can_revoke(key, &active))
            {
                let key = key.clone();
                let grant = active
                    .get_mut(&key)
                    .expect("pending revoke has an existing grant");
                plan.steps.push(grant.revoke(admin_only));
                if admin_only {
                    grant.admin = false;
                } else {
                    active.remove(&key);
                }
                revokes.remove(&key);
                continue;
            }
            for key in grants.keys().chain(revokes.keys()) {
                plan.blockers.push(format!("Cannot order the role membership change {key:?}; check membership cycles and ADMIN dependencies"));
            }
            break;
        }
    }
}

fn reaches(start: &str, target: &str, active: &BTreeMap<GrantKey, Membership>) -> bool {
    let mut pending = vec![start];
    let mut visited = BTreeSet::new();
    while let Some(member) = pending.pop() {
        if member == target {
            return true;
        }
        if visited.insert(member) {
            pending.extend(
                active
                    .values()
                    .filter(|grant| grant.member == member)
                    .map(|grant| grant.role.as_str()),
            );
        }
    }
    false
}

fn can_grant(grant: &Membership, active: &BTreeMap<GrantKey, Membership>, bootstrap: &str) -> bool {
    grant.grantor == bootstrap
        || active
            .values()
            .any(|entry| entry.role == grant.role && entry.member == grant.grantor && entry.admin)
}

fn can_revoke(key: &GrantKey, active: &BTreeMap<GrantKey, Membership>) -> bool {
    let (role, member, _) = key;
    !active[key].admin
        || active.iter().any(|(other, grant)| {
            other != key && &grant.role == role && &grant.member == member && grant.admin
        })
        || !active
            .values()
            .any(|grant| &grant.role == role && &grant.grantor == member)
}
