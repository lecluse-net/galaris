use std::collections::BTreeMap;

use super::sql_tokens::{identifier, top_level};
use super::{ident, literal};

struct Definition<'a> {
    base: &'a str,
    default: Option<&'a str>,
    not_null: Option<Option<String>>,
    checks: BTreeMap<String, Check<'a>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Check<'a> {
    expression: &'a str,
    validated: bool,
}

impl Check<'_> {
    fn add(self, name: &str) -> String {
        let validation = if self.validated { "" } else { " NOT VALID" };
        format!(
            "ADD CONSTRAINT {} CHECK {}{validation}",
            ident(name),
            self.expression
        )
    }

    fn same_expression(self, other: Self) -> bool {
        fn ungroup(mut expression: &str) -> &str {
            while let Some(inner) = expression
                .strip_prefix('(')
                .and_then(|s| s.strip_suffix(')'))
            {
                if top_level(expression).is_none_or(|tokens| tokens.len() != 1) {
                    break;
                }
                expression = inner.trim();
            }
            expression
        }
        ungroup(self.expression) == ungroup(other.expression)
    }
}

pub(super) fn create(name: &str, definition: &str) -> String {
    let statement = format!("CREATE DOMAIN {name} AS {definition}");
    let Some(target) = Definition::parse(definition) else {
        // PostgreSQL still accepts the original CREATE tail for legacy input.
        return statement;
    };
    if target.checks.values().all(|check| check.validated) {
        return statement;
    }
    // NOT VALID is accepted by ALTER DOMAIN only. Keep creation and all of
    // its checks in one retryable step before tables can bind to the domain.
    let mut create = format!("CREATE DOMAIN {name} AS {}", target.base);
    if let Some(default) = target.default {
        create.push_str(&format!(" DEFAULT {default}"));
    }
    if let Some(constraint) = &target.not_null {
        if let Some(constraint) = constraint {
            create.push_str(&format!(" CONSTRAINT {}", ident(constraint)));
        }
        create.push_str(" NOT NULL");
    }
    batch(
        std::iter::once(create).chain(
            target.checks.into_iter().map(|(check, definition)| {
                format!("ALTER DOMAIN {name} {}", definition.add(&check))
            }),
        ),
    )
    .expect("domain creation always includes CREATE")
}

pub(super) struct Change {
    pub sql: Option<String>,
    pub surviving_comments: BTreeMap<String, String>,
    pub desired_comments: BTreeMap<String, String>,
}

pub(super) fn change(name: &str, previous: &str, desired: &str) -> Result<Change, &'static str> {
    let parse = |definition| {
        Definition::parse(definition)
            .ok_or("Use a PostgreSQL-exported definition with named DOMAIN checks")
    };
    let before = parse(previous)?;
    let after = parse(desired)?;
    if before.base != after.base {
        return Err("Changing the base type or collation requires an explicit migration");
    }

    let mut clauses = Vec::new();
    let mut surviving_comments = BTreeMap::new();
    let mut desired_comments = BTreeMap::new();

    for (check, old) in &before.checks {
        match after.checks.get(check) {
            Some(new) if old.same_expression(*new) && (!old.validated || new.validated) => {
                surviving_comments.insert(check.clone(), check.clone());
                if old.validated != new.validated {
                    clauses.push(format!("VALIDATE CONSTRAINT {}", ident(check)));
                }
            }
            _ => clauses.push(format!("DROP CONSTRAINT {} RESTRICT", ident(check))),
        }
        if after.checks.contains_key(check) {
            desired_comments.insert(check.clone(), check.clone());
        }
    }

    match (before.not_null, after.not_null) {
        (None, Some(None)) => clauses.push("SET NOT NULL".into()),
        (None, Some(Some(new))) => clauses.push(format!("ADD CONSTRAINT {} NOT NULL", ident(&new))),
        (Some(_), None) => clauses.push("DROP NOT NULL".into()),
        (Some(Some(old)), Some(new)) => {
            let new = new.unwrap_or_else(|| old.clone());
            if old != new {
                clauses.push(format!(
                    "RENAME CONSTRAINT {} TO {}",
                    ident(&old),
                    ident(&new)
                ));
            }
            surviving_comments.insert(old.clone(), new.clone());
            desired_comments.insert(old, new);
        }
        // PostgreSQL versions without named domain NOT NULL constraints can
        // produce legacy definitions without a name. Install the named target.
        (Some(None), Some(Some(new))) => {
            clauses.push("DROP NOT NULL".into());
            clauses.push(format!("ADD CONSTRAINT {} NOT NULL", ident(&new)));
        }
        _ => {}
    }

    if before.default != after.default {
        clauses.push(match after.default {
            Some(value) => format!("SET DEFAULT {value}"),
            None => "DROP DEFAULT".into(),
        });
    }
    for (check, definition) in &after.checks {
        if !before.checks.get(check).is_some_and(|old| {
            old.same_expression(*definition) && (!old.validated || definition.validated)
        }) {
            clauses.push(definition.add(check));
        }
    }
    Ok(Change {
        sql: batch(
            clauses
                .into_iter()
                .map(|clause| format!("ALTER DOMAIN {name} {clause}")),
        ),
        surviving_comments,
        desired_comments,
    })
}

