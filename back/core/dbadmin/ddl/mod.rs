mod acl;
mod access_method;
mod aggregate;
mod backup;
mod base_type;
mod cast;
mod catalog;
pub(super) use catalog::inspect_schema;
mod column_options;
mod composite;
mod conversion;
mod default_access;
pub(super) mod definition_changes;
mod directory;
mod domain;
mod enums;
mod event;
mod event_trigger;
mod extra_objects;
mod filter;
mod foreign;
mod inheritance;
mod language;
mod large_objects;
mod migrate;
pub(super) mod model_objects;
mod namespace;
mod operator;
mod operator_class;
mod partition_index;
mod plan;
mod policy;
mod publication;
mod relation_access;
mod rename;
mod rename_suggestions;
mod routine;
mod sql_tokens;
pub(super) mod subscription;
pub mod tablespaces;
mod type_access;
mod text_search;
mod transform;
mod trigger_clones;

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use serde::{Deserialize, Serialize};

use super::{DbAdminError, dataset::Dataset};
use super::driver::postgresql::{storage_options::Options as StorageOptions, tablespace, view_metadata::Metadata as ViewMetadata};
pub(super) use super::driver::postgresql::{ident, literal, qualified, valid_schema};

pub use backup::{Backup, BackupTransforms};
pub use catalog::{export, inspect};
pub use column_options::{ColumnCompression, ColumnOptions, ColumnStorage};
pub use filter::Filters;
pub use migrate::{TestPhase as MigrationTestPhase, test_phase as test_migration};
pub use plan::{Plan, SnapshotComparison, reconcile_json, reconcile_migration};
pub use plan::clear::clear_catalogue;

pub type ColumnPositions = BTreeMap<String, BTreeMap<String, Vec<String>>>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Ddl {
    pub schemas: BTreeMap<String, Schema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    renames: Vec<rename::Rename>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    remove_schemas: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Filters::is_default")]
    filters: Filters,
    #[serde(default, skip_serializing_if = "Filters::is_default")]
    database_filters: Filters,
    #[serde(default, skip_serializing_if = "is_false")]
    scope_from_target: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    preserve_unspecified_comments: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    migrations: Vec<migrate::Migration>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    datasets: Vec<Dataset>,
    #[serde(default, skip_serializing_if = "is_false")]
    repair_sequences: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    enum_mappings: BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    listeners: Vec<event::Listener>,
    #[serde(default, skip_serializing_if = "foreign::ForeignData::is_empty")]
    foreign_data: foreign::ForeignData,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    casts: BTreeMap<String, cast::Cast>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    remove_casts: BTreeSet<cast::Identity>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    transforms: BTreeMap<String, transform::Transform>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    remove_transforms: BTreeSet<transform::Identity>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    access_methods: BTreeMap<String, access_method::AccessMethod>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    remove_access_methods: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    publications: BTreeMap<String, publication::Publication>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    remove_publications: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    subscriptions: BTreeMap<String, subscription::Subscription>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    remove_subscriptions: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    event_triggers: BTreeMap<String, event_trigger::EventTrigger>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    remove_event_triggers: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    partition_trigger_clones: Vec<super::driver::postgresql::triggers::CloneMetadata>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    languages: BTreeMap<String, language::Language>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    remove_languages: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_privileges: Option<Vec<default_access::Rule>>,
}

impl Ddl {
    pub fn column_positions(&self) -> ColumnPositions {
        self.schemas
            .iter()
            .map(|(schema, contents)| {
                let tables = contents
                    .tables
                    .iter()
                    .map(|(table, definition)| {
                        (
                            table.clone(),
                            definition
                                .columns
                                .iter()
                                .map(|column| column.name.clone())
                                .collect(),
                        )
                    })
                    .collect();
                (schema.clone(), tables)
            })
            .collect()
    }

    pub fn apply_column_positions(&mut self, positions: &ColumnPositions) {
        for (schema, contents) in &mut self.schemas {
            let Some(ordered_tables) = positions.get(schema) else {
                continue;
            };
            for (name, table) in &mut contents.tables {
                let Some(order) = ordered_tables.get(name) else {
                    continue;
                };
                let mut rank = BTreeMap::new();
                for (index, column) in order.iter().enumerate() {
                    rank.entry(column.as_str()).or_insert(index);
                }
                // Stable sorting appends new columns in their existing order.
                table.columns.sort_by_key(|column| {
                    rank.get(column.name.as_str())
                        .copied()
                        .unwrap_or(usize::MAX)
                });
            }
        }
    }

