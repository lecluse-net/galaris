//! Own the complete Atlas pass, including the comparison schema lifecycle.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use tokio::signal::unix::{Signal, SignalKind, signal};
use galaris_database::Settings;

use crate::atlas::{self, Phase, Request};
use crate::atlas_target::{CleanupRequest, TargetRequest, validate_schema};
use crate::postgres::RequiredColumn;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AtlasRequest {
    database: Settings,
    schema: String,
    target_sql: Option<String>,
    timeout_ms: u32,
    dry_run: bool,
    expansion_config: Option<String>,
    nullable_columns: Vec<RequiredColumn>,
}

impl AtlasRequest {
    pub(crate) async fn run(self) -> Result<Applied, String> {
        AtlasSync {
            target: TargetRequest {
                database: self.database, schema: self.schema, target_sql: self.target_sql,
                statement_timeout_ms: self.timeout_ms, nullable_columns: self.nullable_columns,
            },
            timeout_ms: self.timeout_ms,
            dry_run: self.dry_run,
            expansion_config: self.expansion_config,
        }.run().await
    }
}

pub(crate) struct AtlasSync {
    pub(crate) target: TargetRequest,
    pub(crate) timeout_ms: u32,
    pub(crate) dry_run: bool,
    pub(crate) expansion_config: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Applied {
    pub(crate) plan: String,
    pub(crate) changed: bool,
}

impl AtlasSync {
    /// Ask the installed Atlas for each source-preserving DDL statement, not
    /// its truncated human report. The native coordinator commits these
    /// statements with its expansion receipt in one PostgreSQL transaction.
    pub(crate) async fn plan_expansion(&self) -> Result<Vec<String>, String> {
        validate_schema(&self.target.schema)?;
        if !self.dry_run || self.expansion_config.is_none() {
            return Err("native Atlas statement planning requires the expansion policy and dry-run mode".into());
        }
        let database = &self.target.database;
        let command = Request {
            source_url: database.schema_url("public", self.target.statement_timeout_ms)?,
            target_url: database.schema_url(&self.target.schema, self.target.statement_timeout_ms)?,
            expansion_config: self.expansion_config.clone(),
            phase: Phase::StructuredPlan,
            timeout_ms: u64::from(self.timeout_ms),
        };
        let mut shutdown = signal(SignalKind::terminate())
            .map_err(|error| format!("watch Atlas planning cancellation: {error}"))?;
        let result = async {
            tokio::select! {
                biased;
                _ = shutdown.recv() => return Err("Atlas synchronization interrupted before planning".into()),
                result = self.target.materialize() => result?,
            }
            structured_expansion(&execute(&command, &mut shutdown, database).await?)
        }.await;
        let cleanup = CleanupRequest { database: database.clone(), schema: self.target.schema.clone() };
        let cleanup = cleanup.cleanup().await.map_err(|error| {
            format!("remove Atlas comparison schema {}: {error}", self.target.schema)
        });
        finish(result, cleanup).map_err(|error| redact(database.scrub_secrets(&error)))
    }

    pub(crate) async fn run(&self) -> Result<Applied, String> {
        validate_schema(&self.target.schema)?;
        let mut shutdown = signal(SignalKind::terminate())
            .map_err(|error| format!("watch Atlas synchronization cancellation: {error}"))?;
        let database = &self.target.database;
        let result = self.apply(&mut shutdown).await;
        let cleanup = CleanupRequest {
            database: database.clone(),
            schema: self.target.schema.clone(),
        };
        let cleanup = cleanup.cleanup().await.map_err(|error| {
            format!("remove Atlas comparison schema {}: {error}", self.target.schema)
        });
        finish(result, cleanup).map_err(|error| redact(database.scrub_secrets(&error)))
    }

