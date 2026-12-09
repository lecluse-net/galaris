use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize, de};

use super::{Ddl, Kind, base_type, foreign::MappingIdentity, ident, operator_class, qualified};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Filters {
    explicit: bool,
    #[serde(skip_serializing_if = "is_false")]
    exact_scope: bool,
    schema: Option<Patterns>,
    table: Option<Patterns>,
    objects: BTreeMap<Kind, Patterns>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "enum")]
    enum_type: Option<Patterns>,
    #[serde(skip_serializing_if = "Option::is_none")]
    operator: Option<Patterns>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "operator-class")]
    operator_class: Option<Patterns>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "operator-family")]
    operator_family: Option<Patterns>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cast: Option<Patterns>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transform: Option<Patterns>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "access-method")]
    access_method: Option<Patterns>,
    #[serde(skip_serializing_if = "Option::is_none")]
    publication: Option<Patterns>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subscription: Option<Patterns>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "event-trigger")]
    event_trigger: Option<Patterns>,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<Patterns>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        rename = "foreign-data-wrapper"
    )]
    foreign_data_wrapper: Option<Patterns>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "foreign-server")]
    foreign_server: Option<Patterns>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "user-mapping")]
    user_mapping: Option<Patterns>,
    #[serde(skip_serializing_if = "is_false")]
    table_dependencies: bool,
}

impl<'de> Deserialize<'de> for Filters {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Config {
            explicit: bool,
            exact_scope: bool,
            schema: Option<Patterns>,
            table: Option<Patterns>,
            objects: BTreeMap<Kind, Patterns>,
            #[serde(rename = "enum")]
            enum_type: Option<Patterns>,
            #[serde(deserialize_with = "configured_pattern")]
            operator: Option<Patterns>,
            #[serde(rename = "operator-class", deserialize_with = "configured_pattern")]
            operator_class: Option<Patterns>,
            #[serde(rename = "operator-family", deserialize_with = "configured_pattern")]
            operator_family: Option<Patterns>,
            cast: Option<Patterns>,
            #[serde(deserialize_with = "configured_pattern")]
            transform: Option<Patterns>,
            #[serde(rename = "access-method", deserialize_with = "configured_pattern")]
            access_method: Option<Patterns>,
            publication: Option<Patterns>,
            subscription: Option<Patterns>,
            #[serde(rename = "event-trigger", deserialize_with = "configured_pattern")]
            event_trigger: Option<Patterns>,
            #[serde(deserialize_with = "configured_pattern")]
            language: Option<Patterns>,
            #[serde(
                rename = "foreign-data-wrapper",
                deserialize_with = "configured_pattern"
            )]
            foreign_data_wrapper: Option<Patterns>,
            #[serde(rename = "foreign-server", deserialize_with = "configured_pattern")]
            foreign_server: Option<Patterns>,
            #[serde(rename = "user-mapping", deserialize_with = "configured_pattern")]
            user_mapping: Option<Patterns>,
            table_dependencies: bool,
            #[serde(flatten)]
            by_type: BTreeMap<Kind, Patterns>,
        }

        let config = Config::deserialize(deserializer)?;
        let mut objects = config.objects;
        for (kind, patterns) in config.by_type {
            if objects.insert(kind, patterns).is_some() {
                return Err(de::Error::custom("A DDL object filter was defined twice"));
            }
        }
        Ok(Self {
            explicit: config.explicit || config.exact_scope,
            exact_scope: config.exact_scope,
            schema: config.schema,
            table: config.table,
            objects,
            enum_type: config.enum_type,
            operator: config.operator,
            operator_class: config.operator_class,
            operator_family: config.operator_family,
            cast: config.cast,
            transform: config.transform,
            access_method: config.access_method,
            publication: config.publication,
            subscription: config.subscription,
            event_trigger: config.event_trigger,
            language: config.language,
            foreign_data_wrapper: config.foreign_data_wrapper,
            foreign_server: config.foreign_server,
            user_mapping: config.user_mapping,
            table_dependencies: config.table_dependencies,
        })
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

