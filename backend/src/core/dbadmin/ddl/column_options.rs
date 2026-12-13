use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{ident, literal};
use crate::core::dbadmin::DbAdminError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColumnStorage {
    Default,
    Plain,
    External,
    Extended,
    Main,
}

impl ColumnStorage {
    fn from_catalogue(value: &str) -> Result<Self, DbAdminError> {
        match value {
            "p" => Ok(Self::Plain),
            "e" => Ok(Self::External),
            "x" => Ok(Self::Extended),
            "m" => Ok(Self::Main),
            _ => Err(DbAdminError::Message("Unknown PostgreSQL column storage")),
        }
    }

    fn sql(self) -> &'static str {
        match self {
            Self::Default => "DEFAULT",
            Self::Plain => "PLAIN",
            Self::External => "EXTERNAL",
            Self::Extended => "EXTENDED",
            Self::Main => "MAIN",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColumnCompression {
    Default,
    Pglz,
    Lz4,
}

impl ColumnCompression {
    fn sql(self) -> &'static str {
        match self {
            Self::Default => "DEFAULT",
            Self::Pglz => "pglz",
            Self::Lz4 => "lz4",
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<ColumnStorage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression: Option<ColumnCompression>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statistics_target: Option<i16>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub planner_options: BTreeMap<String, Option<String>>,
    #[serde(skip)]
    type_storage: Option<ColumnStorage>,
}

// The type's actual default is catalogue context, not a column override.
impl PartialEq for ColumnOptions {
    fn eq(&self, other: &Self) -> bool {
        self.storage == other.storage
            && self.compression == other.compression
            && self.statistics_target == other.statistics_target
            && self.planner_options == other.planner_options
    }
}

impl Eq for ColumnOptions {}

impl ColumnOptions {
    pub(super) fn from_catalogue(
        storage: &str,
        type_storage: &str,
        compression: &str,
        statistics_target: Option<i16>,
        planner_options: BTreeMap<String, String>,
    ) -> Result<Self, DbAdminError> {
        let storage = ColumnStorage::from_catalogue(storage)?;
        let type_storage = ColumnStorage::from_catalogue(type_storage)?;
        let compression = match compression {
            "" => None,
            "p" => Some(ColumnCompression::Pglz),
            "l" => Some(ColumnCompression::Lz4),
            _ => {
                return Err(DbAdminError::Message(
                    "Unknown PostgreSQL column compression",
                ));
            }
        };
        Ok(Self {
            storage: (storage != type_storage).then_some(storage),
            compression,
            statistics_target,
            planner_options: planner_options
                .into_iter()
                .map(|(key, value)| (key, Some(value)))
                .collect(),
            type_storage: Some(type_storage),
        })
    }

    pub(in crate::core::dbadmin) fn is_empty(&self) -> bool {
        self.storage.is_none()
            && self.compression.is_none()
            && self.statistics_target.is_none()
            && self.planner_options.is_empty()
    }

    pub(in crate::core::dbadmin) fn valid(&self, foreign: bool) -> bool {
        (!foreign
            || self
                .compression
                .is_none_or(|value| value == ColumnCompression::Default))
            && self
                .statistics_target
                .is_none_or(|value| (-1..=10_000).contains(&value))
            && self.planner_options.iter().all(|(name, value)| {
                !name.is_empty()
                    && name.len() <= 63
                    && !name.contains('\0')
                    && !name.starts_with("pg_")
                    && value.as_ref().is_none_or(|value| !value.contains('\0'))
            })
    }

    pub(super) fn for_rebuild(&self, previous: &Self) -> Self {
        let mut planner_options = previous.planner_options.clone();
        for (name, value) in &self.planner_options {
            if value.is_some() {
                planner_options.insert(name.clone(), value.clone());
            } else {
                planner_options.remove(name);
            }
        }
        // The new relation starts with type defaults. Replay effective
        // overrides and carry forward only the options the target omitted.
        Self {
            storage: self.storage.or(previous.storage).filter(|value| {
                *value != ColumnStorage::Default && Some(*value) != previous.type_storage
            }),
            compression: self
                .compression
                .or(previous.compression)
                .filter(|value| *value != ColumnCompression::Default),
            statistics_target: self
                .statistics_target
                .or(previous.statistics_target)
                .filter(|value| *value != -1),
            planner_options,
            type_storage: previous.type_storage,
        }
    }

    pub(in crate::core::dbadmin) fn alterations(
        &self,
        previous: Option<&Self>,
        type_changed: bool,
        foreign: bool,
    ) -> Vec<String> {
        let defaults = Self::default();
        let previous_options = previous.unwrap_or(&defaults);
        let mut clauses = Vec::new();

        // ALTER TYPE resets storage and compression, while PostgreSQL keeps
        // the statistics target and planner options on the same column.
        let physical = if type_changed {
            &defaults
        } else {
            previous_options
        };
        let storage = self
            .storage
            .or_else(|| type_changed.then_some(previous_options.storage).flatten());
        if let Some(storage) = storage {
            let current = if storage == ColumnStorage::Default {
                physical.storage.unwrap_or(ColumnStorage::Default)
            } else {
                physical
                    .storage
                    .or(physical.type_storage)
                    .unwrap_or(ColumnStorage::Default)
            };
            if previous.is_none() || current != storage {
                clauses.push(format!("SET STORAGE {}", storage.sql()));
            }
        }
        let compression = self.compression.or_else(|| {
            type_changed
                .then_some(previous_options.compression)
                .flatten()
        });
        if !foreign
            && let Some(compression) = compression
            && (previous.is_none()
                || physical.compression.unwrap_or(ColumnCompression::Default) != compression)
        {
            clauses.push(format!("SET COMPRESSION {}", compression.sql()));
        }
        if let Some(target) = self.statistics_target
            && previous_options.statistics_target.unwrap_or(-1) != target
        {
            let target = if target == -1 {
                "DEFAULT".into()
            } else {
                target.to_string()
            };
            clauses.push(format!("SET STATISTICS {target}"));
        }
        for (name, value) in &self.planner_options {
            if previous_options
                .planner_options
                .get(name)
                .and_then(Option::as_ref)
                == value.as_ref()
            {
                continue;
            }
            clauses.push(match value {
                Some(value) => format!("SET ({} = {})", ident(name), literal(value)),
                None => format!("RESET ({})", ident(name)),
            });
        }
        clauses
    }
}
