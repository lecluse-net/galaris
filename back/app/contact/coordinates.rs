//! Private address-book coordinates. The JSON representation keeps explicit country
//! overrides and never infers a country from a city, language or timezone.

use std::{
    collections::{BTreeMap, HashSet},
    sync::LazyLock,
};

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
use crate::core::params;

pub(super) const LOCALIZATION: &str = "LOCALIZATION";

// Generated from Babel 2.18.0 / CLDR territory names for en, fr and zh with the
// application’s territory precedence and exclusions. See the adjoining license.
static ALIASES: LazyLock<BTreeMap<&str, &str>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("country-aliases.json")).expect("embedded country aliases")
});

pub(super) fn clean_space(value: &str) -> String {
    value
        .split(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn country_from_localization(localization: &str) -> &'static str {
    localization
        .rsplit([',', '，', ';', '；', '(', ')', '/', '\n'])
        .find_map(|part| {
            let letters: String = part
                .to_lowercase()
                .replace('ß', "ss")
                .nfkd()
                .filter(|&c| !is_combining_mark(c))
                .collect();
            ALIASES.get(clean_space(&letters).as_str()).copied()
        })
        .unwrap_or("")
}

pub(super) async fn default_country(db: &mut PgConnection) -> Result<&'static str, sqlx::Error> {
    let localization = params::stored_value_in(db, LOCALIZATION).await?;
    Ok(country_from_localization(
        localization.as_deref().unwrap_or(""),
    ))
}

pub(super) fn configured_country(values: &BTreeMap<String, Option<String>>) -> &'static str {
    country_from_localization(values.get(LOCALIZATION).and_then(Option::as_deref).unwrap_or(""))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Coordinates {
    pub(super) phone_numbers: Vec<PhoneNumber>,
    pub(super) postal_addresses: Vec<PostalAddress>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PhoneNumber {
    #[serde(default)]
    pub(super) label: String,
    pub(super) number: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_country"
    )]
    pub(super) country: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct PostalAddress {
    pub(super) label: String,
    pub(super) street: String,
    pub(super) postal_code: String,
    pub(super) city: String,
    pub(super) region: String,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_country"
    )]
    pub(super) country: Option<String>,
}

fn present_country<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    String::deserialize(input).map(Some)
}

fn normalize(value: &mut String) -> bool {
    *value = value.trim().to_owned();
    !value.contains('\0')
}

impl Coordinates {
    /// Only omitted countries depend on the setting. Explicit empty values
    /// and email-only cards stay independent of localization.
    pub(super) async fn normalize_input(&mut self, db: &mut PgConnection) -> Result<bool, sqlx::Error> {
        let country = if self.phone_numbers.iter().any(|entry| entry.country.is_none())
            || self.postal_addresses.iter().any(|entry| entry.country.is_none())
        {
            default_country(db).await?
        } else {
            ""
        };
        Ok(self.normalize(country))
    }

    /// Storage/response always includes every public field. Omission only affects
    /// whether a write applies the configured default.
    pub(super) fn normalize(&mut self, default_country: &str) -> bool {
        self.phone_numbers.iter_mut().all(|phone| {
            normalize(&mut phone.label)
                && normalize(&mut phone.number)
                && !phone.number.is_empty()
                && normalize(
                    phone
                        .country
                        .get_or_insert_with(|| default_country.to_owned()),
                )
        }) && self.postal_addresses.iter_mut().all(|address| {
                normalize(&mut address.label)
                    && normalize(&mut address.street)
                    && normalize(&mut address.postal_code)
                    && normalize(&mut address.city)
                    && normalize(&mut address.region)
                    && normalize(
                        address
                            .country
                            .get_or_insert_with(|| default_country.to_owned()),
                    )
                    && [
                        &address.street,
                        &address.postal_code,
                        &address.city,
                        &address.region,
                    ]
                    .iter()
                    .any(|field| !field.is_empty())
            })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.phone_numbers.is_empty() && self.postal_addresses.is_empty()
    }

    pub(super) fn merge(&mut self, other: Self) {
        distinct_append(&mut self.phone_numbers, other.phone_numbers);
        distinct_append(&mut self.postal_addresses, other.postal_addresses);
    }
}

fn distinct_append<T: Eq + std::hash::Hash + Clone>(items: &mut Vec<T>, other: Vec<T>) {
    let mut seen = HashSet::new();
    items.extend(other);
    items.retain(|entry| seen.insert(entry.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn country_requires_a_complete_component() {
        for (location, country) in [
            ("Lyon, France", "FR"),
            ("Tokyo（local） / Japon", "JP"),
            ("Montréal (Canada)", "CA"),
            ("SÃO PAULO， BRÉSIL", "BR"),
            ("上海，中国", "CN"),
            ("Lyon", ""),
            ("Europe/Paris", ""),
            ("Canada;US", "US"),
        ] {
            assert_eq!(country_from_localization(location), country);
        }
    }

    #[test]
    fn omitted_country_uses_default_and_explicit_empty_is_kept() {
        let mut coordinates: Coordinates = serde_json::from_value(serde_json::json!({
            "phone_numbers": [{"number":" 01 20 "}, {"number":"01 20", "country":""}],
            "postal_addresses": [{"city":" Lyon "}]
        }))
        .unwrap();
        assert!(coordinates.normalize("FR"));
        assert_eq!(coordinates.phone_numbers[0].number, "01 20");
        assert_eq!(coordinates.phone_numbers[0].country.as_deref(), Some("FR"));
        assert_eq!(coordinates.phone_numbers[1].country.as_deref(), Some(""));
        assert_eq!(
            coordinates.postal_addresses[0].country.as_deref(),
            Some("FR")
        );
        assert!(
            serde_json::from_str::<Coordinates>(
                r#"{"phone_numbers":[{"number":"123","country":null}]}"#
            )
            .is_err()
        );
        let invalid = serde_json::json!({"postal_addresses": [{"country":"US"}]});
        assert!(
            !serde_json::from_value::<Coordinates>(invalid)
                .unwrap()
                .normalize("US")
        );
        let before = coordinates.clone();
        coordinates.merge(before.clone());
        assert_eq!(coordinates, before);
        assert_eq!(coordinates.postal_addresses.len(), 1);
    }
}
