//! One committed snapshot of public scalar settings per server instance.
use std::{collections::BTreeMap, sync::LazyLock};
use sqlx::PgPool;
use crate::core::store::{self, Snapshot};

type Values = BTreeMap<String, Option<String>>;
const MAX_BYTES: usize = 256;
static KEYS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    super::definitions::catalogue().iter()
        .filter(|p| !p.secret && p.privileges().is_some() && p.prompt_default().is_none())
        .map(|p| p.name.as_str()).collect()
});
static SETTINGS: Snapshot<Values> = Snapshot::new(&["params"]);

pub(crate) fn invalidate(pool: &PgPool) {
    store::invalidate(pool, &["params"]);
}

pub(crate) async fn stored_values(pool: &PgPool, names: &[&str]) -> Result<Values, sqlx::Error> {
    if !names.iter().all(|name| KEYS.contains(name)) {
        return super::stored_values_in(pool, names).await;
    }
    let rows = SETTINGS.get(pool, || async {
        let mut rows = super::stored_values_in(pool, &KEYS).await?;
        for name in KEYS.iter() {
            rows.entry((*name).to_owned()).or_default();
        }
        rows.retain(|_, value| value.as_ref().is_none_or(|v| v.len() <= MAX_BYTES));
        Ok::<_, sqlx::Error>(rows)
    }).await?;
    let mut result = Values::new();
    for &name in names {
        let Some(value) = rows.get(name) else {
            return super::stored_values_in(pool, names).await;
        };
        result.insert(name.to_owned(), value.clone());
    }
    Ok(result)
}

pub async fn stored_value(pool: &PgPool, name: &str) -> Result<Option<String>, sqlx::Error> {
    Ok(stored_values(pool, &[name]).await?.remove(name).flatten())
}

#[cfg(test)]
#[path = "tests/store/mod.rs"]
mod tests;