    pub(super) fn from_model_schema(schema: Schema, enums: &[&super::model::Enum]) -> Self {
        // The build catalogue belongs to the disposable PostgreSQL instance.
        // Its ACL and owner do not describe the public application schema.
        let filters = Filters::model_schema(&schema);
        let mappings = enums
            .iter()
            .filter_map(|definition| {
                definition.replacements.map(|mapping| {
                    (
                        definition.name.to_owned(),
                        mapping
                            .iter()
                            .map(|&(old, new)| (old.to_owned(), new.to_owned()))
                            .collect(),
                    )
                })
            })
            .collect::<BTreeMap<_, _>>();
        Self {
            schemas: BTreeMap::from([("public".into(), schema)]),
            filters,
            preserve_unspecified_comments: true,
            enum_mappings: if mappings.is_empty() {
                BTreeMap::new()
            } else {
                BTreeMap::from([("public".into(), mappings)])
            },
            ..Self::default()
        }
    }

    pub fn filter_export(&mut self, filters: Filters, include_detached: bool) {
        filters.apply(self);
        filters.apply_foreign_data(self, include_detached && filters.is_default());
        if (!include_detached || filters.restricts_schemas_or_tables())
            && !filters.selects_access_methods()
        {
            self.restrict_access_methods();
        }
        if !include_detached {
            self.restrict_casts();
            self.restrict_transforms();
        }
        if !include_detached
            || filters.restricts_schemas_or_tables() && !filters.selects_languages()
        {
            self.restrict_languages();
        }
        if !include_detached || !filters.is_default() {
            self.default_privileges = None;
        }
        if !include_detached || filters.restricts_schemas_or_tables() {
            self.restrict_publications(!filters.restricts_tables());
        }
        if !include_detached
            || filters.restricts_schemas_or_tables() && !filters.selects_subscriptions()
        {
            self.subscriptions.clear();
        }
        if !include_detached
            || filters.restricts_schemas_or_tables() && !filters.selects_event_triggers()
        {
            self.event_triggers.clear();
            self.remove_event_triggers.clear();
        }
        self.schemas.retain(|_, schema| {
            schema.access.is_some() || schema.default_privileges.is_some() || schema.has_objects()
        });
        self.transforms
            .values_mut()
            .for_each(|transform| transform.retain_routines(&self.schemas));
        self.filters = filters;
    }

    pub fn filter_snapshot(mut self, filters: Filters) -> Result<Self, DbAdminError> {
        if filters.is_default() {
            return Ok(self);
        }
        let actions = [
            ("renames", !self.renames.is_empty()),
            ("migrations", !self.migrations.is_empty()),
            ("datasets", !self.datasets.is_empty()),
            ("repair_sequences", self.repair_sequences),
            ("enum_mappings", !self.enum_mappings.is_empty()),
            ("listeners", !self.listeners.is_empty()),
            ("remove_schemas", !self.remove_schemas.is_empty()),
            ("remove_casts", !self.remove_casts.is_empty()),
            ("remove_transforms", !self.remove_transforms.is_empty()),
            ("remove_access_methods", !self.remove_access_methods.is_empty()),
            ("remove_publications", !self.remove_publications.is_empty()),
            ("remove_subscriptions", !self.remove_subscriptions.is_empty()),
            ("remove_event_triggers", !self.remove_event_triggers.is_empty()),
            ("remove_languages", !self.remove_languages.is_empty()),
            ("foreign_data removals", self.foreign_data.has_removals()),
        ];
        if let Some((action, _)) = actions.into_iter().find(|&(_, present)| present) {
            return Err(DbAdminError::Plan(format!(
                "Cannot filter a DDL manifest that declares {action}"
            )));
        }
        let source_scope = self.reconciliation_filters();
        source_scope.apply(&mut self);
        if source_scope.selects_foreign_data() {
            source_scope.apply_foreign_data(&mut self, true);
        }
        self.filter_export(filters, true);
        // A stored selection can be replayed against a later catalogue.
        // Persist only retained identities so a wildcard cannot make new
        // objects eligible for pruning, even when the source had a wider scope.
        self.filters = Filters::exact_snapshot(&self);
        self.database_filters = Filters::default();
        self.scope_from_target = false;
        Ok(self)
    }