fn configured_pattern<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Patterns>, D::Error> {
    Patterns::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
struct Patterns {
    includes: Vec<String>,
    excludes: Vec<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    identities: BTreeSet<String>,
    #[serde(skip_serializing_if = "is_false")]
    require_match: bool,
}

impl<'de> Deserialize<'de> for Patterns {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Names {
            One(String),
            Many(Vec<String>),
        }

        impl Names {
            fn into_vec(self) -> Vec<String> {
                match self {
                    Self::One(name) => vec![name],
                    Self::Many(names) => names,
                }
            }
        }

        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Input {
            Names(Names),
            Rules(Rules),
            Empty(()),
        }

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Rules {
            includes: Option<Names>,
            excludes: Option<Names>,
            #[serde(default)]
            identities: BTreeSet<String>,
            #[serde(default)]
            require_match: bool,
        }

        Ok(match Input::deserialize(deserializer)? {
            Input::Names(names) => Self {
                includes: names.into_vec(),
                ..Self::default()
            },
            Input::Rules(rules) => Self {
                includes: rules.includes.map(Names::into_vec).unwrap_or_default(),
                excludes: rules.excludes.map(Names::into_vec).unwrap_or_default(),
                identities: rules.identities,
                require_match: rules.require_match,
            },
            Input::Empty(()) => Self::default(),
        })
    }
}

impl Patterns {
    fn exact(names: impl Iterator<Item = String>) -> Option<Self> {
        let includes: Vec<_> = names
            .map(|name| {
                name.replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            })
            .collect();
        (!includes.is_empty()).then_some(Self {
            includes,
            ..Self::default()
        })
    }

    fn identities(names: impl Iterator<Item = String>) -> Option<Self> {
        let identities: BTreeSet<_> = names.collect();
        (!identities.is_empty()).then_some(Self {
            identities,
            ..Self::default()
        })
    }

    fn extend(&mut self, other: &Self) {
        self.includes.extend(other.includes.iter().cloned());
        self.excludes.extend(other.excludes.iter().cloned());
        self.identities.extend(other.identities.iter().cloned());
        self.require_match |= other.require_match;
    }

    fn accepts(&self, names: &[&str], identity: &str, explicit: bool, dependency: bool) -> bool {
        let matches = |pattern: &String| names.iter().any(|name| wildcard(pattern, name));
        !self.excludes.iter().any(matches)
            && (self.identities.contains(identity)
                || self.includes.iter().any(matches)
                || !self.require_match && (dependency
                    || self.includes.is_empty()
                        && self.identities.is_empty()
                        && (!explicit || !self.excludes.is_empty())))
    }
}

fn wildcard(pattern: &str, value: &str) -> bool {
    let value: Vec<_> = value.chars().collect();
    let mut matched = vec![false; value.len() + 1];
    matched[0] = true;
    let mut chars = pattern.chars();
    while let Some(pattern) = chars.next() {
        if pattern == '%' {
            for index in 1..matched.len() {
                matched[index] |= matched[index - 1];
            }
            continue;
        }
        let single = pattern == '_';
        let pattern = if pattern == '\\' {
            let Some(literal) = chars.next() else {
                return false;
            };
            literal
        } else {
            pattern
        };
        for index in (1..matched.len()).rev() {
            matched[index] = matched[index - 1] && (single || pattern == value[index - 1]);
        }
        matched[0] = false;
    }
    matched[value.len()]
}

impl Filters {
    pub(super) fn include_table_dependencies(&mut self) {
        self.table_dependencies = true;
    }

