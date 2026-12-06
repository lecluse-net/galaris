use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use super::{ident, literal, qualified, valid_schema};
use crate::core::dbadmin::DbAdminError;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(in crate::core::dbadmin) enum Selection {
    Default,
    Name(String),
}

const DATABASE_DEFAULT: &str = "SELECT ts.spcname FROM pg_catalog.pg_database db
    JOIN pg_catalog.pg_tablespace ts ON ts.oid = db.dattablespace
    WHERE db.datname = pg_catalog.current_database()";

impl Selection {
    pub(in crate::core::dbadmin) fn valid(&self) -> bool {
        match self {
            Self::Default => true,
            Self::Name(name) => valid_name(name),
        }
    }

    pub(in crate::core::dbadmin) fn clause(&self) -> String {
        match self {
            Self::Default => String::new(),
            Self::Name(name) => format!(" TABLESPACE {}", ident(name)),
        }
    }

    pub(in crate::core::dbadmin) fn create(&self, sql: &str, partition: Option<&str>) -> String {
        let (space, guard) = match self {
            Self::Default => ("''".to_owned(), String::new()),
            Self::Name(name) => {
                let name = literal(name);
                let guard = format!(
                    "IF NOT EXISTS (SELECT FROM pg_catalog.pg_tablespace WHERE spcname = {name})
                     THEN RAISE EXCEPTION 'Requested tablespace does not exist' USING ERRCODE = '42704';
                     END IF;"
                );
                (name, guard)
            }
        };
        let restore_partition_default = match (self, partition) {
            (Self::Default, Some(table)) => format!(
                "IF (SELECT reltablespace <> 0 FROM pg_catalog.pg_class WHERE oid = {}::pg_catalog.regclass)
                 THEN EXECUTE {} || pg_catalog.quote_ident(({DATABASE_DEFAULT}));
                 END IF;",
                literal(table),
                literal(&format!("ALTER TABLE ONLY {table} SET TABLESPACE ")),
            ),
            _ => String::new(),
        };
        let block = format!(
            "DECLARE saved_space text := pg_catalog.current_setting('default_tablespace');
             BEGIN {guard}
             PERFORM pg_catalog.set_config('default_tablespace', {space}, true);
             EXECUTE {};
             {restore_partition_default}
             PERFORM pg_catalog.set_config('default_tablespace', saved_space, true);
             END",
            literal(sql)
        );
        format!("DO {}", literal(&block))
    }

    pub(in crate::core::dbadmin) fn alter(&self, command: &str) -> String {
        match self {
            Self::Name(name) => format!("{command} SET TABLESPACE {}", ident(name)),
            Self::Default => {
                let prefix = literal(&format!("{command} SET TABLESPACE "));
                let block = format!(
                    "BEGIN EXECUTE {prefix} || pg_catalog.quote_ident(({DATABASE_DEFAULT})); END"
                );
                format!("DO {}", literal(&block))
            }
        }
    }

    fn sql_value(&self) -> String {
        match self {
            Self::Name(name) => literal(name),
            Self::Default => format!("({DATABASE_DEFAULT})"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::core::dbadmin) struct PartitionIndex {
    pub root_schema: String,
    pub root_index: String,
    pub tablespace: Selection,
}

impl PartitionIndex {
    pub(in crate::core::dbadmin) fn key(&self) -> (&str, &str) {
        (&self.root_schema, &self.root_index)
    }

    pub(in crate::core::dbadmin) fn valid(&self) -> bool {
        valid_schema(&self.root_schema)
            && valid_name(&self.root_schema)
            && valid_name(&self.root_index)
            && self.tablespace.valid()
    }

    pub(in crate::core::dbadmin) fn alter(&self, table: &str) -> String {
        let root = literal(&qualified(&self.root_schema, &self.root_index));
        let table = literal(table);
        let space = self.tablespace.sql_value();
        let block = format!(
            "DECLARE index_name text;
             BEGIN
                SELECT pg_catalog.format('%I.%I', ns.nspname, c.relname) INTO index_name
                FROM pg_catalog.pg_index i JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
                JOIN pg_catalog.pg_namespace ns ON ns.oid = c.relnamespace
                WHERE i.indrelid = {table}::pg_catalog.regclass AND c.relispartition
                  AND pg_catalog.pg_partition_root(c.oid::pg_catalog.regclass) = {root}::pg_catalog.regclass;
                IF index_name IS NULL THEN RAISE EXCEPTION 'Partition index not found' USING ERRCODE = '42704'; END IF;
                EXECUTE 'ALTER INDEX ' || index_name || ' SET TABLESPACE ' || pg_catalog.quote_ident({space});
             END"
        );
        format!("DO {}", literal(&block))
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 63 && !name.contains('\0')
}

pub(in crate::core::dbadmin) async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeMap<String, Selection>, DbAdminError> {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT c.relname::text, ts.spcname::text
         FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         LEFT JOIN pg_catalog.pg_tablespace ts ON ts.oid = c.reltablespace
         WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'm', 'i', 'I')",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, space)| (name, space.map_or(Selection::Default, Selection::Name)))
        .collect())
}

pub(in crate::core::dbadmin) async fn partition_indexes(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<BTreeMap<String, Vec<PartitionIndex>>, DbAdminError> {
    let rows: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT t.relname::text, root_ns.nspname::text, root.relname::text, ts.spcname::text
         FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_index i ON i.indexrelid = c.oid
         JOIN pg_catalog.pg_class t ON t.oid = i.indrelid
         JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace
         JOIN pg_catalog.pg_class root ON root.oid = pg_catalog.pg_partition_root(c.oid::pg_catalog.regclass)
         JOIN pg_catalog.pg_index root_index ON root_index.indexrelid = root.oid AND root_index.indisvalid
         JOIN pg_catalog.pg_namespace root_ns ON root_ns.oid = root.relnamespace
         LEFT JOIN pg_catalog.pg_tablespace ts ON ts.oid = c.reltablespace
         WHERE n.nspname = $1 AND c.relispartition AND i.indisvalid
           AND NOT EXISTS (
               SELECT FROM pg_catalog.pg_depend d WHERE d.classid = 'pg_catalog.pg_class'::regclass
               AND d.objid IN (c.oid, t.oid, root.oid) AND d.deptype = 'e'
           )
         ORDER BY root_ns.nspname, root.relname",
    )
    .bind(schema)
    .fetch_all(connection)
    .await?;
    let mut placements = BTreeMap::<_, Vec<_>>::new();
    for (table, root_schema, root_index, space) in rows {
        placements.entry(table).or_default().push(PartitionIndex {
            root_schema,
            root_index,
            tablespace: space.map_or(Selection::Default, Selection::Name),
        });
    }
    Ok(placements)
}
