use std::{collections::BTreeSet, fmt::Write};

use super::ddl::{ColumnOptions, Kind, ident, literal};
pub use super::ddl::{ColumnCompression, ColumnStorage};
pub use super::driver::postgresql::triggers::TriggerMode;

pub struct Enum {
    pub name: &'static str,
    pub values: &'static [&'static str],
    pub replacements: Option<&'static [(&'static str, &'static str)]>,
}

/// PostgreSQL metadata owned by the module that owns the corresponding model.
pub struct Model {
    pub table: &'static str,
    pub columns: &'static [Column],
    pub constraints: &'static [&'static str],
    pub foreign_keys: &'static [&'static str],
    pub indexes: &'static [Index],
}

/// An independent PostgreSQL object declared by its owning module.
///
/// Collations, sequences, composites, and domains compile before tables.
/// Views and routines compile after tables and before deferred
/// defaults. Use names relative to the model schema for dependencies
/// declared in Rust, and canonical PostgreSQL input types (as emitted
/// by `oidvectortypes`) for routine identities.
pub struct Object {
    pub(super) kind: Kind,
    pub(super) name: &'static str,
    pub(super) identity_arguments: Option<&'static str>,
    definition: ObjectDefinition,
}

// Module declarations use a subset of the PostgreSQL grammar. Keep unused
// options available to production modules and exercise them in model tests.
#[cfg_attr(not(test), expect(dead_code, reason = "The model fixtures cover additional PostgreSQL object kinds"))]
enum ObjectDefinition {
    View(&'static str),
    Routine(&'static str),
    MaterializedView {
        query: &'static str,
        population: MaterializedPopulation,
    },
    Composite(&'static [CompositeAttribute]),
    Domain(Domain),
    Sequence(Sequence),
    Collation(Collation),
    Trigger(Trigger),
    Policy(Policy),
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(test), expect(dead_code, reason = "Row security modes are part of the module declaration API"))]
pub enum RowSecurity {
    Disabled,
    Enabled,
    Forced,
}

pub struct TableRowSecurity {
    pub table: &'static str,
    pub mode: RowSecurity,
}

#[cfg_attr(not(test), expect(dead_code, reason = "Declaration options exercised by the DbAdmin model fixtures"))]
impl TableRowSecurity {
    pub const fn new(table: &'static str, mode: RowSecurity) -> Self {
        Self { table, mode }
    }
}

#[cfg_attr(not(test), expect(dead_code, reason = "PostgreSQL policy commands are exercised by model fixtures"))]
pub enum PolicyCommand {
    All,
    Select,
    Insert,
    Update,
    Delete,
}

pub struct Policy {
    table: &'static str,
    command: PolicyCommand,
    roles: &'static [&'static str],
    restrictive: bool,
    predicate: Option<&'static str>,
    check: Option<&'static str>,
}

#[cfg_attr(not(test), expect(dead_code, reason = "Declaration options exercised by the DbAdmin model fixtures"))]
impl Policy {
    pub const fn new(table: &'static str, command: PolicyCommand) -> Self {
        Self {
            table,
            command,
            roles: &[],
            restrictive: false,
            predicate: None,
            check: None,
        }
    }

    /// With no roles specified PostgreSQL applies the policy to PUBLIC.
    pub const fn to(mut self, roles: &'static [&'static str]) -> Self {
        self.roles = roles;
        self
    }

    pub const fn restrictive(mut self) -> Self {
        self.restrictive = true;
        self
    }

    pub const fn using(mut self, expression: &'static str) -> Self {
        self.predicate = Some(expression);
        self
    }

    pub const fn with_check(mut self, expression: &'static str) -> Self {
        self.check = Some(expression);
        self
    }

