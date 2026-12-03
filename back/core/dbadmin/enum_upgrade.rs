//! Preflight and apply a complete ENUM batch on an independently owned SQLx transaction.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Connection, PgConnection, Postgres, Settings, Transaction, query, query_scalar};
use serde::Deserialize;

use crate::APPLICATION_NAME;
use crate::enum_evidence::{Replacement, diagnostic, inspect_replacement, safe_labels};
use crate::postgres::identifier;

pub(crate) type Mappings = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnumRequest {
    pub(crate) database: Settings,
    pub(crate) transitions: Vec<Transition>,
    pub(crate) context: Option<SessionContext>,
    pub(crate) apply: bool,
    #[serde(default)]
    pub(crate) mappings: Mappings,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SessionContext {
    database_name: String,
    login: String,
    role: String,
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Transition {
    name: String,
    live_values: Vec<String>,
    target_values: Vec<String>,
}

/// Native upgrade owns this transaction so it can commit the ENUM batch and
/// its schema checkpoint together. No host role or caller mapping is accepted.
pub(crate) async fn apply_embedded(
    tx: &mut Transaction<'_, Postgres>, db: &Settings, transitions: &[Transition],
) -> Result<(), String> {
    let mappings: Mappings = serde_json::from_str(include_str!("schema/enum_mappings.json"))
        .map_err(|error| format!("invalid embedded DbAdmin ENUM mappings: {error}"))?;
    validate(transitions, &mappings)?;
    ddl(tx, db, "configure DbAdmin ENUM session", "SET LOCAL search_path TO pg_catalog, public, pg_temp").await?;
    apply_batch(tx, db, transitions, &mappings).await
}

enum Plan {
    Replay,
    Append,
    Replace(Replacement),
}

impl EnumRequest {
    pub(crate) async fn run(self) -> Result<(), String> {
        let db = &self.database;
        let mut mappings: Mappings = serde_json::from_str(include_str!("schema/enum_mappings.json"))
            .map_err(|error| format!("invalid embedded DbAdmin ENUM mappings: {error}"))?;
        for (name, mapping) in self.mappings {
            if mappings.insert(name.clone(), mapping).is_some() {
                return Err(format!("duplicate DbAdmin ENUM mapping for public.{name}"));
            }
        }
        if self.transitions.is_empty() {
            return Ok(());
        }
        validate(&self.transitions, &mappings)?;
        let mut conn = if self.apply {
            db.connect_for_write(APPLICATION_NAME).await
        } else {
            db.connect_read_only(APPLICATION_NAME).await
        }
        .map_err(|cause| format!("open DbAdmin ENUM connection: {cause}"))?;
        let mut tx = conn.begin().await.map_err(|error| diagnostic(db, "begin DbAdmin ENUM batch", &error))?;
        let result = async {
            // Catalog lookups cannot be shadowed by objects in another schema.
            ddl(&mut tx, db, "configure DbAdmin ENUM session", "SET LOCAL search_path TO pg_catalog, public, pg_temp").await?;
            if let Some(context) = self.context {
                let role: Option<String> = query_scalar(
                    "SELECT pg_catalog.set_config('role', $1, true)
                     WHERE pg_catalog.current_database()::text = $2 AND session_user::text = $3",
                )
                .bind(context.role)
                .bind(context.database_name)
                .bind(context.login)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|error| diagnostic(db, "set DbAdmin ENUM role", &error))?;
                if role.is_none() {
                    return Err("DbAdmin ENUM connection does not match the host database and login".into());
                }
            }
            let plans = self.transitions.as_slice();
            if self.apply {
                apply_batch(&mut tx, db, plans, &mappings).await
            } else {
                preflight(&mut tx, db, plans, &mappings).await.map(|_| ())
            }
        }.await;
        match result {
            Ok(()) if self.apply => tx.commit().await.map_err(|error| diagnostic(db, "commit DbAdmin ENUM batch", &error)),
            Ok(()) => tx.rollback().await.map_err(|error| diagnostic(db, "close DbAdmin ENUM preflight", &error)),
            Err(cause) => match tx.rollback().await {
                Ok(()) => Err(cause),
                Err(error) => Err(format!("{cause}\n{}", diagnostic(db, "rollback DbAdmin ENUM batch", &error))),
            },
        }
    }
}

impl Transition {
    fn additive(&self) -> bool {
        let live: BTreeSet<_> = self.live_values.iter().collect();
        self.target_values.iter().filter(|value| live.contains(value)).eq(self.live_values.iter())
    }

    fn replacements<'a>(&'a self, mappings: &'a Mappings) -> BTreeMap<&'a str, &'a str> {
        let mapping = mappings.get(&self.name);
        self.live_values.iter().map(|value| {
            (value.as_str(), mapping.and_then(|mapping| mapping.get(value)).unwrap_or(value).as_str())
        }).collect()
    }
}