    pub(super) fn extend(&mut self, other: &Self) {
        self.explicit |= other.explicit;
        self.exact_scope |= other.exact_scope;
        self.table_dependencies |= other.table_dependencies;
        if let Some(schema) = &other.schema {
            self.schema.get_or_insert_default().extend(schema);
        }
        if let Some(table) = &other.table {
            self.table.get_or_insert_default().extend(table);
        }
        if let Some(enum_type) = &other.enum_type {
            self.enum_type.get_or_insert_default().extend(enum_type);
        }
        if let Some(operator) = &other.operator {
            self.operator.get_or_insert_default().extend(operator);
        }
        if let Some(cast) = &other.cast {
            self.cast.get_or_insert_default().extend(cast);
        }
        if let Some(publication) = &other.publication {
            self.publication.get_or_insert_default().extend(publication);
        }
        if let Some(subscription) = &other.subscription {
            self.subscription
                .get_or_insert_default()
                .extend(subscription);
        }
        if let Some(event_trigger) = &other.event_trigger {
            self.event_trigger
                .get_or_insert_default()
                .extend(event_trigger);
        }
        for (current, added) in [
            (&mut self.operator_class, &other.operator_class),
            (&mut self.operator_family, &other.operator_family),
            (&mut self.access_method, &other.access_method),
            (&mut self.language, &other.language),
            (&mut self.transform, &other.transform),
            (&mut self.foreign_data_wrapper, &other.foreign_data_wrapper),
            (&mut self.foreign_server, &other.foreign_server),
            (&mut self.user_mapping, &other.user_mapping),
        ] {
            if let Some(added) = added {
                current.get_or_insert_default().extend(added);
            }
        }
        for (kind, patterns) in &other.objects {
            self.objects.entry(*kind).or_default().extend(patterns);
        }
    }

    pub(super) fn model_schema(schema: &super::Schema) -> Self {
        let extensions = Patterns::exact(
            schema
                .objects
                .values()
                .filter(|object| object.kind == Kind::Extension)
                .map(|object| object.name.clone()),
        );
        let declared = [
            Kind::Collation,
            Kind::Sequence,
            Kind::CompositeType,
            Kind::Domain,
            Kind::View,
            Kind::MaterializedView,
            Kind::Function,
            Kind::Procedure,
        ]
            .into_iter()
            .filter_map(|kind| {
                Patterns::identities(
                    schema.objects.values().filter(|object| object.kind == kind)
                        .map(|object| object_identity("public", object)),
                )
                .map(|patterns| (kind, patterns))
            });
        Self {
            explicit: true,
            table: Patterns::exact(schema.tables.keys().cloned()),
            enum_type: Patterns::exact(schema.enums.keys().cloned()),
            objects: extensions
                .into_iter()
                .map(|match_extension| (Kind::Extension, match_extension))
                .chain(declared)
                .chain([Kind::Trigger, Kind::Policy].map(|kind| {
                    (kind, Patterns {
                        identities: schema.objects.values().filter(|object| object.kind == kind)
                            .map(|object| object_identity("public", object)).collect(),
                        require_match: true,
                        ..Patterns::default()
                    })
                }))
                .chain([(
                    Kind::ExtendedStatistics,
                    Patterns {
                        excludes: vec!["%".into()],
                        ..Patterns::default()
                    },
                )])
                .collect(),
            table_dependencies: true,
            ..Self::default()
        }
    }