    async fn apply(&self, shutdown: &mut Signal) -> Result<Applied, String> {
        let database = &self.target.database;
        let mut command = Request {
            source_url: database.schema_url("public", self.target.statement_timeout_ms)?,
            target_url: database.schema_url(&self.target.schema, self.target.statement_timeout_ms)?,
            expansion_config: self.expansion_config.clone(),
            phase: Phase::Plan,
            timeout_ms: u64::from(self.timeout_ms),
        };
        tokio::select! {
            biased;
            _ = shutdown.recv() => return Err("Atlas synchronization interrupted before planning".into()),
            result = self.target.materialize() => result?,
        }
        let plan = execute(&command, shutdown, database).await?;
        validate_plan_scope(&plan)?;
        let changed = !plan.to_ascii_lowercase().contains("no changes to be made");
        if changed && !self.dry_run {
            command.phase = Phase::Apply;
            execute(&command, shutdown, database).await?;
        }
        let plan = bounded(redact(database.scrub_secrets(&plan)), 12_000);
        Ok(Applied { plan, changed })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StructuredPlan {
    driver: String,
    changes: StructuredChanges,
    plan: Option<StructuredFile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StructuredChanges {
    #[serde(default)]
    pending: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StructuredFile {
    file: StructuredStatements,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StructuredStatements {
    stmts: Vec<StructuredStatement>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StructuredStatement {
    text: String,
}

fn normalized_sql(text: &str) -> &str {
    let text = text.trim();
    text.strip_suffix(';').unwrap_or(text).trim_end()
}

fn standalone_index_name(sql: &str, operation: &str) -> Option<String> {
    let mut words = tokens(normalized_sql(sql));
    if !words.next()?.keyword(operation) || !words.next()?.keyword("INDEX") {
        return None;
    }
    let mut name = words.next()?;
    let mut next = words.next();
    if next.is_some_and(|word| word.keyword(".")) {
        if !(name.value == "public" || name.keyword("public")) {
            return None;
        }
        name = words.next()?;
        next = words.next();
    }
    if name.value.is_empty() || (!name.quoted && !name.value.chars().all(|c| c.is_alphanumeric() || c == '_')) {
        return None;
    }
    if operation == "DROP" && next.is_some()
        || operation == "CREATE" && !next.is_some_and(|word| word.keyword("ON"))
    {
        return None;
    }
    Some(if name.quoted { name.value.to_owned() } else { name.value.to_ascii_lowercase() })
}

fn deferred_index_replacements(statements: &[StructuredStatement]) -> Result<BTreeSet<usize>, String> {
    let mut dropped = std::collections::BTreeMap::new();
    let mut deferred = BTreeSet::new();
    for (index, statement) in statements.iter().enumerate() {
        if let Some(name) = standalone_index_name(&statement.text, "DROP") {
            if dropped.insert(name, index).is_some() {
                return Err("Atlas expansion repeats a standalone index drop".into());
            }
        } else if let Some(name) = standalone_index_name(&statement.text, "CREATE")
            && let Some(drop) = dropped.remove(&name)
        {
            // Atlas lowers a plain index modification into two statements.
            // Neither is needed until contraction. Do not blanket-skip
            // modify_index: Atlas also uses it for required replacements of
            // UNIQUE constraints in ALTER TABLE, including Connections.
            validate_plan_scope(&statement.text)?;
            deferred.extend([drop, index]);
        }
    }
    Ok(deferred)
}

fn structured_expansion(output: &str) -> Result<Vec<String>, String> {
    let report: StructuredPlan = serde_json::from_str(output).map_err(|_| "invalid structured Atlas expansion report")?;
    if report.driver != "postgres" { return Err("native Atlas expansion requires a PostgreSQL report".into()); }
    let statements = report.plan.map(|plan| plan.file.stmts).unwrap_or_default();
    if !statements.iter().map(|statement| normalized_sql(&statement.text))
        .eq(report.changes.pending.iter().map(|statement| normalized_sql(statement)))
    {
        return Err("Atlas structured expansion statements do not match its pending changes".into());
    }
    let deferred = deferred_index_replacements(&statements)?;
    statements.into_iter().enumerate().filter(|(index, _)| !deferred.contains(index)).map(|(index, statement)| {
        let mut words = tokens(&statement.text);
        let operation = words.next().ok_or("Atlas expansion contains an empty statement")?;
        let mut object = words.next().ok_or("Atlas expansion statement has no object type")?;
        if operation.keyword("CREATE") && object.keyword("UNIQUE") {
            object = words.next().ok_or("Atlas expansion unique object has no type")?;
        }
        let known_object = ["TABLE","TYPE","INDEX","SEQUENCE"].iter().any(|name| object.keyword(name));
        if !known_object || !["CREATE","ALTER","DROP"].iter().any(|name| operation.keyword(name))
            || (operation.keyword("DROP") && (object.keyword("TABLE") || object.keyword("INDEX")))
        {
            // Report the kind and location, not the SQL text. Column
            // defaults, quoted names and comments are not diagnostic data.
            let keyword = |word: Token<'_>, known: &'static [&'static str]| {
                known.iter().copied().find(|value| word.keyword(value)).unwrap_or("UNKNOWN")
            };
            let operation = keyword(operation, &["CREATE", "ALTER", "DROP", "COMMENT", "GRANT",
                "REVOKE", "SET", "INSERT", "UPDATE", "DELETE", "TRUNCATE"]);
            let object = keyword(object, &["TABLE", "TYPE", "INDEX", "SEQUENCE", "SCHEMA",
                "VIEW", "MATERIALIZED", "FUNCTION", "PROCEDURE", "TRIGGER", "ON"]);
            return Err(format!("Atlas expansion contains an unapproved DDL operation at statement {} ({operation} {object})", index + 1));
        }
        let mut previous_drop = false;
        for token in words {
            if previous_drop && token.keyword("COLUMN") {
                return Err("Atlas expansion would remove a source column".into());
            }
            previous_drop = token.keyword("DROP");
        }
        validate_plan_scope(&statement.text)?;
        Ok(statement.text)
    }).collect()
}

async fn execute(request: &Request, shutdown: &mut Signal, database: &Settings) -> Result<String, String> {
    let response = atlas::execute(request, shutdown).await?;
    if let Some(failure) = response.failure {
        let detail = if response.stderr.trim().is_empty() {
            response.stdout
        } else {
            response.stderr
        };
        return Err(format!("{failure}: {}", bounded(redact(database.scrub_secrets(&detail)), 2_400)));
    }
    Ok(response.stdout)
}

fn finish<T>(primary: Result<T, String>, cleanup: Result<(), String>) -> Result<T, String> {
    match (primary, cleanup) {
        (result, Ok(())) => result,
        (Ok(_), Err(error)) => Err(error),
        (Err(cause), Err(error)) => Err(format!("{cause}\nAtlas cleanup also failed: {error}")),
    }
}

fn bounded(text: String, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text;
    }
    let marker = "\n... Atlas diagnostic truncated ...\n";
    let keep = (limit - marker.len()) / 2;
    let front: String = text.chars().take(keep).collect();
    let back: String = text.chars().rev().take(keep).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{front}{marker}{back}")
}

fn redact(mut text: String) -> String {
    let mut offset = 0;
    while let Some(separator) = text[offset..].find("://") {
        let start = offset + separator + 3;
        let authority = text[start..].split(|c: char| c == '/' || c.is_whitespace()).next().unwrap_or("");
        if let Some(user_info) = authority.rfind('@') {
            text.replace_range(start..start + user_info, "***");
        }
        offset = start;
    }
    text
}

#[derive(Clone, Copy)]
struct Token<'a> {
    value: &'a str,
    quoted: bool,
}

impl Token<'_> {
    fn keyword(self, expected: &str) -> bool {
        !self.quoted && self.value.eq_ignore_ascii_case(expected)
    }
}

fn tokens(mut sql: &str) -> impl Iterator<Item = Token<'_>> {
    std::iter::from_fn(move || {
        loop {
            sql = sql.trim_start();
            if let Some(comment) = sql.strip_prefix("--") {
                sql = comment.split_once('\n').map_or("", |(_, tail)| tail);
            } else if let Some(comment) = sql.strip_prefix("/*") {
                sql = comment.split_once("*/").map_or("", |(_, tail)| tail);
            } else {
                break;
            }
        }
        let first = sql.chars().next()?;
        if first == '"' || first == '\'' {
            let mut end = first.len_utf8();
            while let Some(index) = sql[end..].find(first) {
                end += index + 1;
                if sql[end..].starts_with(first) {
                    end += 1;
                    continue;
                }
                let (literal, rest) = sql.split_at(end);
                sql = rest;
                return Some(Token { value: &literal[1..end - 1], quoted: true });
            }
            sql = "";
            return None;
        }
        let end = if first.is_alphanumeric() || first == '_' {
            sql.find(|c: char| !c.is_alphanumeric() && c != '_' && c != '$').unwrap_or(sql.len())
        } else {
            first.len_utf8()
        };
        let (value, rest) = sql.split_at(end);
        sql = rest;
        Some(Token { value, quoted: false })
    })
}

fn validate_plan_scope(plan: &str) -> Result<(), String> {
    let tokens: Vec<_> = tokens(plan).collect();
    let mut outside_public = BTreeSet::new();
    let mut check_name = |name: usize| {
        if let Some(schema) = tokens.get(name).copied()
            && tokens.get(name + 1).is_some_and(|token| token.keyword("."))
            && !(schema.value == "public" || schema.keyword("public"))
        {
            outside_public.insert(schema.value);
        }
    };
    for (index, action) in tokens.iter().copied().enumerate() {
        if !["CREATE", "ALTER", "DROP"].iter().any(|value| action.keyword(value)) {
            continue;
        }
        let object_index = index + 1 + usize::from(action.keyword("CREATE")
            && tokens.get(index + 1).is_some_and(|token| token.keyword("UNIQUE")));
        let Some(object) = tokens.get(object_index) else { continue };
        if !["TABLE", "TYPE", "VIEW", "SCHEMA", "INDEX", "SEQUENCE"].iter().any(|value| object.keyword(value)) {
            continue;
        }
        let mut name = object_index + 1;
        for keyword in ["IF", "NOT", "EXISTS", "ONLY"] {
            if tokens.get(name).is_some_and(|token| token.keyword(keyword)) {
                name += 1;
            }
        }
        check_name(name);
        // PostgreSQL normally leaves the index name unqualified. The table
        // named after ON still determines the schema this DDL will change.
        if action.keyword("CREATE") && object.keyword("INDEX")
            && let Some(on) = tokens.iter().enumerate().skip(name + 1)
                .take_while(|(_, token)| !token.keyword(";"))
                .find_map(|(index, token)| token.keyword("ON").then_some(index))
        {
            let table = on + 1 + usize::from(tokens.get(on + 1).is_some_and(|token| token.keyword("ONLY")));
            check_name(table);
        }
    }
    if outside_public.is_empty() {
        Ok(())
    } else {
        Err(format!("Atlas planned operations outside public: {}", outside_public.into_iter().collect::<Vec<_>>().join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_expansion_accepts_only_matching_source_preserving_atlas_ddl() {
        let build = |text, pending| serde_json::json!({
            "Driver":"postgres", "Changes":{"Pending":[pending]},
            "Plan":{"File":{"Stmts":[{"Text":text}]}}
        }).to_string();
        assert!(structured_expansion(r#"{"Driver":"postgres","Changes":{}}"#).unwrap().is_empty());
        let ddl = "ALTER TABLE public.records ADD COLUMN destination text";
        assert_eq!(structured_expansion(&build(format!("{ddl};"), ddl)).unwrap(), [format!("{ddl};")]);
        assert!(structured_expansion(&build("COMMIT;".into(), "COMMIT")).is_err());
        let unapproved = "DROP TABLE synthetic_private_label";
        let cause = structured_expansion(&build(format!("{unapproved};"), unapproved)).unwrap_err();
        assert!(cause.contains("statement 1 (DROP TABLE)"));
        assert!(!cause.contains("synthetic_private_label"));
        let drop = "ALTER TABLE records DROP COLUMN source";
        assert!(structured_expansion(&build(drop.into(), drop)).is_err());
        assert!(structured_expansion(&build(ddl.into(), "SELECT 1")).is_err());
        let outside = "CREATE UNIQUE INDEX private.records ON private.records(id)";
        assert!(structured_expansion(&build(outside.into(), outside)).is_err());
        let outside = "CREATE INDEX records_idx ON ONLY private.records(id)";
        assert!(structured_expansion(&build(outside.into(), outside)).is_err());
        let public_index = "CREATE INDEX records_idx ON public.records(id)";
        assert!(structured_expansion(&build(public_index.into(), public_index)).is_ok());
    }

    #[test]
    fn defer_only_complete_public_standalone_index_replacements() {
        let plan = |statements: &[&str]| serde_json::json!({
            "Driver":"postgres", "Changes":{"Pending":statements},
            "Plan":{"File":{"Stmts":statements.iter().map(|text| serde_json::json!({"Text":text})).collect::<Vec<_>>()}}
        }).to_string();
        let drop = "DROP INDEX \"due\";";
        let staged = "ALTER TABLE connections DROP CONSTRAINT uq_connection, ADD CONSTRAINT uq_connection UNIQUE (service_id,agent_id,singleton_key);";
        let create = "CREATE INDEX \"due\" ON public.feed(active, requested, refreshed);";
        assert_eq!(structured_expansion(&plan(&[drop, staged, create])).unwrap(), [staged]);
        for invalid in [
            "CREATE INDEX other ON public.feed(active);",
            "CREATE UNIQUE INDEX \"due\" ON public.feed(active);",
            "CREATE INDEX \"due\" ON private.feed(active);",
        ] {
            assert!(structured_expansion(&plan(&[drop, invalid])).is_err());
        }
        assert!(structured_expansion(&plan(&[create, drop])).is_err());
    }

    #[test]
    fn retain_the_primary_failure_and_cleanup_diagnostics() {
        assert_eq!(finish::<()>(Err("primary".into()), Err("cleanup".into())).unwrap_err(),
                   "primary\nAtlas cleanup also failed: cleanup");
        assert_eq!(finish(Ok(()), Ok(())), Ok(()));
    }

    #[test]
    fn refuse_a_non_public_plan_before_application() {
        for plan in [
            "ALTER TABLE private.records ADD COLUMN value text;",
            "DROP TABLE \"vectors\".\"embeddings\";",
            "CREATE TYPE other.state AS ENUM ('ready');",
            "CREATE TABLE IF NOT EXISTS \"private \"\"shared\"\"\".probe(id integer);",
        ] {
            assert!(validate_plan_scope(plan).unwrap_err().contains("outside public"));
        }
        assert!(validate_plan_scope("-- DROP TABLE internal.probe\nALTER TABLE public.users ADD COLUMN probe text DEFAULT 'ALTER TABLE private.records';").is_ok());
    }

    #[test]
    fn conceal_url_user_info_and_bound_both_ends() {
        let detail = redact(format!("START postgresql://synthetic:secret@localhost/probe {} END", "x".repeat(9000)));
        let rendered = bounded(detail, 4000);
        assert!(!rendered.contains("secret"));
        assert!(rendered.starts_with("START") && rendered.ends_with("END"));
        assert!(rendered.len() <= 4000);
    }
}