fn batch(statements: impl IntoIterator<Item = String>) -> Option<String> {
    let mut commands = statements.into_iter();
    let first = commands.next()?;
    let Some(second) = commands.next() else {
        return Some(first);
    };
    // The dependency retry queue must retry the whole change if an added
    // constraint or default has a dependency that is not installed yet.
    let mut body = String::from("BEGIN\n");
    for command in [first, second].into_iter().chain(commands) {
        body.push_str(&format!("EXECUTE {};\n", literal(&command)));
    }
    body.push_str("END");
    Some(format!("DO {}", literal(&body)))
}

impl<'a> Definition<'a> {
    fn parse(definition: &'a str) -> Option<Self> {
        let tokens = top_level(definition)?;
        let keyword = |at, key: &str| {
            tokens
                .get(at)
                .is_some_and(|(_, word): &(usize, &str)| word.eq_ignore_ascii_case(key))
        };
        let clause = |at| {
            keyword(at, "DEFAULT")
                || keyword(at, "CONSTRAINT")
                || keyword(at, "CHECK")
                || keyword(at, "NOT") && keyword(at + 1, "NULL")
        };
        let at = |index| {
            tokens
                .get(index)
                .map_or(definition.len(), |&(start, _)| start)
        };
        let mut cursor = (0..tokens.len())
            .find(|&index| clause(index))
            .unwrap_or(tokens.len());
        let mut parsed = Self {
            base: definition[..at(cursor)].trim(),
            default: None,
            not_null: None,
            checks: BTreeMap::new(),
        };
        if parsed.base.is_empty() {
            return None;
        }
        while cursor < tokens.len() {
            if keyword(cursor, "DEFAULT") && parsed.default.is_none() {
                cursor += 1;
                let start = at(cursor);
                let mut cases = 0usize;
                while cursor < tokens.len() && (cases != 0 || !clause(cursor)) {
                    if keyword(cursor, "CASE") {
                        cases += 1;
                    } else if keyword(cursor, "END") && cases != 0 {
                        cases -= 1;
                    }
                    cursor += 1;
                }
                let value = definition[start..at(cursor)].trim_end();
                if cases != 0 || value.is_empty() {
                    return None;
                }
                parsed.default = Some(value);
                continue;
            }
            let name = if keyword(cursor, "CONSTRAINT") {
                let name = identifier(tokens.get(cursor + 1)?.1)?;
                cursor += 2;
                Some(name)
            } else {
                None
            };
            if keyword(cursor, "NOT") && keyword(cursor + 1, "NULL") && parsed.not_null.is_none() {
                parsed.not_null = Some(name);
                cursor += 2;
            } else if keyword(cursor, "CHECK") {
                let name = name?;
                let expression = tokens.get(cursor + 1)?.1;
                if !expression.starts_with('(') {
                    return None;
                }
                cursor += 2;
                let validated = !(keyword(cursor, "NOT") && keyword(cursor + 1, "VALID"));
                if !validated {
                    cursor += 2;
                }
                if parsed
                    .checks
                    .insert(
                        name,
                        Check {
                            expression,
                            validated,
                        },
                    )
                    .is_some()
                {
                    return None;
                }
            } else {
                return None;
            }
        }
        if parsed
            .not_null
            .as_ref()
            .and_then(Option::as_ref)
            .is_some_and(|name| parsed.checks.contains_key(name))
        {
            return None;
        }
        Some(parsed)
    }
}