    pub fn from_snapshot(ddl: &Ddl) -> Self {
        let mut objects = BTreeMap::<_, Vec<_>>::new();
        for (schema, contents) in &ddl.schemas {
            for object in contents.objects.values() {
                objects
                    .entry(object.kind)
                    .or_default()
                    .push(object_identity(schema, object));
            }
        }
        for clone in &ddl.partition_trigger_clones {
            objects.entry(Kind::Trigger).or_default().push(clone.trigger.key());
        }
        Self {
            explicit: true,
            exact_scope: ddl.filters.exact_scope || ddl.database_filters.exact_scope,
            schema: Patterns::identities(ddl.schemas.keys().map(|name| ident(name))),
            operator_class: Patterns::identities(ddl.schemas.iter().flat_map(|(schema, contents)| {
                contents.operator_classes.values().map(move |class| {
                    operator_class::identity(schema, &class.name, &class.method)
                })
            })),
            operator_family: Patterns::identities(ddl.schemas.iter().flat_map(|(schema, contents)| {
                contents.operator_families.values().map(move |family| {
                    operator_class::identity(schema, &family.name, &family.method)
                })
            })),
            table: Patterns::identities(ddl.schemas.iter().flat_map(|(schema, contents)| {
                contents
                    .tables
                    .keys()
                    .map(move |name| qualified(schema, name))
            })),
            enum_type: Patterns::identities(ddl.schemas.iter().flat_map(|(schema, contents)| {
                contents
                    .enums
                    .keys()
                    .map(move |name| qualified(schema, name))
            })),
            operator: Patterns::identities(ddl.schemas.iter().flat_map(|(schema, contents)| {
                contents.operators.values().map(move |operator| operator.identity(schema))
            })),
            cast: Patterns::identities(
                ddl.casts.keys().cloned().chain(ddl.remove_casts.iter().map(|identity| identity.key())),
            ),
            transform: Patterns::identities(
                ddl.transforms.keys().cloned().chain(ddl.remove_transforms.iter().map(|identity| identity.key())),
            ),
            access_method: Patterns::identities(
                ddl.access_methods
                    .keys()
                    .chain(&ddl.remove_access_methods)
                    .map(|name| ident(name)),
            ),
            publication: Patterns::identities(
                ddl.publications
                    .keys()
                    .chain(&ddl.remove_publications)
                    .map(|name| ident(name)),
            ),
            subscription: Patterns::identities(
                ddl.subscriptions
                    .keys()
                    .chain(&ddl.remove_subscriptions)
                    .map(|name| ident(name)),
            ),
            event_trigger: Patterns::identities(
                ddl.event_triggers
                    .keys()
                    .chain(&ddl.remove_event_triggers)
                    .map(|name| ident(name)),
            ),
            language: Patterns::identities(
                ddl.languages
                    .keys()
                    .chain(&ddl.remove_languages)
                    .map(|name| ident(name)),
            ),
            foreign_data_wrapper: Patterns::identities(
                ddl.foreign_data
                    .wrappers
                    .keys()
                    .chain(&ddl.foreign_data.remove_wrappers)
                    .map(|name| ident(name)),
            ),
            foreign_server: Patterns::identities(
                ddl.foreign_data
                    .servers
                    .keys()
                    .chain(&ddl.foreign_data.remove_servers)
                    .map(|name| ident(name)),
            ),
            user_mapping: Patterns::identities(
                ddl.foreign_data
                    .mappings
                    .iter()
                    .map(|mapping| &mapping.identity)
                    .chain(&ddl.foreign_data.remove_mappings)
                    .map(MappingIdentity::target),
            ),
            objects: objects
                .into_iter()
                .filter_map(|(kind, names)| {
                    Patterns::identities(names.into_iter()).map(|patterns| (kind, patterns))
                })
                .collect(),
            table_dependencies: false,
        }
    }

    pub(super) fn exact_snapshot(ddl: &Ddl) -> Self {
        Self {
            exact_scope: true,
            ..Self::from_snapshot(ddl)
        }
    }

    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub(super) fn validate_clear(&self) -> Result<(), super::DbAdminError> {
        if !self.explicit {
            return Err(super::DbAdminError::Message(
                "DDL clear requires an explicit filter",
            ));
        }
        if [
            &self.operator,
            &self.operator_class,
            &self.operator_family,
            &self.cast,
            &self.transform,
            &self.access_method,
            &self.publication,
            &self.subscription,
            &self.event_trigger,
            &self.language,
            &self.foreign_data_wrapper,
            &self.foreign_server,
            &self.user_mapping,
        ]
        .into_iter()
        .any(Option::is_some)
        {
            return Err(super::DbAdminError::Message(
                "DDL clear does not select operator or database-wide families",
            ));
        }
        if let Some(kind) = self.objects.keys().find(|kind| !super::plan::clear::supports_kind(**kind)) {
            return Err(super::DbAdminError::Plan(format!(
                "DDL clear does not support the {kind:?} family"
            )));
        }
        Ok(())
    }

