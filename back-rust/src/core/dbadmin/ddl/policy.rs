use std::{collections::BTreeSet, iter::Peekable};

use super::{ident, literal, sql_tokens};

struct Definition<'a> {
    permissive: bool,
    command: &'static str,
    roles: BTreeSet<String>,
    using: Option<&'a str>,
    check: Option<&'a str>,
}

impl<'a> Definition<'a> {
    fn parse(sql: &'a str) -> Option<Self> {
        let mut tokens = sql_tokens::top_level(sql)?
            .into_iter()
            .map(|(_, token)| token)
            .peekable();
        let permissive = if keyword(&mut tokens, "AS") {
            match tokens.next()?.to_ascii_uppercase().as_str() {
                "PERMISSIVE" => true,
                "RESTRICTIVE" => false,
                _ => return None,
            }
        } else {
            true
        };
        let command = if keyword(&mut tokens, "FOR") {
            match tokens.next()?.to_ascii_uppercase().as_str() {
                "ALL" => "ALL",
                "SELECT" => "SELECT",
                "INSERT" => "INSERT",
                "UPDATE" => "UPDATE",
                "DELETE" => "DELETE",
                _ => return None,
            }
        } else {
            "ALL"
        };
        let mut roles = BTreeSet::new();
        if keyword(&mut tokens, "TO") {
            loop {
                let role = tokens.next()?;
                let name = match role.to_ascii_uppercase().as_str() {
                    "PUBLIC" => "PUBLIC".into(),
                    "CURRENT_USER" => "CURRENT_USER".into(),
                    "CURRENT_ROLE" => "CURRENT_ROLE".into(),
                    "SESSION_USER" => "SESSION_USER".into(),
                    _ => ident(&sql_tokens::identifier(role)?),
                };
                roles.insert(name);
                if !keyword(&mut tokens, ",") {
                    break;
                }
            }
        }
        if roles.contains("PUBLIC") || roles.is_empty() {
            roles = BTreeSet::from(["PUBLIC".into()]);
        }
        let using = if keyword(&mut tokens, "USING") {
            Some(predicate(tokens.next()?)?)
        } else {
            None
        };
        let check = if keyword(&mut tokens, "WITH") {
            if !keyword(&mut tokens, "CHECK") {
                return None;
            }
            Some(predicate(tokens.next()?)?)
        } else {
            None
        };
        tokens.next().is_none().then_some(Self {
            permissive,
            command,
            roles,
            using,
            check,
        })
    }

    fn same_mode(&self, desired: &Self) -> bool {
        self.permissive == desired.permissive && self.command == desired.command
    }
}

fn keyword<'a>(tokens: &mut Peekable<impl Iterator<Item = &'a str>>, keyword: &str) -> bool {
    tokens
        .next_if(|token| token.eq_ignore_ascii_case(keyword))
        .is_some()
}

fn predicate(token: &str) -> Option<&str> {
    (token.starts_with('(') && token.ends_with(')')).then_some(token)
}

fn expression(mut grouped: &str) -> &str {
    // The catalogue adds its own wrapper around PostgreSQL's deparsed
    // predicate, while hand-authored DDL may supply a single wrapping pair.
    while let Some(inner) = grouped
        .strip_prefix('(')
        .and_then(|value| value.strip_suffix(')'))
        && sql_tokens::top_level(grouped).is_some_and(|tokens| tokens.len() == 1)
    {
        grouped = inner.trim();
    }
    grouped
}

pub(super) fn same_definition(previous: &str, desired: &str) -> bool {
    Definition::parse(previous)
        .zip(Definition::parse(desired))
        .is_some_and(|(previous, desired)| {
            previous.same_mode(&desired)
                && previous.roles == desired.roles
                && previous.using.map(expression) == desired.using.map(expression)
                && previous.check.map(expression) == desired.check.map(expression)
        })
}

pub(super) fn alter(table: &str, name: &str, previous: &str, desired: &str) -> Option<String> {
    let (previous, desired) = Definition::parse(previous).zip(Definition::parse(desired))?;
    if !previous.same_mode(&desired) {
        return None;
    }
    let mut clauses = Vec::new();
    if previous.roles != desired.roles {
        let roles = desired.roles.into_iter().collect::<Vec<_>>().join(", ");
        clauses.push(format!("TO {roles}"));
    }
    // PostgreSQL retains a predicate when its clause is omitted. Removing a
    // predicate therefore needs a replacement, just like changing the mode.
    if previous.using.map(expression) != desired.using.map(expression) {
        clauses.push(format!("USING {}", desired.using?));
    }
    if previous.check.map(expression) != desired.check.map(expression) {
        clauses.push(format!("WITH CHECK {}", desired.check?));
    }
    (!clauses.is_empty()).then(|| {
        format!(
            "ALTER POLICY {} ON {table} {}",
            ident(name),
            clauses.join(" ")
        )
    })
}

pub(super) fn comment(table: &str, name: &str, value: &str) -> String {
    format!(
        "COMMENT ON POLICY {} ON {table} IS {}",
        ident(name),
        literal(value)
    )
}

pub(super) fn replace_owned(table: &str, name: &str, definition: &str) -> String {
    let policy = ident(name);
    let comment = literal(&format!("COMMENT ON POLICY {policy} ON {table} IS "));
    let body = format!(
        "DECLARE previous_comment text;
         BEGIN
             SELECT obj_description(oid, 'pg_policy') INTO previous_comment
             FROM pg_policy WHERE polrelid = {}::regclass AND polname = {};
             DROP POLICY {policy} ON {table};
             CREATE POLICY {policy} ON {table} {definition};
             IF previous_comment IS NOT NULL THEN
                 EXECUTE {comment} || quote_literal(previous_comment);
             END IF;
         END",
        literal(table),
        literal(name),
    );
    format!("DO {}", literal(&body))
}
