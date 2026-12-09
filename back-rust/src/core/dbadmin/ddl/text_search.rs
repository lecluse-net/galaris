use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Number;
use sqlx::{PgConnection, types::Json};

use super::{Kind, Object, ident, literal, qualified};
use crate::core::dbadmin::DbAdminError;

type Mappings = BTreeMap<String, Vec<(String, String)>>;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Settings {
    Dictionary { options: Vec<DictionaryOption> },
    Configuration { mappings: Mappings },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DictionaryOption {
    name: String,
    value: OptionValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
enum OptionValue {
    Text(String),
    Number(Number),
}

pub(super) fn keyword(kind: Kind) -> Option<&'static str> {
    match kind {
        Kind::TextSearchParser => Some("TEXT SEARCH PARSER"),
        Kind::TextSearchTemplate => Some("TEXT SEARCH TEMPLATE"),
        Kind::TextSearchDictionary => Some("TEXT SEARCH DICTIONARY"),
        Kind::TextSearchConfiguration => Some("TEXT SEARCH CONFIGURATION"),
        _ => None,
    }
}

impl Settings {
    pub(super) fn valid(&self, kind: Kind) -> bool {
        match self {
            Self::Dictionary { options } => {
                kind == Kind::TextSearchDictionary
                    && options.iter().all(|option| !option.name.is_empty())
            }
            Self::Configuration { mappings } => {
                kind == Kind::TextSearchConfiguration
                    && mappings.iter().all(|(token, dictionaries)| {
                        !token.is_empty()
                            && !dictionaries.is_empty()
                            && dictionaries
                                .iter()
                                .all(|(schema, name)| !schema.is_empty() && !name.is_empty())
                    })
            }
        }
    }

    pub(super) fn alter(
        &self,
        name: &str,
        previous: Option<&Self>,
        creating: bool,
    ) -> Result<Vec<(u8, String)>, DbAdminError> {
        if previous == Some(self) {
            return Ok(Vec::new());
        }
        match self {
            Self::Dictionary { .. } if creating => Ok(Vec::new()),
            Self::Dictionary { options } => {
                let old = match previous {
                    Some(Self::Dictionary { options }) => options.as_slice(),
                    _ => &[],
                };
                let names: BTreeSet<_> =
                    options.iter().map(|option| option.name.as_str()).collect();
                if names.len() != options.len() {
                    return Err(DbAdminError::Plan(format!(
                        "Changing duplicate text search dictionary options requires recreation: {name}"
                    )));
                }
                let removed: BTreeSet<_> = old
                    .iter()
                    .map(|option| option.name.as_str())
                    .filter(|option| !names.contains(option))
                    .collect();
                let assignments = removed
                    .into_iter()
                    .map(ident)
                    .chain(options.iter().map(DictionaryOption::assignment))
                    .collect::<Vec<_>>()
                    .join(", ");
                if assignments.is_empty() {
                    return Ok(Vec::new());
                }
                Ok(vec![(
                    53,
                    format!("ALTER TEXT SEARCH DICTIONARY {name} ({assignments})"),
                )])
            }
            Self::Configuration { mappings } => {
                let empty = Mappings::new();
                let old = match previous {
                    Some(Self::Configuration { mappings }) => mappings,
                    _ => &empty,
                };
                let prefix = format!("ALTER TEXT SEARCH CONFIGURATION {name}");
                let mut steps = Vec::new();
                for token in old.keys().filter(|token| !mappings.contains_key(*token)) {
                    steps.push((54, format!("{prefix} DROP MAPPING FOR {}", ident(token))));
                }
                for (token, dictionaries) in mappings {
                    let existing = old.get(token);
                    if existing == Some(dictionaries) {
                        continue;
                    }
                    let action = if existing.is_some() { "ALTER" } else { "ADD" };
                    let dictionaries = dictionaries
                        .iter()
                        .map(|(schema, dictionary)| qualified(schema, dictionary))
                        .collect::<Vec<_>>()
                        .join(", ");
                    steps.push((
                        54,
                        format!(
                            "{prefix} {action} MAPPING FOR {} WITH {dictionaries}",
                            ident(token)
                        ),
                    ));
                }
                Ok(steps)
            }
        }
    }
}

impl DictionaryOption {
    fn assignment(&self) -> String {
        let value = match &self.value {
            OptionValue::Text(value) => literal(value),
            OptionValue::Number(value) => value.to_string(),
        };
        format!("{} = {value}", ident(&self.name))
    }
}

pub(super) fn creation(name: &str, object: &Object) -> Option<(u8, String)> {
    let kind = object.kind;
    let order = match kind {
        Kind::TextSearchParser | Kind::TextSearchTemplate => 51,
        Kind::TextSearchDictionary => 52,
        Kind::TextSearchConfiguration => 53,
        _ => return None,
    };
    let mut definition = object.definition.trim_end().to_owned();
    if let Some(Settings::Dictionary { options }) = &object.text_search
        && !options.is_empty()
    {
        definition.pop();
        definition.push_str(", ");
        definition.push_str(
            &options
                .iter()
                .map(DictionaryOption::assignment)
                .collect::<Vec<_>>()
                .join(", "),
        );
        definition.push(')');
    }
    Some((
        order,
        format!("CREATE {} {name} {definition}", keyword(kind)?),
    ))
}

#[derive(sqlx::FromRow)]
struct Catalog {
    kind: String,
    name: String,
    definition: String,
    owner: Option<String>,
    comment: Option<String>,
    dictionary_options: Option<String>,
    mappings: Option<Json<Mappings>>,
}

pub(super) async fn inspect(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Vec<Object>, DbAdminError> {
    let rows: Vec<Catalog> = sqlx::query_as(include_str!("text_search.sql"))
        .bind(schema)
        .fetch_all(connection)
        .await?;
    rows.into_iter()
        .map(|row| {
            let (kind, text_search) = match row.kind.as_str() {
                "parser" => (Kind::TextSearchParser, None),
                "template" => (Kind::TextSearchTemplate, None),
                "dictionary" => (
                    Kind::TextSearchDictionary,
                    Some(Settings::Dictionary {
                        options: dictionary_options(
                            row.dictionary_options.as_deref().unwrap_or_default(),
                        )
                        .ok_or(DbAdminError::Message(
                            "Invalid PostgreSQL text search dictionary options",
                        ))?,
                    }),
                ),
                "configuration" => (
                    Kind::TextSearchConfiguration,
                    Some(Settings::Configuration {
                        mappings: row.mappings.map(|mapping| mapping.0).unwrap_or_default(),
                    }),
                ),
                _ => {
                    return Err(DbAdminError::Message(
                        "Unknown PostgreSQL text search object",
                    ));
                }
            };
            Ok(Object {
                kind,
                text_search,
                name: row.name,
                definition: row.definition,
                owner: row.owner,
                comment: row.comment,
                parent: None,
                parent_schema: None,
                identity_arguments: None,
                sequence_owner: None,
                trigger_mode: None,
                materialized_unpopulated: false,
                access_method: None,
                storage_options: None,
                view_metadata: None,
                tablespace: None,
                statistics_target: None,
                aggregate_access: None,
                routine_access: None,
                routine_language: None,
                type_access: None,
                base_type: None,
                range_dependencies: None,
            })
        })
        .collect()
}

// PostgreSQL stores a SQL option list in pg_ts_dict. Read its quoted
// identifiers, escaped strings and numeric tokens without splitting on commas
// inside a literal. The JSON representation keeps even the option order.
fn dictionary_options(mut input: &str) -> Option<Vec<DictionaryOption>> {
    let mut options = Vec::new();
    input = input.trim();
    while !input.is_empty() {
        let (name, rest) = if let Some(quoted_name) = input.strip_prefix('"') {
            quoted(quoted_name, '"', false)?
        } else {
            let end = input.find('=')?;
            (input[..end].trim_end().to_owned(), &input[end..])
        };
        if name.is_empty() {
            return None;
        }
        let input_value = rest.trim_start().strip_prefix('=')?.trim_start();
        let (value, rest) = if let Some(escaped) = input_value.strip_prefix("E'") {
            let (value, rest) = quoted(escaped, '\'', true)?;
            (OptionValue::Text(value), rest)
        } else if let Some(value) = input_value.strip_prefix('\'') {
            let (value, rest) = quoted(value, '\'', false)?;
            (OptionValue::Text(value), rest)
        } else {
            let end = input_value.find(',').unwrap_or(input_value.len());
            (
                OptionValue::Number(numeric_option(input_value[..end].trim_end())?),
                &input_value[end..],
            )
        };
        options.push(DictionaryOption { name, value });
        input = rest.trim_start();
        if !input.is_empty() {
            input = input.strip_prefix(',')?.trim_start();
            if input.is_empty() {
                return None;
            }
        }
    }
    Some(options)
}

fn quoted(input: &str, delimiter: char, escaped: bool) -> Option<(String, &str)> {
    let mut output = String::new();
    let mut characters = input.char_indices().peekable();
    while let Some((index, character)) = characters.next() {
        if character == delimiter && characters.next_if(|(_, next)| *next == delimiter).is_none() {
            return Some((output, &input[index + character.len_utf8()..]));
        }
        if escaped && character == '\\' {
            characters.next_if(|(_, next)| *next == '\\')?;
        }
        output.push(character);
    }
    None
}

fn numeric_option(input: &str) -> Option<Number> {
    let (sign, input) = input
        .strip_prefix('-')
        .map_or(("", input), |rest| ("-", rest));
    let input = input.strip_prefix('+').unwrap_or(input);
    let exponent = input.find(['e', 'E']).unwrap_or(input.len());
    let (mantissa, suffix) = input.split_at(exponent);
    let (integer, fraction) = mantissa
        .split_once('.')
        .map_or((mantissa, None), |(integer, fraction)| {
            (integer, Some(fraction))
        });
    if integer.is_empty() && fraction.is_none_or(str::is_empty) {
        return None;
    }
    let integer = integer.trim_start_matches('0');
    let integer = if integer.is_empty() { "0" } else { integer };
    let fraction = fraction.map_or_else(String::new, |value| {
        let value = if value.is_empty() { "0" } else { value };
        format!(".{value}")
    });
    format!("{sign}{integer}{fraction}{suffix}").parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_catalog_options_preserve_types_order_and_quoting() {
        let options = dictionary_options(
            r#""a,b""c" = E'can''t, back\\slash', negative = -.5, scale = 001., boolean = 'true', empty = ''"#,
        )
        .unwrap();
        let exported = serde_json::to_value(&options).unwrap();
        assert_eq!(
            exported,
            serde_json::json!([
                {"name": "a,b\"c", "value": "can't, back\\slash"},
                {"name": "negative", "value": "-0.5".parse::<Number>().unwrap()},
                {"name": "scale", "value": "1.0".parse::<Number>().unwrap()},
                {"name": "boolean", "value": "true"},
                {"name": "empty", "value": ""}
            ])
        );
        let encoded = serde_json::to_string(&options).unwrap();
        assert_eq!(
            serde_json::from_str::<Vec<DictionaryOption>>(&encoded).unwrap(),
            options
        );
        assert!(dictionary_options("maxlen = 4, ").is_none());
    }
}