    pub fn restricts_tables(&self) -> bool {
        self.explicit || self.table.is_some()
    }

    pub fn restricts_schemas_or_tables(&self) -> bool {
        self.schema.is_some() || self.restricts_tables()
    }

    fn accepts_schema(&self, schema: &str) -> bool {
        self.schema.as_ref().is_none_or(|filter| {
            filter.accepts(&[schema], &ident(schema), self.explicit, false)
        })
    }

    fn accepts_relation(&self, filter: &Patterns, schema: &str, name: &str) -> bool {
        filter.accepts(
            &[name, &format!("{schema}.{name}")],
            &qualified(schema, name),
            self.explicit,
            false,
        )
    }

    pub(in crate::core::dbadmin) fn matches_materialized_view(&self, schema: &str, name: &str) -> bool {
        self.accepts_schema(schema)
            && self
                .objects
                .get(&Kind::MaterializedView)
                .map_or(!self.explicit, |filter| self.accepts_relation(filter, schema, name))
    }

    pub(in crate::core::dbadmin) fn matches_sequence_binding(
        &self,
        (table_schema, table): (&str, &str),
        (sequence_schema, sequence): (&str, &str),
    ) -> bool {
        let sequence_filter = self.objects.get(&Kind::Sequence);
        (!self.explicit || self.table.is_some() || sequence_filter.is_some())
            && self.accepts_schema(table_schema)
            && self.accepts_schema(sequence_schema)
            && self.table.as_ref().is_none_or(|filter| {
                self.accepts_relation(filter, table_schema, table)
            })
            && sequence_filter.map_or(!self.exact_scope, |filter| {
                self.accepts_relation(filter, sequence_schema, sequence)
            })
    }

    pub(super) fn selects_extension_configuration(
        &self,
        schema: &str,
        name: &str,
        sequence: bool,
    ) -> bool {
        let selection = if sequence {
            self.objects.get(&Kind::Sequence)
        } else {
            self.table.as_ref()
        };
        self.accepts_schema(schema)
            && selection.map_or(!self.explicit, |filter| self.accepts_relation(filter, schema, name))
    }

    pub(in crate::core::dbadmin) fn matches_trigger(
        &self,
        schema: &str,
        table: &str,
        name: &str,
    ) -> bool {
        let table_name = qualified(schema, table);
        let accepts_table = self.table.as_ref().is_none_or(|filter| {
            self.accepts_relation(filter, schema, table)
        });
        self.accepts_schema(schema)
            && accepts_table
            && self.objects.get(&Kind::Trigger).map_or_else(
                || !self.explicit
                    || !self.exact_scope && self.table_dependencies && self.table.is_some(),
                |filter| {
                    filter.accepts(
                        &[name, &format!("{schema}.{name}"), &format!("{schema}.{table}.{name}")],
                        &format!("{table_name}.{}", ident(name)),
                        self.explicit,
                        false,
                    )
                },
            )
    }

    pub fn selects_subscriptions(&self) -> bool {
        self.subscription.is_some()
    }

    pub(super) fn selects_event_triggers(&self) -> bool {
        self.event_trigger.is_some()
    }

    pub(super) fn selects_access_methods(&self) -> bool {
        self.access_method.is_some()
    }

    pub(super) fn selects_languages(&self) -> bool {
        self.language.is_some()
    }

    pub(super) fn selects_foreign_data(&self) -> bool {
        self.foreign_data_wrapper.is_some()
            || self.foreign_server.is_some()
            || self.user_mapping.is_some()
    }

