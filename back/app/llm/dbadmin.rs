//! SQLx-owned profile baseline and selected-profile reference.

use galaris_database::{Settings, query, query_scalar};
use galaris_dbadmin::{
    dataset_merge::{Counts, transactional},
    native_data::Catalogue,
};

const DEFAULT_DATASET: &str = "app.llm.default_profile";
const CURRENT_DATASET: &str = "app.llm.current_profile";
pub(super) const DEFAULT_LABEL: &str = "Défaut";
pub(super) const DEFAULT_CODE: &str = "defaut";
pub(super) const CURRENT_PARAM: &str = "llm_profile_id";

// The old parameter reader uses Python int(str): signed base ten, optional
// digit separators, and Unicode Decimal digits. These are decimal zeroes
// from Unicode 16.0 (the packaged Python 3.14 unicodedata); each runs for ten.
const DECIMAL_ZEROES: &[u32] = &[
    0x30, 0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66,
    0xbe6, 0xc66, 0xce6, 0xd66, 0xde6, 0xe50, 0xed0, 0xf20, 0x1040,
    0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90, 0x1b50, 0x1bb0,
    0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0,
    0xff10, 0x104a0, 0x10d30, 0x10d40, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0,
    0x11450, 0x114d0, 0x11650, 0x116c0, 0x116d0, 0x116da, 0x11730, 0x118e0, 0x11950,
    0x11bf0, 0x11c50, 0x11d50, 0x11da0, 0x11f50, 0x16130, 0x16a60, 0x16ac0, 0x16b50,
    0x16d70, 0x1ccf0, 0x1d7ce, 0x1d7d8, 0x1d7e2, 0x1d7ec, 0x1d7f6, 0x1e140, 0x1e2f0,
    0x1e4f0, 0x1e5f1, 0x1e950, 0x1fbf0,
];

pub(super) fn parse_profile_id(raw: &str) -> Option<i32> {
    let raw = raw.trim();
    if let Ok(value) = raw.parse() {
        return Some(value);
    }
    let mut digits = raw.chars().peekable();
    let negative = match digits.peek() {
        Some('-') => { digits.next(); true }
        Some('+') => { digits.next(); false }
        _ => false,
    };
    let mut id = 0_i32;
    let mut last_digit = false;
    for digit in digits {
        if digit == '_' && last_digit {
            last_digit = false;
            continue;
        }
        let code = u32::from(digit);
        let prefix = DECIMAL_ZEROES.partition_point(|zero| *zero <= code).checked_sub(1)?;
        let value = code - DECIMAL_ZEROES[prefix];
        if value > 9 {
            return None;
        }
        let value = value as i32;
        let next = id.checked_mul(10)?;
        id = if negative { next.checked_sub(value)? } else { next.checked_add(value)? };
        last_digit = true;
    }
    last_digit.then_some(id)
}

async fn default_profile(database: &Settings) -> Result<Counts, String> {
    transactional(database, async |tx| {
        let error = |stage, error| format!("{stage}: {}", database.diagnostic(&error));
        query("LOCK TABLE public.llm_profiles IN SHARE ROW EXCLUSIVE MODE").execute(&mut **tx).await
            .map_err(|cause| error("lock LLM profiles for DbAdmin baseline", cause))?;
        // Existing profiles are administrator-owned. An installation with any
        // profile, including a renamed baseline, must not receive another one.
        let inserted = query(
            "INSERT INTO public.llm_profiles (code, label, created_at, updated_at)
             SELECT $1, $2, pg_catalog.now(), pg_catalog.now()
             WHERE NOT EXISTS (SELECT 1 FROM public.llm_profiles)",
        ).bind(DEFAULT_CODE).bind(DEFAULT_LABEL).execute(&mut **tx).await
            .map_err(|cause| error("initialize the DbAdmin LLM profile", cause))?.rows_affected();
        Ok(Counts::from_writes(inserted, 0))
    }).await
}

async fn current_profile(database: &Settings) -> Result<Counts, String> {
    transactional(database, async |tx| {
        let error = |stage, error| format!("{stage}: {}", database.diagnostic(&error));
        // Lock in profile-before-parameter order, consistent with removing a
        // profile and applying its replacement. A stale selection must never
        // race a concurrent valid preference and overwrite it.
        query("LOCK TABLE public.llm_profiles IN SHARE MODE").execute(&mut **tx).await
            .map_err(|cause| error("lock LLM profiles for DbAdmin selection", cause))?;
        query("LOCK TABLE public.params IN SHARE ROW EXCLUSIVE MODE").execute(&mut **tx).await
            .map_err(|cause| error("lock parameter values for DbAdmin LLM selection", cause))?;
        let first = query_scalar::<_, i32>("SELECT id FROM public.llm_profiles ORDER BY id LIMIT 1")
            .fetch_optional(&mut **tx).await.map_err(|cause| error("read the DbAdmin LLM profile baseline", cause))?
            .ok_or("DbAdmin could not establish an LLM profile baseline")?;
        let observed = query_scalar::<_, Option<String>>("SELECT value FROM public.params WHERE name = $1")
            .bind(CURRENT_PARAM).fetch_optional(&mut **tx).await
            .map_err(|cause| error("read the DbAdmin current LLM profile", cause))?;
        let current = observed.as_ref().and_then(Option::as_deref);
        let selected = match current.and_then(parse_profile_id) {
            Some(id) if id != first => query_scalar::<_, i32>("SELECT id FROM public.llm_profiles WHERE id = $1")
                .bind(id).fetch_optional(&mut **tx).await
                .map_err(|cause| error("validate the DbAdmin current LLM profile", cause))?.unwrap_or(first),
            _ => first,
        }.to_string();
        if current == Some(selected.as_str()) {
            return Ok(Counts::default());
        }
        let (statement, receipt) = if observed.is_some() {
            ("UPDATE public.params SET value = $2 WHERE name = $1", Counts::from_writes(0, 1))
        } else {
            ("INSERT INTO public.params (name, value) VALUES ($1, $2)", Counts::from_writes(1, 0))
        };
        let changed = query(statement).bind(CURRENT_PARAM).bind(selected).execute(&mut **tx).await
            .map_err(|cause| error("record the DbAdmin current LLM profile", cause))?.rows_affected();
        if changed != 1 {
            return Err("The DbAdmin current LLM profile did not commit one parameter change".into());
        }
        Ok(receipt)
    }).await
}

pub fn register_data(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_dataset("app.llm", DEFAULT_DATASET, &["core.params.declarations"], true, default_profile)?;
    catalogue.register_dataset("app.llm", CURRENT_DATASET, &[DEFAULT_DATASET], true, current_profile)
}

#[cfg(test)]
mod tests {
    use super::parse_profile_id;

    #[test]
    fn keeps_legacy_decimal_spellings_without_accepting_other_numeric_characters() {
        for (raw, expected) in [
            (" +٩_６ ", Some(96)), (" +00_123 ", Some(123)), ("0", Some(0)),
            ("−12", None), ("0x12", None), ("²", None), ("1__2", None),
            ("-2_147_483_648", Some(i32::MIN)), ("+2_147_483_648", None),
            ("_1", None), ("1_", None), ("+", None), ("", None),
        ] {
            assert_eq!(parse_profile_id(raw), expected, "legacy id {raw:?}");
        }
    }
}