    fn statement(&self, name: &str) -> String {
        let mode = if self.restrictive {
            "RESTRICTIVE"
        } else {
            "PERMISSIVE"
        };
        let command = match self.command {
            PolicyCommand::All => "ALL",
            PolicyCommand::Select => "SELECT",
            PolicyCommand::Insert => "INSERT",
            PolicyCommand::Update => "UPDATE",
            PolicyCommand::Delete => "DELETE",
        };
        let mut sql = format!(
            "CREATE POLICY {name} ON {} AS {mode} FOR {command}",
            ident(self.table)
        );
        if !self.roles.is_empty() {
            let roles = self
                .roles
                .iter()
                .map(|name| ident(name))
                .collect::<Vec<_>>()
                .join(", ");
            write!(sql, " TO {roles}").unwrap();
        }
        if let Some(predicate) = self.predicate {
            write!(sql, " USING ({predicate})").unwrap();
        }
        if let Some(check) = self.check {
            write!(sql, " WITH CHECK ({check})").unwrap();
        }
        sql
    }
}

#[cfg_attr(not(test), expect(dead_code, reason = "The trigger grammar also covers views and before triggers"))]
pub enum TriggerTiming {
    Before,
    After,
    InsteadOf,
}

pub struct Trigger {
    table: &'static str,
    timing: TriggerTiming,
    events: &'static str,
    clauses: &'static str,
    constraint: bool,
    mode: TriggerMode,
}

#[cfg_attr(not(test), expect(dead_code, reason = "Declaration options exercised by the DbAdmin model fixtures"))]
impl Trigger {
    /// The PostgreSQL events follow the timing, and the remaining trigger
    /// clauses start after the declared table name.
    pub const fn new(
        table: &'static str,
        timing: TriggerTiming,
        events: &'static str,
        clauses: &'static str,
    ) -> Self {
        Self { table, timing, events, clauses, constraint: false, mode: TriggerMode::Enabled }
    }

    pub const fn constraint(mut self) -> Self {
        self.constraint = true;
        self
    }

    pub const fn mode(mut self, mode: TriggerMode) -> Self {
        self.mode = mode;
        self
    }