    pub(super) fn apply_foreign_data(&self, ddl: &mut Ddl, include_detached: bool) {
        let all = include_detached && !self.explicit;
        if all && !self.selects_foreign_data() {
            return;
        }
        let tables = ddl
            .schemas
            .values()
            .flat_map(|schema| schema.tables.values())
            .filter_map(|table| table.foreign.as_ref());
        let servers: BTreeSet<_> = tables
            .clone()
            .map(|foreign| foreign.server.as_str())
            .collect();
        let wrappers: BTreeSet<_> = tables.map(|foreign| foreign.wrapper.as_str()).collect();
        let accepts = |filter: Option<&Patterns>, name: &str, identity: &str, attached: bool| {
            let attached = attached && !self.exact_scope;
            filter.map_or(all || attached, |patterns| {
                patterns.accepts(
                    &[name],
                    identity,
                    self.explicit,
                    attached && self.table_dependencies,
                )
            })
        };
        let foreign = &mut ddl.foreign_data;
        foreign.wrappers.retain(|name, _| {
            accepts(
                self.foreign_data_wrapper.as_ref(),
                name,
                &ident(name),
                wrappers.contains(name.as_str()),
            )
        });
        foreign.servers.retain(|name, _| {
            accepts(
                self.foreign_server.as_ref(),
                name,
                &ident(name),
                servers.contains(name.as_str()),
            )
        });
        foreign.mappings.retain(|mapping| {
            let identity = mapping.identity.target();
            accepts(
                self.user_mapping.as_ref(),
                &identity,
                &identity,
                servers.contains(mapping.identity.server.as_str()),
            )
        });
        foreign.remove_wrappers.retain(|name| {
            accepts(
                self.foreign_data_wrapper.as_ref(),
                name,
                &ident(name),
                false,
            )
        });
        foreign
            .remove_servers
            .retain(|name| accepts(self.foreign_server.as_ref(), name, &ident(name), false));
        foreign.remove_mappings.retain(|mapping| {
            let identity = mapping.target();
            accepts(self.user_mapping.as_ref(), &identity, &identity, false)
        });
    }

