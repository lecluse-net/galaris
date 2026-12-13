use std::fmt::Write;

use super::{
    DbAdminError, LOCK_KEY, Plan, Sender, SnapshotComparison, Step, Structural, ident, literal,
    qualified,
};
use crate::core::dbadmin::ddl::sql_tokens::top_level;

impl SnapshotComparison {
    /// Render a fixed-order PostgreSQL script for the supplied source snapshot.
    /// Native DbAdmin apply remains necessary for dependency retries and
    /// guarded DDL that the script cannot reproduce.
    pub fn postgresql_script(self, prune: bool) -> Result<String, DbAdminError> {
        self.plan(prune)?.render_script()
    }
}

impl Plan {
    fn render_script(self) -> Result<String, DbAdminError> {
        if !self.blockers.is_empty() {
            return Err(DbAdminError::Plan(self.blockers.join("\n")));
        }
        if self.steps.is_empty() {
            return Ok("-- No DDL statements.\n".into());
        }
        let mut script = format!(
            "-- PostgreSQL DDL for a database matching the source snapshot.\n\
             -- Fixed order. Missing dependencies abort the transaction.\n\
             BEGIN;\n\
             SET LOCAL array_nulls = on;\n\
             SET LOCAL standard_conforming_strings = on;\n\
             SELECT pg_catalog.pg_advisory_xact_lock({LOCK_KEY}::bigint);\n"
        );
        for step in &self.steps {
            step.write_script(&mut script)?;
        }
        script.push_str("COMMIT;\n");
        Ok(script)
    }
}

impl Step {
    fn write_script(&self, script: &mut String) -> Result<(), DbAdminError> {
        let object = qualified(&self.event.schema, &self.event.object);
        let unsupported = |reason| {
            DbAdminError::Plan(format!(
                "Cannot export a PostgreSQL script for {object}: {reason}; use DbAdmin DDL apply"
            ))
        };
        if self.drops_generation() {
            return Err(unsupported(
                "changing column generation requires the native catalogue guard",
            ));
        }
        if self.replaces_trigger() {
            return Err(unsupported(
                "trigger replacement requires the native catalogue guard",
            ));
        }
        if matches!(
            self.event.sender,
            Sender::Structural(Structural::Subscription)
        ) {
            return Err(unsupported(
                "subscription changes require native DbAdmin handling",
            ));
        }
        let statement = self.sql.trim_end();
        let statement = statement.strip_suffix(';').unwrap_or(statement).trim_end();
        if top_level(statement).is_none_or(|tokens| tokens.is_empty()) {
            return Err(unsupported(
                "the plan step is not representable as a single safe statement",
            ));
        }
        writeln!(
            script,
            "\nSET LOCAL search_path = {};",
            ident(&self.event.schema)
        )
        .unwrap();
        let mut body = String::from("BEGIN\n");
        if let Some(table) = self.recursive_alter_table() {
            let table = qualified(&self.event.schema, table);
            writeln!(body, "LOCK TABLE ONLY {table} IN ACCESS EXCLUSIVE MODE;").unwrap();
            let scope_error = literal(&format!("DDL script cannot alter {table} recursively"));
            writeln!(body,
                "IF EXISTS (SELECT FROM pg_catalog.pg_inherits WHERE inhparent = {}::pg_catalog.regclass)
                 THEN RAISE EXCEPTION USING ERRCODE = '0A000', MESSAGE = {scope_error};
                 END IF;",
                literal(&table),
            ).unwrap();
        }
        // A SQL literal prevents psql from interpreting variables or
        // backslash commands inside a DDL fragment.
        writeln!(body, "EXECUTE {};\nEND", literal(statement)).unwrap();
        writeln!(script, "DO {};", literal(&body)).unwrap();
        Ok(())
    }
}
