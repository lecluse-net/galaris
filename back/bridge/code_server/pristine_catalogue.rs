//! Prove the initial operator exception from PostgreSQL metadata, not query errors.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};

#[derive(Clone, Copy)]
pub(super) enum Catalogue {
    Modern,
    Published020,
}

pub(super) enum Layout {
    Console(Catalogue),
    Pristine,
    Other,
}

/// Called only inside the initial preflight's repeatable, read-only snapshot.
pub(super) async fn layout(db: &mut PgConnection) -> Result<Layout, Error> {
    // Refuse to prove absence using a substitute view, foreign table, or a
    // row-filtered catalogue. A mixed namespace is not an authoritative source.
    let rows = query(
        "SELECT c.relname::text AS name, c.relkind = 'r' AND NOT c.relrowsecurity AS physical,
            ARRAY(SELECT a.attname::text || ':' || CASE
                WHEN t.typnamespace = 'pg_catalog'::pg_catalog.regnamespace THEN t.typname::text
                ELSE 'nonbuiltin' END
                FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
                WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
                   AND a.attname IN ('id','active','code','connection_schema','global_params',
                                    'service_id','tool_id','connection_id','param_name','param_value')
            ) AS columns
         FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = 'public' AND c.relname IN ('services','tools','connections','connection_params')",
    )
    .fetch_all(&mut *db)
    .await?;
    if !rows.is_empty() {
        let mut services = None;
        let mut tools = None;
        let mut connections = None;
        let mut parameters = None;
        for row in rows {
            let relation = Relation {
                physical: row.try_get("physical")?,
                columns: row.try_get("columns")?,
            };
            match row.try_get::<&str, _>("name")? {
                "services" => services = Some(relation),
                "tools" => tools = Some(relation),
                "connections" => connections = Some(relation),
                "connection_params" => parameters = Some(relation),
                _ => return Ok(Layout::Other),
            }
        }
        let (Some(connections), Some(parameters)) = (connections, parameters) else {
            return Ok(Layout::Other);
        };
        if !parameters.matches(&[
            "connection_id:int4",
            "param_name:varchar",
            "param_value:text",
        ]) || !connections.matches(&["id:int4", "active:bool"])
        {
            return Ok(Layout::Other);
        }
        let catalogue = [
            "id:int4",
            "code:varchar",
            "connection_schema:jsonb",
            "global_params:jsonb",
        ];
        return Ok(match (services, tools) {
            (Some(modern), None)
                if modern.matches(&catalogue)
                    && connections.has("service_id:int4")
                    && !connections.has_column("tool_id") =>
            {
                Layout::Console(Catalogue::Modern)
            }
            (None, Some(published))
                if published.matches(&catalogue)
                    && connections.has("tool_id:int4")
                    && !connections.has_column("service_id") =>
            {
                Layout::Console(Catalogue::Published020)
            }
            _ => Layout::Other,
        });
    }

    // A real extension dependency, or an internal dependency chained to one,
    // is required. Names alone cannot exempt objects. The internal chain
    // includes the array types generated for extension-owned element types.
    let pristine: bool = query_scalar(
        r"WITH RECURSIVE visible_namespaces AS (
            SELECT oid, nspname FROM pg_catalog.pg_namespace
            WHERE nspname <> 'information_schema' AND left(nspname, 3) <> 'pg_'
        ), extension_objects(classid, objid) AS (
            SELECT d.classid, d.objid FROM pg_catalog.pg_depend d
            JOIN pg_catalog.pg_extension e ON e.oid = d.refobjid
            WHERE d.refclassid = 'pg_catalog.pg_extension'::regclass AND d.deptype = 'e'
                AND d.objsubid = 0 AND d.refobjsubid = 0
            UNION
            SELECT d.classid, d.objid FROM pg_catalog.pg_depend d
            JOIN extension_objects o ON o.classid = d.refclassid AND o.objid = d.refobjid
            WHERE d.deptype = 'i' AND d.objsubid = 0 AND d.refobjsubid = 0
        ), objects(classid, objid) AS (
            SELECT 'pg_catalog.pg_namespace'::regclass, oid FROM visible_namespaces
            WHERE nspname <> 'public'
            UNION ALL
            SELECT 'pg_catalog.pg_class'::regclass, oid FROM pg_catalog.pg_class
            WHERE relnamespace IN (SELECT oid FROM visible_namespaces)
            UNION ALL
            SELECT 'pg_catalog.pg_type'::regclass, oid FROM pg_catalog.pg_type
            WHERE typnamespace IN (SELECT oid FROM visible_namespaces)
            UNION ALL
            SELECT 'pg_catalog.pg_proc'::regclass, oid FROM pg_catalog.pg_proc
            WHERE pronamespace IN (SELECT oid FROM visible_namespaces)
            UNION ALL
            SELECT d.classid, d.objid FROM pg_catalog.pg_depend d
            WHERE d.refclassid = 'pg_catalog.pg_namespace'::regclass
                AND d.refobjid IN (SELECT oid FROM visible_namespaces)
                AND d.objsubid = 0 AND d.refobjsubid = 0
            UNION ALL
            SELECT 'pg_catalog.pg_event_trigger'::regclass, oid FROM pg_catalog.pg_event_trigger
            UNION ALL
            SELECT 'pg_catalog.pg_publication'::regclass, oid FROM pg_catalog.pg_publication
            UNION ALL
            SELECT 'pg_catalog.pg_foreign_data_wrapper'::regclass, oid FROM pg_catalog.pg_foreign_data_wrapper
            UNION ALL
            SELECT 'pg_catalog.pg_foreign_server'::regclass, oid FROM pg_catalog.pg_foreign_server
            UNION ALL
            SELECT 'pg_catalog.pg_largeobject_metadata'::regclass, oid FROM pg_catalog.pg_largeobject_metadata
        )
        SELECT NOT EXISTS (
            SELECT 1 FROM objects o
            WHERE NOT (
                o.classid = 'pg_catalog.pg_extension'::regclass
                AND EXISTS (SELECT 1 FROM pg_catalog.pg_extension e WHERE e.oid = o.objid)
            ) AND NOT EXISTS (
                SELECT 1 FROM extension_objects e WHERE e.classid = o.classid AND e.objid = o.objid
            )
        )",
    )
    .fetch_one(db)
    .await?;
    Ok(if pristine {
        Layout::Pristine
    } else {
        Layout::Other
    })
}

struct Relation {
    physical: bool,
    columns: Vec<String>,
}

impl Relation {
    fn matches(&self, required: &[&str]) -> bool {
        self.physical && required.iter().all(|column| self.has(column))
    }

    fn has(&self, column: &str) -> bool {
        self.columns.iter().any(|actual| actual == column)
    }

    fn has_column(&self, name: &str) -> bool {
        self.columns.iter().any(|actual| {
            actual
                .split_once(':')
                .is_some_and(|(column, _)| column == name)
        })
    }
}