    pub fn apply(&self, ddl: &mut Ddl) {
        let accepts_cast = |key: &str| {
            self.cast.as_ref().map_or(!self.restricts_tables(), |filter| {
                filter.accepts(&[key], key, self.explicit, false)
            })
        };
        let accepts_schema = |schema: &str| self.accepts_schema(schema);
        ddl.casts.retain(|key, cast| {
            accepts_cast(key) && cast.user_schemas().all(accepts_schema)
        });
        ddl.remove_casts.retain(|identity| {
            accepts_cast(&identity.key()) && identity.user_schemas().all(accepts_schema)
        });
        let accepts_transform = |key: &str| {
            self.transform.as_ref().map_or(!self.explicit && !self.restricts_tables(), |filter| {
                filter.accepts(&[key], key, self.explicit, false)
            })
        };
        ddl.transforms.retain(|key, transform| {
            accepts_transform(key) && transform.user_schemas().all(accepts_schema)
        });
        ddl.remove_transforms.retain(|identity| {
            accepts_transform(&identity.key()) && identity.user_schemas().all(accepts_schema)
        });
        let accepts_publication = |name: &String| {
            self.publication.as_ref().map_or(!self.explicit, |filter| {
                filter.accepts(&[name], &ident(name), self.explicit, false)
            })
        };
        ddl.publications.retain(|name, _| accepts_publication(name));
        ddl.remove_publications.retain(accepts_publication);
        let accepts_subscription = |name: &String| {
            self.subscription.as_ref().map_or(!self.explicit, |filter| {
                filter.accepts(&[name], &ident(name), self.explicit, false)
            })
        };
        ddl.subscriptions
            .retain(|name, _| accepts_subscription(name));
        ddl.remove_subscriptions.retain(accepts_subscription);
        let accepts_event_trigger = |name: &String| {
            self.event_trigger
                .as_ref()
                .map_or(!self.explicit, |filter| {
                    filter.accepts(&[name], &ident(name), self.explicit, false)
                })
        };
        ddl.event_triggers
            .retain(|name, _| accepts_event_trigger(name));
        ddl.remove_event_triggers.retain(accepts_event_trigger);
        let accepts_language = |name: &String| {
            self.language.as_ref().map_or(!self.explicit, |filter| {
                filter.accepts(&[name], &ident(name), self.explicit, false)
            })
        };
        ddl.languages.retain(|name, _| accepts_language(name));
        ddl.remove_languages.retain(accepts_language);
        let manages_schema_access = self.schema.is_some() || self.is_default();
        ddl.schemas.retain(|schema, ddl| {
            if !self.accepts_schema(schema) {
                return false;
            }
            if !manages_schema_access {
                ddl.access = None;
                ddl.default_privileges = None;
            }
            ddl.tables.retain(|table, _| {
                self.table.as_ref().map_or(!self.explicit, |filter| {
                    self.accepts_relation(filter, schema, table)
                })
            });
            ddl.enums.retain(|name, _| {
                self.enum_type.as_ref().map_or(!self.explicit, |filter| {
                    self.accepts_relation(filter, schema, name)
                })
            });
            ddl.operators.retain(|key, operator| {
                self.operator.as_ref().map_or(!self.explicit, |filter| {
                    filter.accepts(
                        &[&operator.name, &format!("{schema}.{}", operator.name), key],
                        &operator.identity(schema),
                        self.explicit,
                        false,
                    )
                })
            });
            true
        });
        let selected_tables: BTreeMap<_, BTreeSet<_>> = if self.table_dependencies && !self.exact_scope {
            ddl.schemas
                .iter()
                .map(|(name, contents)| (name.clone(), contents.tables.keys().cloned().collect()))
                .collect()
        } else {
            BTreeMap::new()
        };
        // A selected type brings its exact callback and constructor signatures.
        let selected_types = ddl.schemas.iter().flat_map(|(schema, contents)| {
            contents.objects.values().filter(move |object| {
                !self.exact_scope && matches!(object.kind, Kind::BaseType | Kind::RangeType)
                    && self.accepts_object(schema, object, false)
            })
        });
        let type_routines: BTreeSet<_> = base_type::routines(selected_types.clone())
            .into_iter()
            .chain(selected_types
                .filter_map(|object| object.range_dependencies.as_ref())
                .flat_map(base_type::RangeDependencies::routines))
            .map(|(schema, name, arguments)| (schema.to_owned(), name.to_owned(), arguments.to_owned()))
            .collect();
        for (schema, contents) in &mut ddl.schemas {
            contents.objects.retain(|_, object| {
                let dependency = object.owning_table().is_some_and(|table| {
                    let parent_schema = object.parent_schema.as_ref().unwrap_or(schema);
                    selected_tables
                        .get(parent_schema)
                        .is_some_and(|tables| tables.contains(table))
                }) || base_type::routine_key(schema, object).is_some_and(|(schema, name, arguments)| {
                    type_routines.contains(&(schema.to_owned(), name.to_owned(), arguments.to_owned()))
                });
                self.accepts_object(schema, object, dependency)
            });
            if !self.is_default() {
                contents.restrict_relation_access();
                contents.restrict_partition_index_topology();
            }
        }
        super::trigger_clones::retain(ddl, self);
        self.apply_operator_classes(ddl);
        let references = super::access_method::references(&ddl.schemas);
        ddl.access_methods.retain(|name, method| {
            let attached = !self.exact_scope
                && (references.contains(name.as_str()) || method.has_handler(&ddl.schemas));
            self.access_method.as_ref().map_or(!self.explicit || attached, |filter| {
                filter.accepts(
                    &[name],
                    &ident(name),
                    self.explicit,
                    attached && self.table_dependencies,
                )
            })
        });
        ddl.remove_access_methods.retain(|name| {
            self.access_method.as_ref().map_or(!self.explicit, |filter| {
                filter.accepts(&[name], &ident(name), self.explicit, false)
            })
        });
    }

