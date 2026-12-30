//! Pure routing. A plan lives only as long as its producer transaction.
//! Direct dispatch cannot acquire a pool, enqueue work or retry a failed action.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

mod facts;
#[cfg(test)]
pub use facts::with_test_publisher;
pub use facts::{Dispatch, Fact, Publisher, commit, commit_with, install};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Immediate,
    High,
    Normal,
    Low,
}

impl Level {
    pub fn priority(self) -> Option<i16> {
        match self {
            Self::Immediate => None,
            Self::High => Some(1),
            Self::Normal => Some(2),
            Self::Low => Some(3),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub key: String,
    pub event: String,
    pub level: Level,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub observe_only: bool,
    pub actions: Vec<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<i32>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Registry {
    pub revision: i64,
    rules: Vec<Rule>,
    #[serde(skip)]
    by_event: HashMap<String, Vec<usize>>,
}

impl Registry {
    // Each published revision owns its immutable index. Preserve declaration
    // order within an event, including source wildcards and multiple actions.
    pub fn compile(
        revision: i64,
        rules: Vec<Rule>,
        compatible: impl Fn(&Rule, &str) -> bool,
    ) -> Result<Self, &'static str> {
        let mut registry = Self { revision, rules, by_event: HashMap::new() };
        registry.validate(compatible)?;
        for (index, rule) in registry.rules.iter().enumerate() {
            if rule.enabled {
                registry.by_event.entry(rule.event.clone()).or_default().push(index);
            }
        }
        Ok(registry)
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    fn validate(
        &self,
        compatible: impl Fn(&Rule, &str) -> bool,
    ) -> Result<(), &'static str> {
        let mut keys = BTreeSet::new();
        for rule in &self.rules {
            if rule.key.is_empty()
                || rule.key.contains('\0')
                // Each delivery stores its key in varchar(80).
                || rule.key.chars().count() > 80
                || !keys.insert(&rule.key)
            {
                return Err("Invalid or duplicate event rule key");
            }
            let mut actions = BTreeSet::new();
            if rule.actions.is_empty()
                || rule
                    .actions
                    .iter()
                    .any(|action| !actions.insert(action) || !compatible(rule, action))
            {
                return Err("Missing, duplicate or incompatible event action");
            }
        }
        Ok(())
    }

    pub fn routes<'a>(
        &'a self,
        event: &'a str,
        source: &'a str,
    ) -> impl Iterator<Item = (usize, &'a Rule, &'a str)> {
        self.by_event
            .get(event)
            .into_iter()
            .flatten()
            .map(|&i| (i, &self.rules[i]))
            .filter(move |(_, r)| r.source.as_deref().is_none_or(|s| s == source))
            .flat_map(|(i, rule)| rule.actions.iter().map(move |a| (i, rule, a.as_str())))
    }
}

#[derive(Default)]
#[must_use = "Dispatch only after the outer transaction commits"]
pub struct Direct<T> {
    ordered: Vec<T>,
    seen: BTreeSet<T>,
}

impl<T: Ord + Copy> Direct<T> {
    /// Coalesce identical invalidations within this emission only.
    pub fn push(&mut self, call: T) {
        if self.seen.insert(call) {
            self.ordered.push(call);
        }
    }

    pub fn dispatch(self, mut invoke: impl FnMut(T) -> Result<(), ()>) -> usize {
        let mut failures = 0;
        for call in self.ordered {
            if invoke(call).is_err() {
                failures += 1;
            }
        }
        failures
    }
}

#[cfg(test)]
#[path = "tests/unit/mod.rs"]
mod tests;