fn validate(transitions: &[Transition], mappings: &Mappings) -> Result<(), String> {
    let mut names = BTreeSet::new();
    for transition in transitions {
        let name = &transition.name;
        identifier(name)?;
        if name.len() > 63 || !names.insert(name) {
            return Err(format!("invalid or duplicate DbAdmin ENUM name {name:?}"));
        }
        let target: BTreeSet<_> = transition.target_values.iter().map(String::as_str).collect();
        if target.is_empty() || target.len() != transition.target_values.len() {
            return Err(format!("Enum {name:?} must have nonempty, distinct target labels"));
        }
        if target.iter().any(|label| label.len() > 63 || label.contains('\0')) {
            return Err(format!("Enum {name:?} has an invalid target label (NUL or more than 63 bytes)"));
        }
        if !transition.additive() {
            let missing: Vec<_> = transition.replacements(mappings).into_iter()
                .filter(|(_, destination)| !target.contains(destination))
                .map(|(value, _)| format!("{value:?}")).collect();
            if !missing.is_empty() {
                return Err(format!("Enum {name:?} has no total mapping for: {}", missing.join(", ")));
            }
        }
    }
    Ok(())
}

async fn preflight(
    conn: &mut PgConnection,
    db: &Settings,
    transitions: &[Transition],
    mappings: &Mappings,
) -> Result<Vec<Plan>, String> {
    let mut plans = Vec::with_capacity(transitions.len());
    for transition in transitions {
        let name = &transition.name;
        let labels = safe_labels(conn, db, name).await?;
        plans.push(if labels == transition.target_values {
            Plan::Replay
        } else if labels != transition.live_values {
            return Err(format!("Enum public.{name} changed since inspection; recompute the upgrade plan"));
        } else if transition.additive() {
            Plan::Append
        } else {
            let destinations: BTreeSet<_> = transition.replacements(mappings).into_values().collect();
            let injective = destinations.len() == transition.live_values.len();
            Plan::Replace(inspect_replacement(conn, db, name, injective).await?)
        });
    }
    Ok(plans)
}

fn affected_tables(plans: &[Plan]) -> BTreeSet<String> {
    plans.iter().filter_map(|plan| match plan {
        Plan::Replace(plan) => Some(&plan.columns),
        _ => None,
    }).flatten().map(|column| column.table.clone()).collect()
}

async fn apply_batch(
    conn: &mut PgConnection,
    db: &Settings,
    transitions: &[Transition],
    mappings: &Mappings,
) -> Result<(), String> {
    let mut plans = preflight(conn, db, transitions, mappings).await?;
    let locked = affected_tables(&plans);
    for table in &locked {
        ddl(conn, db, "lock ENUM dependent table", &format!(
            "LOCK TABLE {} IN ACCESS EXCLUSIVE MODE", public(table)?,
        )).await?;
    }
    if !locked.is_empty() {
        plans = preflight(conn, db, transitions, mappings).await?;
        if !affected_tables(&plans).is_subset(&locked) {
            return Err("ENUM dependencies changed while acquiring locks; recompute the upgrade plan".into());
        }
    }
    for (transition, plan) in transitions.iter().zip(plans) {
        let result = match plan {
            Plan::Replay => Ok(()),
            Plan::Append => append_labels(conn, db, transition).await,
            Plan::Replace(plan) => replace_enum(conn, db, transition, mappings, plan).await,
        };
        result.map_err(|cause| format!("Enum public.{}: {cause}", transition.name))?;
    }
    for transition in transitions {
        if safe_labels(conn, db, &transition.name).await? != transition.target_values {
            return Err(format!("Enum public.{} did not converge; reverting the batch", transition.name));
        }
    }
    Ok(())
}