    fn is_filtered(&self) -> bool {
        self.scope_from_target || !self.filters.is_default() || !self.database_filters.is_default()
    }

    fn reconciliation_filters(&self) -> Filters {
        let mut filters = self.filters.clone();
        filters.extend(&self.database_filters);
        if self.scope_from_target {
            let mut reference = Filters::from_snapshot(self);
            reference.include_table_dependencies();
            filters.extend(&reference);
        }
        filters
    }

    fn restrict_publications(&mut self, whole_schemas: bool) {
        self.publications
            .retain(|_, publication| publication.within(&self.schemas, whole_schemas));
    }

    fn restrict_casts(&mut self) {
        self.casts.retain(|_, cast| cast::within(cast, &self.schemas));
    }

    fn restrict_transforms(&mut self) {
        self.transforms
            .retain(|_, transform| transform::within(transform, &self.schemas));
        self.transforms
            .values_mut()
            .for_each(|transform| transform.retain_routines(&self.schemas));
    }

    fn restrict_access_methods(&mut self) {
        let references = access_method::references(&self.schemas);
        self.access_methods.retain(|name, method| {
            references.contains(name.as_str()) || method.has_handler(&self.schemas)
        });
        self.remove_access_methods.clear();
    }

    fn restrict_languages(&mut self) {
        let transforms = &self.transforms;
        let schemas = &self.schemas;
        self.languages
            .retain(|name, language| Self::includes_language(transforms, schemas, name, language));
        self.remove_languages.clear();
    }

    fn includes_language(
        transforms: &BTreeMap<String, transform::Transform>,
        schemas: &BTreeMap<String, Schema>,
        name: &str,
        language: &language::Language,
    ) -> bool {
        language::within(language, name, schemas)
            || transforms.values().any(|transform| transform.identity.language == name)
                && language::handlers_within(language, schemas)
    }