    fn statement(&self, name: &str) -> String {
        let constraint = if self.constraint { "CONSTRAINT " } else { "" };
        let timing = match self.timing {
            TriggerTiming::Before => "BEFORE",
            TriggerTiming::After => "AFTER",
            TriggerTiming::InsteadOf => "INSTEAD OF",
        };
        format!(
            "CREATE {constraint}TRIGGER {name} {timing} {} ON {} {}",
            self.events,
            ident(self.table),
            self.clauses,
        )
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(not(test), expect(dead_code, reason = "Builtin locales are exercised by model fixtures"))]
pub enum BuiltinLocale {
    C,
    CUtf8,
}

#[cfg_attr(not(test), expect(dead_code, reason = "Collation providers are exercised by model fixtures"))]
pub enum Collation {
    Builtin(BuiltinLocale),
    Libc {
        lc_collate: &'static str,
        lc_ctype: &'static str,
    },
    Icu {
        locale: &'static str,
        deterministic: bool,
        rules: Option<&'static str>,
    },
}

impl Collation {
    fn definition(&self) -> String {
        match self {
            Self::Builtin(locale) => {
                let locale = match locale {
                    BuiltinLocale::C => "C",
                    BuiltinLocale::CUtf8 => "C.UTF-8",
                };
                format!("(PROVIDER = builtin, LOCALE = {})", literal(locale))
            }
            Self::Libc {
                lc_collate,
                lc_ctype,
            } => format!(
                "(PROVIDER = libc, LC_COLLATE = {}, LC_CTYPE = {})",
                literal(lc_collate),
                literal(lc_ctype),
            ),
            Self::Icu {
                locale,
                deterministic,
                rules,
            } => {
                let mut sql = format!(
                    "(PROVIDER = icu, LOCALE = {}, DETERMINISTIC = {deterministic}",
                    literal(locale),
                );
                if let Some(rules) = rules {
                    write!(sql, ", RULES = {}", literal(rules)).unwrap();
                }
                sql.push(')');
                sql
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MaterializedPopulation {
    Populated,
    Unpopulated,
}

#[derive(Clone, Copy)]
#[cfg_attr(not(test), expect(dead_code, reason = "Sequence types are exercised by model fixtures"))]
pub enum SequenceType {
    SmallInt,
    Integer,
    BigInt,
}

pub struct Sequence {
    data_type: SequenceType,
    increment: i64,
    minimum: Option<i64>,
    maximum: Option<i64>,
    start: Option<i64>,
    cache: i64,
    cycle: bool,
    owner: Option<(&'static str, &'static str)>,
}

#[cfg_attr(not(test), expect(dead_code, reason = "Declaration options exercised by the DbAdmin model fixtures"))]
impl Sequence {
    pub const fn new(data_type: SequenceType) -> Self {
        Self {
            data_type,
            increment: 1,
            minimum: None,
            maximum: None,
            start: None,
            cache: 1,
            cycle: false,
            owner: None,
        }
    }

    pub const fn increment(mut self, increment: i64) -> Self {
        self.increment = increment;
        self
    }

    pub const fn minimum(mut self, minimum: i64) -> Self {
        self.minimum = Some(minimum);
        self
    }

    pub const fn maximum(mut self, maximum: i64) -> Self {
        self.maximum = Some(maximum);
        self
    }

    pub const fn start(mut self, start: i64) -> Self {
        self.start = Some(start);
        self
    }

    pub const fn cache(mut self, cache: i64) -> Self {
        self.cache = cache;
        self
    }

    pub const fn cycle(mut self) -> Self {
        self.cycle = true;
        self
    }

    pub const fn owned_by(mut self, table: &'static str, column: &'static str) -> Self {
        self.owner = Some((table, column));
        self
    }

    fn definition(&self) -> String {
        let data_type = match self.data_type {
            SequenceType::SmallInt => "smallint",
            SequenceType::Integer => "integer",
            SequenceType::BigInt => "bigint",
        };
        let mut sql = format!("AS {data_type} INCREMENT BY {}", self.increment);
        for (clause, value) in [
            ("MINVALUE", self.minimum),
            ("MAXVALUE", self.maximum),
            ("START WITH", self.start),
        ] {
            if let Some(value) = value {
                write!(sql, " {clause} {value}").unwrap();
            }
        }
        let cycle = if self.cycle { "CYCLE" } else { "NO CYCLE" };
        write!(sql, " CACHE {} {cycle}", self.cache).unwrap();
        sql
    }
}

pub struct CompositeAttribute {
    name: &'static str,
    data_type: &'static str,
    collation: Option<&'static str>,
}

#[cfg_attr(not(test), expect(dead_code, reason = "Declaration options exercised by the DbAdmin model fixtures"))]
impl CompositeAttribute {
    pub const fn new(name: &'static str, data_type: &'static str) -> Self {
        Self {
            name,
            data_type,
            collation: None,
        }
    }

    pub const fn collate(mut self, collation: &'static str) -> Self {
        self.collation = Some(collation);
        self
    }

    fn definition(&self) -> String {
        let mut sql = format!("{} {}", ident(self.name), self.data_type);
        if let Some(collation) = self.collation {
            write!(sql, " COLLATE {collation}").unwrap();
        }
        sql
    }
}

pub struct Domain {
    data_type: &'static str,
    collation: Option<&'static str>,
    default: Option<&'static str>,
    not_null: bool,
    checks: &'static [(&'static str, &'static str)],
}

#[cfg_attr(not(test), expect(dead_code, reason = "Declaration options exercised by the DbAdmin model fixtures"))]
impl Domain {
    pub const fn new(data_type: &'static str) -> Self {
        Self {
            data_type,
            collation: None,
            default: None,
            not_null: false,
            checks: &[],
        }
    }

    pub const fn collate(mut self, collation: &'static str) -> Self {
        self.collation = Some(collation);
        self
    }

    pub const fn default(mut self, expression: &'static str) -> Self {
        self.default = Some(expression);
        self
    }

    pub const fn not_null(mut self) -> Self {
        self.not_null = true;
        self
    }

    /// Named CHECK predicates over VALUE, compiled before module routines.
    pub const fn checks(mut self, checks: &'static [(&'static str, &'static str)]) -> Self {
        self.checks = checks;
        self
    }

    fn definition(&self) -> String {
        let mut sql = self.data_type.to_owned();
        if let Some(collation) = self.collation {
            write!(sql, " COLLATE {collation}").unwrap();
        }
        if let Some(default) = self.default {
            write!(sql, " DEFAULT {default}").unwrap();
        }
        if self.not_null {
            sql.push_str(" NOT NULL");
        }
        for (name, expression) in self.checks {
            write!(sql, " CONSTRAINT {} CHECK ({expression})", ident(name)).unwrap();
        }
        sql
    }
}

#[cfg_attr(not(test), expect(dead_code, reason = "Declaration options exercised by the DbAdmin model fixtures"))]
impl Object {
    pub const fn view(name: &'static str, query: &'static str) -> Self {
        Self {
            kind: Kind::View,
            name,
            identity_arguments: None,
            definition: ObjectDefinition::View(query),
        }
    }

    pub const fn materialized_view(
        name: &'static str,
        query: &'static str,
        population: MaterializedPopulation,
    ) -> Self {
        Self {
            kind: Kind::MaterializedView,
            name,
            identity_arguments: None,
            definition: ObjectDefinition::MaterializedView { query, population },
        }
    }

    pub const fn composite(name: &'static str, attributes: &'static [CompositeAttribute]) -> Self {
        Self {
            kind: Kind::CompositeType,
            name,
            identity_arguments: None,
            definition: ObjectDefinition::Composite(attributes),
        }
    }

    pub const fn domain(name: &'static str, domain: Domain) -> Self {
        Self {
            kind: Kind::Domain,
            name,
            identity_arguments: None,
            definition: ObjectDefinition::Domain(domain),
        }
    }

    pub const fn sequence(name: &'static str, sequence: Sequence) -> Self {
        Self {
            kind: Kind::Sequence,
            name,
            identity_arguments: None,
            definition: ObjectDefinition::Sequence(sequence),
        }
    }

    pub const fn collation(name: &'static str, collation: Collation) -> Self {
        Self {
            kind: Kind::Collation,
            name,
            identity_arguments: None,
            definition: ObjectDefinition::Collation(collation),
        }
    }

    pub const fn trigger(name: &'static str, trigger: Trigger) -> Self {
        Self {
            kind: Kind::Trigger,
            name,
            identity_arguments: None,
            definition: ObjectDefinition::Trigger(trigger),
        }
    }

    pub const fn policy(name: &'static str, policy: Policy) -> Self {
        Self {
            kind: Kind::Policy,
            name,
            identity_arguments: None,
            definition: ObjectDefinition::Policy(policy),
        }
    }

    pub const fn function(
        name: &'static str,
        identity_arguments: &'static str,
        declaration: &'static str,
    ) -> Self {
        Self {
            kind: Kind::Function,
            name,
            identity_arguments: Some(identity_arguments),
            definition: ObjectDefinition::Routine(declaration),
        }
    }

    pub const fn procedure(
        name: &'static str,
        identity_arguments: &'static str,
        declaration: &'static str,
    ) -> Self {
        Self {
            kind: Kind::Procedure,
            ..Self::function(name, identity_arguments, declaration)
        }
    }

    pub(super) fn statement(&self) -> String {
        let mut statement = self.render_statement(true);
        if let Some(ownership) = self.sequence_ownership_statement() {
            write!(statement, ";\n{ownership}").unwrap();
        }
        if let Some(mode) = self.trigger_mode_statement() {
            write!(statement, ";\n{mode}").unwrap();
        }
        statement
    }

    pub(super) fn compilation_statement(&self) -> String {
        self.render_statement(false)
    }

    pub(super) fn before_tables(&self) -> bool {
        matches!(
            self.kind,
            Kind::Collation | Kind::CompositeType | Kind::Domain | Kind::Sequence
        )
    }

    pub(super) fn sequence_ownership_statement(&self) -> Option<String> {
        let ObjectDefinition::Sequence(sequence) = &self.definition else {
            return None;
        };
        let (table, column) = sequence.owner?;
        Some(format!(
            "ALTER SEQUENCE {} OWNED BY {}.{}",
            ident(self.name), ident(table), ident(column),
        ))
    }

    pub(super) fn trigger_mode_statement(&self) -> Option<String> {
        let ObjectDefinition::Trigger(trigger) = &self.definition else {
            return None;
        };
        (trigger.mode != TriggerMode::Enabled).then(|| format!(
            "ALTER TABLE ONLY {} {} TRIGGER {}",
            ident(trigger.table), trigger.mode.action(), ident(self.name),
        ))
    }

    pub(super) fn trigger_table(&self) -> Option<&'static str> {
        match &self.definition {
            ObjectDefinition::Trigger(trigger) => Some(trigger.table),
            _ => None,
        }
    }

    pub(super) fn policy_table(&self) -> Option<&'static str> {
        match &self.definition {
            ObjectDefinition::Policy(policy) => Some(policy.table),
            _ => None,
        }
    }

    pub(super) fn materialized_population(&self) -> Option<MaterializedPopulation> {
        match self.definition {
            ObjectDefinition::MaterializedView { population, .. } => Some(population),
            _ => None,
        }
    }

    fn render_statement(&self, populate: bool) -> String {
        let name = ident(self.name);
        match &self.definition {
            ObjectDefinition::View(query) => format!("CREATE VIEW {name} AS {query}"),
            ObjectDefinition::Routine(declaration) => {
                let keyword = if self.kind == Kind::Function {
                    "FUNCTION"
                } else {
                    "PROCEDURE"
                };
                format!("CREATE {keyword} {name}{declaration}")
            }
            ObjectDefinition::MaterializedView { query, population } => {
                let query = query.trim_end().trim_end_matches(';');
                let data = if populate && *population == MaterializedPopulation::Populated {
                    "WITH DATA"
                } else {
                    "WITH NO DATA"
                };
                format!("CREATE MATERIALIZED VIEW {name} AS {query} {data}")
            }
            ObjectDefinition::Composite(attributes) => {
                let attributes = attributes
                    .iter()
                    .map(CompositeAttribute::definition)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("CREATE TYPE {name} AS ({attributes})")
            }
            ObjectDefinition::Domain(domain) => {
                format!("CREATE DOMAIN {name} AS {}", domain.definition())
            }
            ObjectDefinition::Sequence(sequence) => {
                format!("CREATE SEQUENCE {name} {}", sequence.definition())
            }
            ObjectDefinition::Collation(collation) => {
                format!("CREATE COLLATION {name} {}", collation.definition())
            }
            ObjectDefinition::Trigger(trigger) => trigger.statement(&name),
            ObjectDefinition::Policy(policy) => policy.statement(&name),
        }
    }

    pub(super) fn identity(&self) -> String {
        super::ddl::object_key(
            self.kind,
            self.trigger_table()
                .or_else(|| self.policy_table())
                .unwrap_or_default(),
            self.name,
            self.identity_arguments,
        )
    }
}

pub(super) struct ModuleObject {
    pub(super) module: &'static str,
    pub(super) definition: &'static Object,
}

pub struct Column {
    pub name: &'static str,
    pub data_type: &'static str,
    pub required: bool,
    pub default: Option<&'static str>,
    default_after_objects: bool,
    pub reference: Option<&'static str>,
    pub generation: Option<&'static str>,
    storage: Option<ColumnStorage>,
    compression: Option<ColumnCompression>,
    statistics_target: Option<i16>,
    planner_options: &'static [(&'static str, Option<&'static str>)],
}

#[cfg_attr(not(test), expect(dead_code, reason = "Declaration options exercised by the DbAdmin model fixtures"))]
impl Column {
    pub const fn required(name: &'static str, data_type: &'static str) -> Self {
        Self {
            name,
            data_type,
            required: true,
            default: None,
            default_after_objects: false,
            reference: None,
            generation: None,
            storage: None,
            compression: None,
            statistics_target: None,
            planner_options: &[],
        }
    }

    pub const fn optional(name: &'static str, data_type: &'static str) -> Self {
        Self {
            required: false,
            ..Self::required(name, data_type)
        }
    }

    pub const fn default(mut self, expression: &'static str) -> Self {
        self.default = Some(expression);
        self.default_after_objects = false;
        self
    }

    /// Resolve the default after installing locally declared routines and views.
    pub const fn default_after_objects(mut self, expression: &'static str) -> Self {
        self.default = Some(expression);
        self.default_after_objects = true;
        self
    }

    pub const fn references(mut self, target: &'static str) -> Self {
        self.reference = Some(target);
        self
    }

    pub const fn generated(mut self, clause: &'static str) -> Self {
        self.generation = Some(clause);
        self
    }

    pub const fn storage(mut self, storage: ColumnStorage) -> Self {
        self.storage = Some(storage);
        self
    }

    pub const fn compression(mut self, compression: ColumnCompression) -> Self {
        self.compression = Some(compression);
        self
    }

    /// Use -1 to restore PostgreSQL's ordinary statistics target.
    pub const fn statistics_target(mut self, target: i16) -> Self {
        self.statistics_target = Some(target);
        self
    }

    /// A named planner option with no value is reset to its PostgreSQL default.
    pub const fn planner_options(mut self, options: &'static [(&'static str, Option<&'static str>)]) -> Self {
        self.planner_options = options;
        self
    }

    pub(super) fn declared_options(&self) -> Option<ColumnOptions> {
        let mut options = ColumnOptions::default();
        options.storage = self.storage;
        options.compression = self.compression;
        options.statistics_target = self.statistics_target;
        options.planner_options = self.planner_options.iter().map(|(key, value)| {
            ((*key).to_owned(), value.map(str::to_owned))
        }).collect();
        (options.valid(false) && options.planner_options.len() == self.planner_options.len())
            .then_some(options)
    }

    pub(super) fn accepts_backfill(&self) -> bool {
        self.required
            && self.generation.is_none()
            && !matches!(self.data_type, "smallserial" | "serial" | "bigserial")
    }

    pub(super) fn needs_backfill_on_add(&self) -> bool {
        self.accepts_backfill() && self.default.is_none()
    }
}

pub struct Index {
    pub name: &'static str,
    definition: IndexDefinition,
    unique: bool,
}

enum IndexDefinition {
    Columns(&'static [&'static str]),
    Sql(&'static str),
}

impl Index {
    pub const fn new(name: &'static str, columns: &'static [&'static str]) -> Self {
        Self {
            name,
            definition: IndexDefinition::Columns(columns),
            unique: false,
        }
    }

    pub const fn unique(name: &'static str, columns: &'static [&'static str]) -> Self {
        Self {
            unique: true,
            ..Self::new(name, columns)
        }
    }

    pub const fn sql(name: &'static str, unique: bool, definition: &'static str) -> Self {
        Self {
            name,
            definition: IndexDefinition::Sql(definition),
            unique,
        }
    }
}

pub type StagedColumns = BTreeSet<(String, String)>;

pub(super) struct DeferredDefault {
    pub(super) table: &'static str,
    pub(super) column: &'static str,
    expression: &'static str,
}

impl DeferredDefault {
    pub(super) fn statement(&self) -> String {
        format!(
            "ALTER TABLE ONLY {} ALTER COLUMN {} SET DEFAULT {}",
            ident(self.table),
            ident(self.column),
            self.expression
        )
    }
}

pub(super) fn deferred_defaults(models: &[&Model]) -> impl Iterator<Item = DeferredDefault> {
    models.iter().flat_map(|model| {
        model.columns.iter().filter_map(|column| {
            column
                .default
                .filter(|_| column.default_after_objects)
                .map(|expression| DeferredDefault {
                    table: model.table,
                    column: column.name,
                    expression,
                })
        })
    })
}

pub fn render(models: &[&Model], enums: &[&Enum], staged: &StagedColumns) -> String {
    let mut ddl = String::new();
    for model in enums {
        let values = model
            .values
            .iter()
            .map(|value| literal(value))
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(ddl, "CREATE TYPE {} AS ENUM ({values});", ident(model.name)).unwrap();
    }
    for model in models {
        let mut definitions = Vec::new();
        for column in model.columns {
            let mut definition = format!("{} {}", ident(column.name), column.data_type);
            if column.required && !staged.contains(&(model.table.into(), column.name.into())) {
                definition.push_str(" NOT NULL");
            }
            if let Some(expression) = column.default.filter(|_| !column.default_after_objects) {
                definition.push_str(" DEFAULT ");
                definition.push_str(expression);
            }
            if let Some(generation) = column.generation {
                definition.push(' ');
                definition.push_str(generation);
            }
            definitions.push(definition);
        }
        definitions.extend(model.constraints.iter().map(|value| (*value).to_owned()));
        writeln!(
            ddl,
            "CREATE TABLE {} ({});",
            ident(model.table),
            definitions.join(", ")
        )
        .unwrap();
    }
    for model in models {
        let table = ident(model.table);
        for index in model.indexes {
            let unique = if index.unique { "UNIQUE " } else { "" };
            let definition = match index.definition {
                IndexDefinition::Columns(columns) => {
                    format!(
                        "({})",
                        columns
                            .iter()
                            .map(|column| ident(column))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
                IndexDefinition::Sql(definition) => definition.to_owned(),
            };
            writeln!(
                ddl,
                "CREATE {unique}INDEX {} ON {table} {definition};",
                ident(index.name),
            )
            .unwrap();
        }
    }
    // Foreign keys can cross module boundaries in both directions. Their referenced
    // tables and unique indexes must already exist, regardless of activation order.
    for model in models {
        let table = ident(model.table);
        for column in model.columns {
            if let Some(reference) = column.reference {
                let column = ident(column.name);
                writeln!(
                    ddl,
                    "ALTER TABLE {table} ADD FOREIGN KEY ({column}) REFERENCES {reference};"
                )
                .unwrap();
            }
        }
        for constraint in model.foreign_keys {
            writeln!(ddl, "ALTER TABLE {table} ADD {constraint};").unwrap();
        }
    }
    ddl
}

#[cfg(test)]
mod declaration_tests {
    use super::*;

    #[test]
    fn renders_policy_commands_view_triggers_and_builtin_c_locale() {
        for (command, clause) in [
            (PolicyCommand::All, "ALL"),
            (PolicyCommand::Update, "UPDATE"),
            (PolicyCommand::Delete, "DELETE"),
        ] {
            let sql = Policy::new("example", command).statement("example_policy");
            assert!(sql.ends_with(&format!(" AS PERMISSIVE FOR {clause}")), "{sql}");
        }
        let trigger = Trigger::new(
            "example_view",
            TriggerTiming::InsteadOf,
            "INSERT",
            "FOR EACH ROW EXECUTE FUNCTION insert_example()",
        );
        assert!(trigger.statement("on_insert").contains(" INSTEAD OF INSERT ON "));
        assert_eq!(
            Collation::Builtin(BuiltinLocale::C).definition(),
            "(PROVIDER = builtin, LOCALE = E'C')"
        );
    }
}