fn public(name: &str) -> Result<String, String> {
    Ok(format!("\"public\".{}", identifier(name)?))
}

fn literal(value: &str) -> String {
    format!("E'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
}

async fn ddl(conn: &mut PgConnection, db: &Settings, stage: &str, statement: &str) -> Result<(), String> {
    query(statement).persistent(false).execute(conn).await
        .map(|_| ()).map_err(|error| diagnostic(db, stage, &error))
}

async fn append_labels(conn: &mut PgConnection, db: &Settings, transition: &Transition) -> Result<(), String> {
    let enum_sql = public(&transition.name)?;
    let mut current: Vec<_> = transition.live_values.iter().map(String::as_str).collect();
    for (index, label) in transition.target_values.iter().enumerate() {
        let label = label.as_str();
        if current.contains(&label) {
            continue;
        }
        let position = transition.target_values[index + 1..].iter().find_map(|next| {
            current.iter().position(|existing| *existing == next).map(|pos| (pos, format!(" BEFORE {}", literal(next))))
        }).or_else(|| {
            transition.target_values[..index].iter().rev().find_map(|prev| {
                current.iter().position(|existing| *existing == prev).map(|pos| (pos + 1, format!(" AFTER {}", literal(prev))))
            })
        });
        let (insert_at, clause) = position.unwrap_or((current.len(), String::new()));
        ddl(conn, db, "add ENUM label", &format!(
            "ALTER TYPE {enum_sql} ADD VALUE IF NOT EXISTS {}{clause}", literal(label),
        )).await?;
        current.insert(insert_at, label);
    }
    Ok(())
}

async fn replace_enum(
    conn: &mut PgConnection, db: &Settings, transition: &Transition, mappings: &Mappings, plan: Replacement,
) -> Result<(), String> {
    let replacements = transition.replacements(mappings);
    // A fixed-size suffix avoids PostgreSQL truncation of both the type and its implicit array type.
    let suffix: String = query_scalar("SELECT replace(pg_catalog.gen_random_uuid()::text, '-', '')")
        .fetch_one(&mut *conn).await.map_err(|error| diagnostic(db, "allocate ENUM replacement name", &error))?;
    let temporary = public(&format!("dbadmin_enum_{suffix}"))?;
    let old_name = format!("dbadmin_old_{suffix}");
    let original = public(&transition.name)?;
    let labels: Vec<_> = transition.target_values.iter().map(|label| literal(label)).collect();
    let cases: Vec<_> = replacements.iter().map(|(source, destination)| {
        format!("WHEN {} THEN {}", literal(source), literal(destination))
    }).collect();
    ddl(conn, db, "create replacement ENUM", &format!(
        "CREATE TYPE {temporary} AS ENUM ({})", labels.join(", "),
    )).await?;
    for column in &plan.columns {
        let table = public(&column.table)?;
        let name = identifier(&column.name)?;
        if column.has_default {
            ddl(conn, db, "detach ENUM default", &format!("ALTER TABLE {table} ALTER COLUMN {name} DROP DEFAULT")).await?;
        }
        ddl(conn, db, "convert ENUM column", &format!(
            "ALTER TABLE {table} ALTER COLUMN {name} TYPE {temporary}
             USING (CASE WHEN {name} IS NULL THEN NULL ELSE
                    (CASE {name}::text {} ELSE {name}::text END)::{temporary} END)",
            cases.join(" "),
        )).await?;
    }
    ddl(conn, db, "retire previous ENUM name", &format!(
        "ALTER TYPE {original} RENAME TO {}", identifier(&old_name)?,
    )).await?;
    ddl(conn, db, "publish replacement ENUM", &format!(
        "ALTER TYPE {temporary} RENAME TO {}", identifier(&transition.name)?,
    )).await?;
    ddl(conn, db, "remove replaced ENUM", &format!("DROP TYPE {}", public(&old_name)?)).await?;
    for column in plan.columns.into_iter().filter(|column| column.has_default) {
        let default = match column.default_value {
            Some(value) => literal(replacements.get(value.as_str()).ok_or("unknown ENUM default during replacement")?),
            None => "NULL".to_owned(),
        };
        ddl(conn, db, "restore ENUM default", &format!(
            "ALTER TABLE {} ALTER COLUMN {} SET DEFAULT {default}::{original}",
            public(&column.table)?, identifier(&column.name)?,
        )).await?;
    }
    let defaults: Vec<Option<String>> = query_scalar(
        "SELECT DISTINCT CASE WHEN acl.grantee=0 THEN NULL ELSE pg_get_userbyid(acl.grantee)::text END
         FROM pg_type t JOIN pg_namespace n ON n.oid=t.typnamespace,
         LATERAL aclexplode(COALESCE(t.typacl,acldefault('T',t.typowner))) acl
         WHERE n.nspname='public' AND t.typname=$1::text",
    )
    .bind(&transition.name)
    .fetch_all(&mut *conn)
    .await
    .map_err(|error| diagnostic(db, "read default grants on replacement ENUM", &error))?;
    for grantee in defaults {
        let role = role_name(grantee.as_deref())?;
        ddl(conn, db, "remove default ENUM grant", &format!("REVOKE ALL ON TYPE {original} FROM {role}")).await?;
    }
    for grant in plan.grants {
        let role = role_name(grant.role.as_deref())?;
        let option = if grant.option { " WITH GRANT OPTION" } else { "" };
        ddl(conn, db, "restore ENUM grant", &format!("GRANT USAGE ON TYPE {original} TO {role}{option}")).await?;
    }
    if let Some(comment) = plan.comment {
        ddl(conn, db, "restore ENUM comment", &format!("COMMENT ON TYPE {original} IS {}", literal(&comment))).await?;
    }
    ddl(conn, db, "restore ENUM owner", &format!("ALTER TYPE {original} OWNER TO {}", identifier(&plan.owner)?)).await
}

fn role_name(role: Option<&str>) -> Result<String, String> {
    role.map_or_else(|| Ok("PUBLIC".into()), identifier)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transition(name: &str, live: &[&str], target: &[&str]) -> Transition {
        Transition {
            name: name.into(),
            live_values: live.iter().map(|label| (*label).into()).collect(),
            target_values: target.iter().map(|label| (*label).into()).collect(),
        }
    }

    #[test]
    fn requires_a_total_mapping_only_for_values_that_would_be_lost() {
        let mappings = serde_json::from_str(include_str!("schema/enum_mappings.json")).unwrap();
        assert!(validate(&[transition("taskstatus", &["CREATE", "BRIEFING"], &["CREATE", "DISPATCH"])], &mappings).is_ok());
        assert!(validate(&[transition("state", &["open", "retired"], &["open"])], &mappings).unwrap_err().contains("retired"));
        assert!(validate(&[transition("state", &["open"], &["before", "open", "after"])], &mappings).is_ok());
    }

    #[test]
    fn rejects_invalid_postgresql_labels_in_bytes() {
        let long = "é".repeat(32);
        for labels in [vec![], vec!["open", "open"], vec!["bad\0label"], vec![long.as_str()]] {
            assert!(validate(&[transition("state", &["open"], &labels)], &Mappings::new()).is_err());
        }
    }
}