    pub(super) fn accepts_object(&self, schema: &str, object: &super::Object, dependency: bool) -> bool {
        let dependency = dependency && !self.exact_scope;
        self.objects.get(&object.kind).map_or_else(
            || !self.explicit || dependency,
            |filter| {
                let name = &object.name;
                let qualified_name = format!("{schema}.{name}");
                let routine_name = object.aggregate_access.as_ref()
                    .map(|access| format!("{qualified_name}({})", access.arguments));
                filter.accepts(
                    &[name, &qualified_name, &object_name(schema, object), routine_name.as_deref().unwrap_or(&qualified_name)],
                    &object_identity(schema, object), self.explicit, dependency,
                )
            },
        )
    }

    fn apply_operator_classes(&self, ddl: &mut Ddl) {
        for contents in ddl.schemas.values_mut() {
            contents.operator_class_uses.retain(|usage| {
                contents.tables.contains_key(&usage.relation)
                    || contents.objects.values().any(|object| {
                        object.kind == Kind::MaterializedView && object.name == usage.relation
                    })
            });
        }
        let attached = if self.table_dependencies && !self.exact_scope { operator_class::attached_classes(ddl) }
            else { BTreeSet::new() };
        let accepts = |filter: Option<&Patterns>, schema: &str, name: &str, method: &str, dependency| {
            let dependency = dependency && !self.exact_scope;
            filter.map_or(!self.explicit || dependency, |patterns| {
                patterns.accepts(
                    &[name, &format!("{schema}.{name}"), &format!("{schema}.{name} USING {method}")],
                    &operator_class::identity(schema, name, method), self.explicit, dependency,
                )
            })
        };
        for (schema, contents) in &mut ddl.schemas {
            contents.operator_classes.retain(|key, class| {
                accepts(self.operator_class.as_ref(), schema, &class.name, &class.method,
                    attached.contains(&(schema.clone(), key.clone())))
            });
        }

        let mut required = operator_class::attached_families(ddl);
        let mut selected = BTreeSet::new();
        loop {
            let previous = selected.len();
            for (schema, contents) in &ddl.schemas {
                for (key, family) in &contents.operator_families {
                    let identity = (schema.clone(), key.clone());
                    if accepts(self.operator_family.as_ref(), schema, &family.name, &family.method,
                        required.contains(&identity)) && selected.insert(identity)
                    {
                        required.extend(family.sort_families());
                    }
                }
            }
            if selected.len() == previous { break; }
        }
        for (schema, contents) in &mut ddl.schemas {
            contents.operator_families.retain(|key, _| selected.contains(&(schema.clone(), key.clone())));
        }
    }
}

fn object_identity(schema: &str, object: &super::Object) -> String {
    if let Some(signature) = &object.identity_arguments {
        format!("{}({signature})", qualified(schema, &object.name))
    } else if let Some(parent) = &object.parent {
        format!("{}.{}", qualified(schema, parent), ident(&object.name))
    } else {
        qualified(schema, &object.name)
    }
}

fn object_name(schema: &str, object: &super::Object) -> String {
    let name = &object.name;
    if let Some(signature) = &object.identity_arguments {
        format!("{schema}.{name}({signature})")
    } else if let Some(parent) = &object.parent {
        format!("{schema}.{parent}.{name}")
    } else {
        format!("{schema}.{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::Patterns;

    #[test]
    fn required_matches_never_select_implicit_dependencies() {
        let strict: Patterns = serde_json::from_str(
            r#"{"require_match":true,"excludes":"protected"}"#,
        )
        .unwrap();
        let legacy: Patterns = serde_json::from_str(r#"{"excludes":"protected"}"#).unwrap();
        assert!(!strict.accepts(&["external"], "schema.table.external", false, true));
        assert!(legacy.accepts(&["external"], "schema.table.external", false, true));

        let strict: Patterns = serde_json::from_str(
            r#"{"require_match":true,"identities":["schema.table.owned","schema.table.protected"],
                "includes":"included","excludes":"protected"}"#,
        )
        .unwrap();
        assert!(strict.accepts(&["owned"], "schema.table.owned", true, false));
        assert!(strict.accepts(&["included"], "schema.table.included", true, false));
        assert!(!strict.accepts(&["protected"], "schema.table.protected", false, true));
    }
}