    fn restrict_transform_languages(&mut self) {
        let mut transforms = std::mem::take(&mut self.transforms);
        transforms.retain(|_, transform| transform::archive_language_within(transform, self));
        self.transforms = transforms;
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Schema {
    pub tables: BTreeMap<String, Table>,
    pub objects: BTreeMap<String, Object>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    incomplete_partition_indexes: BTreeMap<String, partition_index::Node>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    operators: BTreeMap<String, operator::Operator>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    operator_families: BTreeMap<String, operator_class::Family>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    operator_classes: BTreeMap<String, operator_class::Class>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    operator_class_uses: BTreeSet<operator_class::RelationUse>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    enums: BTreeMap<String, enums::EnumType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    access: Option<acl::Access>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_privileges: Option<Vec<default_access::Rule>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    relation_access: BTreeMap<String, relation_access::Access>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    pub persistence: String,
    pub columns: Vec<Column>,
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    access_method: Option<access_method::Selection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    storage_options: Option<StorageOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tablespace: Option<tablespace::Selection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    partition_index_tablespaces: Vec<tablespace::PartitionIndex>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition: Option<Partition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inherits: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "RowSecurity::is_default")]
    pub row_security: RowSecurity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replica_identity: Option<ReplicaIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreign: Option<foreign::ForeignTable>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReplicaIdentity {
    #[default]
    Default,
    Nothing,
    Full,
    Index(String),
}

impl ReplicaIdentity {
    fn sql(&self) -> String {
        match self {
            Self::Default => "DEFAULT".into(),
            Self::Nothing => "NOTHING".into(),
            Self::Full => "FULL".into(),
            Self::Index(name) => format!("USING INDEX {}", ident(name)),
        }
    }
}

impl Table {
    fn sql_kind(&self) -> &'static str {
        if self.foreign.is_some() {
            "FOREIGN TABLE"
        } else {
            "TABLE"
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RowSecurity {
    pub enabled: bool,
    pub forced: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub(super) preserve: bool,
}

impl RowSecurity {
    fn is_default(&self) -> bool {
        !self.enabled && !self.forced && !self.preserve
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Partition {
    pub key: Option<String>,
    pub parent: Option<(String, String)>,
    pub bound: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Column {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(super) default_after_objects: bool,
    pub identity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_sequence: Option<IdentitySequence>,
    pub generated: bool,
    pub collation: Option<String>,
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "ColumnOptions::is_empty")]
    pub options: ColumnOptions,
    #[serde(default, skip_serializing_if = "inheritance::ColumnOrigin::is_local")]
    pub inheritance: inheritance::ColumnOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IdentitySequence {
    name: String,
    increment: i64,
    minimum: i64,
    maximum: i64,
    start: i64,
    cache: i64,
    cycle: bool,
}

impl IdentitySequence {
    fn settings(&self) -> String {
        let cycle = if self.cycle { "CYCLE" } else { "NO CYCLE" };
        format!(
            "INCREMENT BY {} MINVALUE {} MAXVALUE {} START WITH {} CACHE {} {cycle}",
            self.increment, self.minimum, self.maximum, self.start, self.cache
        )
    }
}

impl Column {
    fn valid_generation(&self) -> bool {
        !self.generated
            || (self.identity.is_empty()
                && self.identity_sequence.is_none()
                && self
                    .default
                    .as_deref()
                    .is_some_and(|expression| !expression.trim().is_empty()))
    }

    fn same_partition_projection(&self, other: &Self) -> bool {
        if !self.generated && self.options == other.options {
            return self.same_catalogue_definition(other);
        }
        // Generation expressions are local to each physical table. A drop is
        // compared separately on every descendant so its scope is verifiable.
        let mut projected = self.clone();
        if self.generated {
            projected.generated = other.generated;
            projected.default.clone_from(&other.default);
        }
        // Storage and planner settings are compared locally on every table.
        projected.options.clone_from(&other.options);
        projected.same_catalogue_definition(other)
    }

    fn same_catalogue_definition(&self, other: &Self) -> bool {
        if self.default_after_objects == other.default_after_objects && self.options == other.options {
            return self == other;
        }
        if !other.options.alterations(Some(&self.options), false, false).is_empty() {
            return false;
        }
        let mut definition = self.clone();
        definition.default_after_objects = other.default_after_objects;
        definition.options.clone_from(&other.options);
        &definition == other
    }

    fn definition(&self) -> String {
        self.definition_with_default(self.default.as_deref())
    }

    fn creation_definition(&self) -> String {
        self.definition_with_default(
            self.default.as_deref().filter(|_| !self.default_after_objects),
        )
    }

    fn definition_with_default(&self, default: Option<&str>) -> String {
        let mut sql = format!("{} {}", ident(&self.name), self.data_type);
        if let Some(collation) = &self.collation {
            sql.push_str(&format!(" COLLATE {collation}"));
        }
        if self.identity == "a" {
            sql.push_str(" GENERATED ALWAYS AS IDENTITY");
        } else if self.identity == "d" {
            sql.push_str(" GENERATED BY DEFAULT AS IDENTITY");
        } else if let Some(default) = default {
            if self.generated {
                sql.push_str(&format!(" GENERATED ALWAYS AS ({default}) STORED"));
            } else {
                sql.push_str(&format!(" DEFAULT {default}"));
            }
        }
        if let Some(sequence) = &self.identity_sequence {
            sql.push_str(&format!(
                " (SEQUENCE NAME {} {})",
                ident(&sequence.name),
                sequence.settings()
            ));
        }
        if !self.nullable {
            sql.push_str(" NOT NULL");
        }
        sql
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Extension,
    ShellType,
    BaseType,
    Domain,
    CompositeType,
    RangeType,
    Collation,
    ExtendedStatistics,
    Policy,
    Rule,
    Sequence,
    PrimaryConstraint,
    UniqueConstraint,
    CheckConstraint,
    ExclusionConstraint,
    Function,
    Procedure,
    Aggregate,
    View,
    MaterializedView,
    RefConstraint,
    Index,
    Trigger,
    TextSearchParser,
    TextSearchTemplate,
    TextSearchDictionary,
    TextSearchConfiguration,
    Conversion,
}

impl Kind {
    fn is_indexed(self) -> bool {
        matches!(self, Self::Index | Self::PrimaryConstraint | Self::UniqueConstraint | Self::ExclusionConstraint)
    }

    fn has_tablespace(self) -> bool {
        self.is_indexed() || self == Self::MaterializedView
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Object {
    pub kind: Kind,
    pub name: String,
    pub parent: Option<String>,
    pub identity_arguments: Option<String>,
    pub definition: String,
    pub sequence_owner: Option<(String, String)>,
    pub trigger_mode: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub materialized_unpopulated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    access_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    storage_options: Option<StorageOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    view_metadata: Option<ViewMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tablespace: Option<tablespace::Selection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statistics_target: Option<i16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_schema: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregate_access: Option<aggregate::Access>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_access: Option<acl::Access>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_access: Option<type_access::Access>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_type: Option<base_type::Definition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    range_dependencies: Option<base_type::RangeDependencies>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_search: Option<text_search::Settings>,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Object {
    pub(in crate::core::dbadmin) fn owning_table(&self) -> Option<&str> {
        self.parent.as_deref().or_else(|| {
            self.sequence_owner
                .as_ref()
                .map(|(table, _)| table.as_str())
        })
    }

    fn kind_sql(&self) -> Option<&'static str> {
        match self.kind {
            Kind::ShellType => Some("TYPE"),
            Kind::Collation => Some("COLLATION"),
            Kind::ExtendedStatistics => Some("STATISTICS"),
            Kind::Aggregate => Some("AGGREGATE"),
            Kind::Conversion => Some("CONVERSION"),
            kind => text_search::keyword(kind),
        }
    }

    fn key(&self) -> String {
        object_key(
            self.kind,
            self.parent.as_deref().unwrap_or_default(),
            &self.name,
            self.identity_arguments.as_deref(),
        )
    }

    fn is_constraint(&self) -> bool {
        matches!(
            self.kind,
            Kind::PrimaryConstraint
                | Kind::UniqueConstraint
                | Kind::RefConstraint
                | Kind::CheckConstraint
                | Kind::ExclusionConstraint
        )
    }

    fn same_definition(&self, other: &Self) -> bool {
        self.definition == other.definition && self.base_type == other.base_type
            || (self.kind == Kind::CheckConstraint
                && other.kind == Kind::CheckConstraint
                && check_definition(&self.definition) == check_definition(&other.definition))
            || (self.kind == Kind::Policy && other.kind == Kind::Policy
                && policy::same_definition(&self.definition, &other.definition))
            || (self.kind == Kind::Trigger && other.kind == Kind::Trigger
                && sql_tokens::same_top_level(&self.definition, &other.definition))
    }

    fn valid(&self) -> bool {
        if self.materialized_unpopulated && self.kind != Kind::MaterializedView {
            return false;
        }
        if self.view_metadata.as_ref().is_some_and(|metadata| self.kind != Kind::View || !metadata.valid()) {
            return false;
        }
        if self
            .storage_options
            .as_ref()
            .is_some_and(|options| self.kind != Kind::MaterializedView || !options.valid())
        {
            return false;
        }
        if self.tablespace.as_ref().is_some_and(|selection| {
            !self.kind.has_tablespace() || !selection.valid()
        }) {
            return false;
        }
        if self.access_method.as_deref().is_some_and(|name| {
            !matches!(
                self.kind,
                Kind::MaterializedView | Kind::Index | Kind::ExclusionConstraint
            ) || !access_method::valid_name(name)
        }) {
            return false;
        }
        let definition = self.definition.trim_start().to_ascii_uppercase();
        let has_parent = self.parent.is_some();
        let has_signature = self.identity_arguments.is_some();
        let has_trigger_mode = self.trigger_mode.is_some();
        if self.sequence_owner.is_some() && self.kind != Kind::Sequence {
            return false;
        }
        if self.aggregate_access.as_ref().is_some_and(|access| {
            self.kind != Kind::Aggregate || !access.valid(self.owner.as_deref())
        }) {
            return false;
        }
        if self.routine_access.as_ref().is_some_and(|access| {
            routine::keyword(self.kind).is_none() || !access.valid_for(&[acl::Privilege::Execute])
        }) {
            return false;
        }
        if self.routine_language.as_ref().is_some_and(|name| {
            routine::keyword(self.kind).is_none() || name.is_empty() || name.contains('\0')
        }) {
            return false;
        }
        if self.type_access.as_ref().is_some_and(|access| !access.valid(self.kind)) {
            return false;
        }
        if self.kind != Kind::BaseType && self.base_type.is_some() {
            return false;
        }
        if self.range_dependencies.as_ref().is_some_and(|dependencies| {
            self.kind != Kind::RangeType || !dependencies.valid()
        }) {
            return false;
        }
        if self.text_search.as_ref().is_some_and(|settings| !settings.valid(self.kind))
            || self.owner.is_some() && matches!(self.kind, Kind::TextSearchParser | Kind::TextSearchTemplate)
        {
            return false;
        }
        if self.kind_sql().is_none()
            && (self.owner.is_some()
                || self.comment.is_some() && !matches!(self.kind, Kind::Policy | Kind::Trigger))
            || self.owner.as_ref().is_some_and(String::is_empty)
            || self.statistics_target.is_some_and(|target| {
                self.kind != Kind::ExtendedStatistics || !(0..=10000).contains(&target)
            })
            || self.parent_schema.as_ref().is_some_and(|schema| {
                self.kind != Kind::ExtendedStatistics || !valid_schema(schema)
            })
        {
            return false;
        }
        match self.kind {
            Kind::ShellType => {
                !has_parent
                    && !has_signature
                    && !has_trigger_mode
                    && !self.name.is_empty()
                    && !self.name.contains('\0')
                    && definition.is_empty()
            }
            Kind::BaseType => !has_parent && !has_signature && !has_trigger_mode
                && definition.is_empty() && self.base_type.as_ref().is_some_and(base_type::Definition::valid),
            Kind::Function => {
                !has_parent
                    && has_signature
                    && !has_trigger_mode
                    && (definition.starts_with("CREATE OR REPLACE FUNCTION ")
                        || definition.starts_with("CREATE FUNCTION "))
            }
            Kind::Procedure => {
                !has_parent
                    && has_signature
                    && !has_trigger_mode
                    && (definition.starts_with("CREATE OR REPLACE PROCEDURE ")
                        || definition.starts_with("CREATE PROCEDURE "))
            }
            Kind::Aggregate => {
                !has_parent
                    && has_signature
                    && !has_trigger_mode
                    && definition.starts_with("CREATE AGGREGATE ")
            }
            Kind::Index => {
                has_parent
                    && !has_signature
                    && !has_trigger_mode
                    && (definition.starts_with("CREATE INDEX ")
                        || definition.starts_with("CREATE UNIQUE INDEX "))
            }
            Kind::Trigger => {
                has_parent
                    && !has_signature
                    && has_trigger_mode
                    && (definition.starts_with("CREATE TRIGGER ")
                        || definition.starts_with("CREATE CONSTRAINT TRIGGER "))
            }
            Kind::Policy => {
                has_parent && !has_signature && !has_trigger_mode && definition.starts_with("AS ")
            }
            Kind::Rule => {
                has_parent
                    && !has_signature
                    && !has_trigger_mode
                    && (definition.starts_with("CREATE RULE ")
                        || definition.starts_with("CREATE OR REPLACE RULE "))
            }
            Kind::Collation => {
                !has_parent && !has_signature && !has_trigger_mode && definition.starts_with('(')
            }
            Kind::Conversion => {
                !has_parent
                    && !has_signature
                    && !has_trigger_mode
                    && conversion::definition_parts(&self.definition).is_some()
            }
            Kind::ExtendedStatistics => {
                has_parent
                    && !has_signature
                    && !has_trigger_mode
                    && definition.starts_with("CREATE STATISTICS ")
            }
            Kind::TextSearchParser | Kind::TextSearchTemplate | Kind::TextSearchDictionary | Kind::TextSearchConfiguration => {
                !has_parent && !has_signature && !has_trigger_mode && definition.starts_with('(') && definition.trim_end().ends_with(')')
            }
            _ => self.is_constraint() == has_parent && !has_signature && !has_trigger_mode,
        }
    }
}

// PostgreSQL deparses varchar IN lists with an implicit array cast to text[].
// Replaying that DDL turns the array cast into a cast on each element.
fn check_definition(definition: &str) -> Cow<'_, str> {
    const ARRAY_CASTS: [(&str, &str, bool); 2] = [
        ("((ARRAY[", "])::text[])", false),
        ("(ARRAY[", "]::text[])", true),
    ];
    const VARCHAR: &str = "::character varying";

    if !definition.contains("(ARRAY[") {
        return Cow::Borrowed(definition);
    }
    let bytes = definition.as_bytes();
    let mut result = String::new();
    let mut cursor = 0;
    let mut unchanged = 0;
    while cursor < bytes.len() {
        let next = bytes[cursor];
        if matches!(next, b'\'' | b'"') {
            let escape = next == b'\'' && cursor > 0 && matches!(bytes[cursor - 1], b'e' | b'E');
            cursor += 1;
            while cursor < bytes.len() {
                if escape && bytes[cursor] == b'\\' {
                    cursor = (cursor + 2).min(bytes.len());
                } else if bytes[cursor] == next {
                    cursor += 1;
                    if bytes.get(cursor) == Some(&next) {
                        cursor += 1;
                    } else {
                        break;
                    }
                } else {
                    cursor += 1;
                }
            }
            continue;
        }
        if next == b'$'
            && let Some((tag, body)) = definition[cursor + 1..].split_once('$')
            && tag.bytes().enumerate().all(|(index, byte)| {
                byte == b'_' || byte.is_ascii_alphabetic() || index > 0 && byte.is_ascii_digit()
            })
        {
            let delimiter = &definition[cursor..cursor + tag.len() + 2];
            cursor = body
                .find(delimiter)
                .map_or(bytes.len(), |offset| cursor + delimiter.len() * 2 + offset);
            continue;
        }
        if next == b'('
            && (definition[..cursor].ends_with(" ANY ") || definition[..cursor].ends_with(" ALL "))
            && let Some((elements, length, pretty)) =
                ARRAY_CASTS.into_iter().find_map(|(start, end, pretty)| {
                    let (elements, _) =
                        definition[cursor..].strip_prefix(start)?.split_once(end)?;
                    Some((elements, start.len() + elements.len() + end.len(), pretty))
                })
            && let Some(casts) = elements
                .split(", ")
                .map(|element| {
                    let quoted = element.strip_suffix(VARCHAR)?;
                    let content = quoted.strip_prefix('\'')?.strip_suffix('\'')?;
                    if content.contains(['\'', '\\']) {
                        None
                    } else if pretty {
                        Some(format!("{quoted}{VARCHAR}::text"))
                    } else {
                        Some(format!("({quoted}{VARCHAR})::text"))
                    }
                })
                .collect::<Option<Vec<_>>>()
        {
            result.push_str(&definition[unchanged..cursor]);
            result.push_str(&format!("(ARRAY[{}])", casts.join(", ")));
            cursor += length;
            unchanged = cursor;
            continue;
        }
        cursor += 1;
    }
    if unchanged == 0 {
        Cow::Borrowed(definition)
    } else {
        result.push_str(&definition[unchanged..]);
        Cow::Owned(result)
    }
}

#[cfg(test)]
mod tests {
    use super::check_definition;

    #[test]
    fn canonical_checks_keep_executable_array_syntax() {
        let original = "CHECK ((code::text = ANY ((ARRAY['first'::character varying, 'second'::character varying])::text[])))";
        let round_trip = "CHECK ((code::text = ANY (ARRAY[('first'::character varying)::text, ('second'::character varying)::text])))";
        assert_eq!(check_definition(original), round_trip);
        assert_eq!(check_definition(round_trip), round_trip);
    }

    #[test]
    fn array_like_text_inside_literals_and_identifiers_is_unchanged() {
        for definition in [
            "CHECK (name = ' ANY ((ARRAY[''first''::character varying])::text[])')",
            "CHECK (name = $value$ ANY ((ARRAY['first'::character varying])::text[])$value$)",
            "CHECK (\" ANY ((ARRAY['first'::character varying])::text[])\" IS NOT NULL)",
        ] {
            assert_eq!(check_definition(definition), definition);
        }
    }
}

impl Schema {
    pub(super) fn enum_labels(&self, name: &str) -> Option<&[String]> {
        self.enums.get(name).map(|definition| definition.values.as_slice())
    }

    fn model_constraint_alias(
        &self,
        target: &Self,
        desired: &Object,
        matched: &BTreeSet<String>,
    ) -> Option<(&String, &Object)> {
        if !desired.is_constraint() {
            return None;
        }
        // A PostgreSQL-generated name can differ from the model while the
        // existing constraint implements exactly the declared definition.
        self.objects.iter().find(|(key, actual)| {
            !matched.contains(*key)
                && !target.objects.contains_key(*key)
                && desired.kind == actual.kind
                && desired.parent == actual.parent
                && desired.parent_schema == actual.parent_schema
                && desired.same_definition(actual)
        })
    }

    fn shell_type(&self, name: &str) -> Option<&Object> {
        self.objects.get(&object_key(Kind::ShellType, "", name, None))
    }

    fn defines_type(&self, name: &str) -> bool {
        self.enums.contains_key(name)
            || self.tables.contains_key(name)
            || [
                Kind::BaseType,
                Kind::CompositeType,
                Kind::Domain,
                Kind::RangeType,
                Kind::View,
                Kind::MaterializedView,
            ]
            .into_iter()
            .any(|kind| self.objects.contains_key(&object_key(kind, "", name, None)))
    }

    pub(super) fn omit_unconfigured_storage(&mut self) {
        let tables = self
            .tables
            .values_mut()
            .map(|table| (&mut table.storage_options, &mut table.tablespace));
        let objects = self
            .objects
            .values_mut()
            .map(|object| (&mut object.storage_options, &mut object.tablespace));
        for (storage, placement) in tables.chain(objects) {
            if storage.as_ref().is_some_and(StorageOptions::is_empty) {
                *storage = None;
            }
            if placement.as_ref() == Some(&tablespace::Selection::Default) {
                *placement = None;
            }
        }
    }

    pub(super) fn clear_database_access(&mut self) {
        self.clear_operator_owners();
        self.access = None;
        self.default_privileges = None;
        self.relation_access.clear();
        for definition in self.enums.values_mut() {
            definition.access = None;
        }
        for object in self.objects.values_mut() {
            object.aggregate_access = None;
            object.routine_access = None;
            object.type_access = None;
        }
    }

    fn has_objects(&self) -> bool {
        !self.tables.is_empty()
            || !self.enums.is_empty()
            || !self.objects.is_empty()
            || !self.operators.is_empty()
            || !self.operator_families.is_empty()
            || !self.operator_classes.is_empty()
    }

    fn restrict_models(&mut self, names: &BTreeSet<&str>, target: &Self) {
        self.tables.retain(|name, _| names.contains(name.as_str()));
        self.objects.retain(|key, object| {
            target.objects.contains_key(key)
                || (object.parent_schema.is_none()
                    && !(object.kind == Kind::Index
                        && self.incomplete_partition_indexes.contains_key(&object.name))
                    && object
                        .owning_table()
                        .is_some_and(|table| names.contains(table)))
        });
        self.restrict_relation_access();
    }

    fn restrict_partition_index_topology(&mut self) {
        self.incomplete_partition_indexes.retain(|name, node| {
            self.objects.values().any(|object| object.kind == node.object_kind() && &object.name == name)
        });
    }

    fn restrict_relation_access(&mut self) {
        let declared = relation_access::declared(&self.tables, &self.objects);
        self.relation_access
            .retain(|name, _| declared.contains_key(name.as_str()));
    }
}

pub(super) fn object_key(kind: Kind, parent: &str, name: &str, arguments: Option<&str>) -> String {
    format!(
        "{kind:?} {}({})",
        qualified(parent, name),
        arguments.unwrap_or_default()
    )
}

fn missing_object(sqlstate: &str) -> bool {
    matches!(sqlstate, "42P01" | "42883" | "42704")
}

pub(super) async fn search_path(
    connection: &mut sqlx::PgConnection,
    schema: &str,
) -> Result<(), sqlx::Error> {
    // Deparse local references relative to their owning schema, and leave other
    // namespaces explicit. pg_catalog remains implicitly first.
    // Migration snapshots must not hide a permanent relation of the same
    // name when a hook, DDL statement, or dataset uses an unqualified name.
    sqlx::query(
        "SELECT set_config('search_path', $1 ||
          CASE WHEN current_setting($2, true) = 'on' THEN ', pg_temp' ELSE '' END, true)",
    )
        .bind(ident(schema))
        .bind(migrate::SNAPSHOT_SETTING)
        .execute(connection)
        .await?;
    Ok(())
}

pub(super) async fn use_standard_array_literals(
    connection: &mut sqlx::PgConnection,
) -> Result<(), sqlx::Error> {
    // PostgreSQL prints unquoted NULL for null elements in captured defaults
    // and constraints. Replay that syntax even with a legacy role default.
    sqlx::query("SET LOCAL array_nulls = on")
        .execute(connection)
        .await?;
    Ok(())
}
