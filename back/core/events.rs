//! Pure routing. A plan lives only as long as its producer transaction.
//! Direct dispatch cannot acquire a pool, enqueue work or retry a failed action.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

mod facts;
#[cfg(test)]
pub(crate) use facts::with_test_publisher;
pub(crate) use facts::{Dispatch, Fact, Publisher, commit, commit_with, install};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Level {
    Immediate,
    High,
    Normal,
    Low,
}

impl Level {
    pub(crate) fn priority(self) -> Option<i16> {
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
pub(crate) struct Rule {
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
pub(crate) struct Registry {
    pub revision: i64,
    rules: Vec<Rule>,
    #[serde(skip)]
    by_event: HashMap<String, Vec<usize>>,
}

impl Registry {
    // Each published revision owns its immutable index. Preserve declaration
    // order within an event, including source wildcards and multiple actions.
    pub(crate) fn compile(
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

    pub(crate) fn rules(&self) -> &[Rule] {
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

    pub(crate) fn routes<'a>(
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
pub(crate) struct Direct<T> {
    ordered: Vec<T>,
    seen: BTreeSet<T>,
}

impl<T: Ord + Copy> Direct<T> {
    /// Coalesce identical invalidations within this emission only.
    pub(crate) fn push(&mut self, call: T) {
        if self.seen.insert(call) {
            self.ordered.push(call);
        }
    }

    pub(crate) fn dispatch(self, mut invoke: impl FnMut(T) -> Result<(), ()>) -> usize {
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
mod tests {
    use super::*;

    #[test]
    fn large_registries_preserve_order_and_count_storage_characters() {
        let mut rules = Vec::new();
        for index in 0..129 {
            rules.push(Rule {
                key: format!("rule {index}"),
                event: "file.created".to_owned(),
                enabled: true,
                level: Level::High,
                actions: (0..17).map(|id| format!("action {id}")).collect(),
                source: None,
                connection_id: None,
                observe_only: false,
            });
        }
        rules[128].key = "é".repeat(80);
        let registry = Registry::compile(1, rules.clone(), |_, _| true).unwrap();
        let routes: Vec<_> = registry.routes("file.created", "project").collect();
        assert_eq!(routes.len(), 129 * 17);
        let (index, last, action) = routes.last().unwrap();
        assert_eq!(
            (*index, last.key.as_str(), *action),
            (128, "é".repeat(80).as_str(), "action 16")
        );
        rules[128].key.push('x');
        assert!(Registry::compile(2, rules, |_, _| true).is_err());
    }

    #[test]
    fn event_launch_requires_an_explicit_level_and_isolates_direct_errors() {
        let mut value = serde_json::json!({"key":"r","event":"file.created","enabled":true,
            "source":"project","actions":["refresh","wake"]});
        for invalid in [serde_json::Value::Null, serde_json::json!("urgent")] {
            value["level"] = invalid;
            assert!(serde_json::from_value::<Rule>(value.clone()).is_err());
        }
        value["level"] = "immediate".into();
        let rule: Rule = serde_json::from_value(value).unwrap();
        let registry = Registry::compile(1, vec![rule.clone()], |_, _| true).unwrap();
        assert!(Registry::compile(1, vec![rule.clone()], |_, a| a == "wake").is_err());
        assert_eq!(registry.routes("file.created", "agent").count(), 0);
        let mut pending = Direct::default();
        for (_, r, action) in registry.routes("file.created", "project") {
            assert_eq!(r.level.priority(), None);
            pending.push(action);
        }
        let mut calls = vec![];
        assert_eq!(
            pending.dispatch(|a| {
                calls.push(a);
                if a == "refresh" { Err(()) } else { Ok(()) }
            }),
            1
        );
        assert_eq!(calls, ["refresh", "wake"]);
        assert!(Registry::compile(2, vec![rule.clone(), rule], |_, _| true).is_err());
    }
}
