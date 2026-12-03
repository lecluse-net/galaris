//! Inspect actual PostgreSQL references before retiring a Service.

use std::collections::BTreeMap;

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;

use crate::function_policy::State;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone, Copy)]
pub(super) struct Rule {
    pub id: i32,
    pub state: State,
}

pub(super) type Policies = BTreeMap<(i32, String, String), Rule>;

pub(super) async fn policies(tx: &mut Tx<'_>, db: &Settings, ids: &[i32], local: bool) -> Result<Policies, String> {
    let sql = if local {
        "SELECT id, connection_id AS owner, function_name, capability_kind, state, enabled
         FROM public.connection_function_state WHERE connection_id = ANY($1::integer[]) ORDER BY id FOR UPDATE"
    } else {
        "SELECT id, service_id AS owner, function_name, capability_kind, state, enabled
         FROM public.service_function_state WHERE service_id = ANY($1::integer[]) ORDER BY id FOR UPDATE"
    };
    let rows = query(sql).bind(ids).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "lock function policies for Service retirement", &error))?;
    rows.iter().map(|row| {
        let state = match row.try_get::<Option<&str>, _>("state")? {
            Some("ask") => State::Ask,
            Some("enabled") => State::Enabled,
            Some("disabled") => State::Disabled,
            _ if row.try_get("enabled")? => State::Enabled,
            _ => State::Disabled,
        };
        Ok(((row.try_get("owner")?, row.try_get("function_name")?, row.try_get("capability_kind")?),
            Rule { id: row.try_get("id")?, state }))
    }).collect::<Result<_, _>>()
        .map_err(|error| sql_diagnostic(db, "decode function policies for Service retirement", &error))
}

pub(super) async fn require_plain(tx: &mut Tx<'_>, db: &Settings, source: i32, code: &str) -> Result<(), String> {
    let custom: bool = query_scalar("
        SELECT EXISTS (
            SELECT 1 FROM jsonb_array_elements(jsonb_build_array(
                global_params, icon, catalog, mcp_config, rest_config, file_share_config,
                messenger_config, listener_config, mail_config, calendar_config, task_config
            )) v(value) WHERE v.value NOT IN ('null','false','0','\"\"','[]','{}')
        ) OR CASE WHEN jsonb_typeof(conversation_tools) = 'object' THEN EXISTS (
            SELECT 1 FROM jsonb_each(conversation_tools) v WHERE v.value NOT IN ('null','false','0','\"\"','[]','{}')
        ) ELSE true END FROM public.services WHERE id = $1")
        .bind(source).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "check whether the retired Service has custom settings", &error))?;
    if custom {
        Err(format!("Cannot merge {code}: custom Service settings require an explicit destination"))
    } else {
        Ok(())
    }
}

struct Guard {
    table: String,
    link: String,
    service: bool,
}

pub(super) struct ReferenceGuards(Vec<Guard>);

impl ReferenceGuards {
    pub(super) async fn load(
        tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<Self, String> {
        let rows = query("
            SELECT child_schema.nspname::text AS schema, child.relname::text AS relation,
                pg_catalog.format('%I.%I', child_schema.nspname, child.relname) AS qualified,
                fk.confrelid = 'public.services'::regclass AS service,
                string_agg(pg_catalog.format('dependent.%I = origin.%I', ca.attname, pa.attname),
                           ' AND ' ORDER BY columns.ordinality) AS link,
                array_agg(ca.attname::text ORDER BY columns.ordinality) AS child_columns,
                array_agg(pa.attname::text ORDER BY columns.ordinality) AS parent_columns
            FROM pg_catalog.pg_constraint fk
            JOIN pg_catalog.pg_class child ON child.oid = fk.conrelid
            JOIN pg_catalog.pg_namespace child_schema ON child_schema.oid = child.relnamespace
            CROSS JOIN LATERAL unnest(fk.conkey, fk.confkey) WITH ORDINALITY AS columns(c, p, ordinality)
            JOIN pg_catalog.pg_attribute ca ON ca.attrelid = child.oid AND ca.attnum = columns.c
            JOIN pg_catalog.pg_attribute pa ON pa.attrelid = fk.confrelid AND pa.attnum = columns.p
            WHERE fk.contype = 'f' AND fk.conparentid = 0
              AND fk.confrelid IN ('public.services'::regclass, 'public.connections'::regclass)
            GROUP BY fk.oid, child_schema.nspname, child.relname, fk.confrelid
            ORDER BY child_schema.nspname, child.relname, fk.oid")
            .fetch_all(&mut **tx).await
            .map_err(|e| sql_diagnostic(database, "enumerate Service retirement foreign keys", &e))?;
        let read = |e| sql_diagnostic(database, "decode Service retirement foreign keys", &e);
        let mut guards = Vec::new();
        for row in rows {
            let schema: &str = row.try_get("schema").map_err(read)?;
            let relation: &str = row.try_get("relation").map_err(read)?;
            let service: bool = row.try_get("service").map_err(read)?;
            let child: Vec<String> = row.try_get("child_columns").map_err(read)?;
            let parent: Vec<String> = row.try_get("parent_columns").map_err(read)?;
            // Only these exact canonical links are handled explicitly by the retirement.
            if schema == "public" && parent == ["id"] && match (service, relation) {
                (true, "connections" | "service_function_state" | "service_action_authorizations") => child == ["service_id"],
                (false, "connection_params" | "connection_function_state" | "service_action_authorizations") => child == ["connection_id"],
                _ => false,
            } {
                continue;
            }
            guards.push(Guard { table: row.try_get("qualified").map_err(read)?,
                link: row.try_get("link").map_err(read)?, service });
        }
        Ok(Self(guards))
    }

    pub(super) async fn require_no_dependents(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
        code: &str, service: i32, connections: &[i32],
    ) -> Result<(), String> {
        for guard in &self.0 {
            if !guard.service && connections.is_empty() { continue; }
            let (origin, predicate) = if guard.service { ("services", "origin.id = $1") }
                else { ("connections", "origin.id = ANY($1::integer[])") };
            // PostgreSQL format(%I) above quotes both relation and column names.
            let sql = format!("SELECT EXISTS (
                SELECT 1 FROM {} dependent JOIN public.{origin} origin ON {}
                WHERE {predicate})", guard.table, guard.link);
            let check = query_scalar::<_, bool>(&sql);
            let attached = if guard.service {
                check.bind(service).fetch_one(&mut **tx).await
            } else {
                check.bind(connections).fetch_one(&mut **tx).await
            }.map_err(|e| sql_diagnostic(database, "check Service retirement dependents", &e))?;
            if attached {
                return Err(format!("Cannot merge {code}: {} still references the retired Service", guard.table));
            }
        }
        Ok(())
    }
}
