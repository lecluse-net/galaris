//! Comparable, typed coordinate keys used by Contact discovery and forgetting.
//! An unavailable phone validator is not an invalid coordinate to ignore.

use std::{collections::BTreeSet, sync::LazyLock};

use caseless::Caseless;
use regex::Regex;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use super::{
    coordinates::{clean_space, country_from_localization},
    directory::Card,
    mail_key,
};

static MESSAGING_PHONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A\+?\d[\d ().\-]*\d\z").expect("valid messaging number pattern")
});

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Email,
    InstantMessaging,
    Phone,
    PostalAddress,
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Key {
    pub(super) kind: Kind,
    pub(super) platform: String,
    pub(super) value: String,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum KeyError {
    Invalid,
    #[cfg(test)]
    ValidatorUnavailable,
}

/// Providers implement the public validation rules. A phone
/// result includes any extension, since E.164 itself does not carry one.
pub(super) trait PhoneValidator {
    fn possible_international_phone(
        &self,
        value: &str,
        region: Option<&str>,
    ) -> Result<String, KeyError>;
}

fn canonical_value(
    validator: &impl PhoneValidator,
    kind: Kind,
    value: &str,
    country: Option<&str>,
    platform: &str,
) -> Result<String, KeyError> {
    match kind {
        Kind::Email => mail_key::coordinate(value).ok_or(KeyError::Invalid),
        Kind::Phone => validator.possible_international_phone(value, country),
        Kind::PostalAddress => {
            let folded: String = value
                .nfkc()
                .default_case_fold()
                .map(|c| {
                    if matches!(c, ',' | ';' | '\n') {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
            Ok(clean_space(&folded).trim_end_matches('.').to_owned())
        }
        Kind::InstantMessaging if platform == "telegram" => Ok(value
            .trim_start_matches('@')
            .chars()
            .default_case_fold()
            .collect()),
        Kind::InstantMessaging
            if matches!(platform, "whatsapp" | "signal") && MESSAGING_PHONE.is_match(value) =>
        {
            if value.starts_with(['+', '0']) {
                validator.possible_international_phone(value, country)
            } else {
                validator.possible_international_phone(&format!("+{value}"), country)
            }
        }
        Kind::InstantMessaging => Ok(value.to_owned()),
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Observation {
    #[serde(rename = "type")]
    pub(super) kind: Kind,
    pub(super) value: String,
    pub(super) normalized_value: String,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) country: Option<String>,
    pub(super) platform: Option<String>,
}

impl Observation {
    pub(super) fn key(&self, validator: &impl PhoneValidator) -> Result<Key, KeyError> {
        if self.value.is_empty()
            || self.normalized_value.is_empty()
            || self.end.checked_sub(self.start) != Some(self.value.chars().count())
        {
            return Err(KeyError::Invalid);
        }
        let platform = self.platform.as_deref().unwrap_or_default();
        Ok(Key {
            value: canonical_value(
                validator,
                self.kind,
                &self.normalized_value,
                self.country.as_deref(),
                platform,
            )?,
            kind: self.kind,
            platform: platform.to_owned(),
        })
    }
}

/// Both the full entered postal address and its literal street block match.
/// Invalid individual legacy coordinates are ignored as in the Python reader.
/// An unqualified validator or malformed observation must stop the caller's
/// transaction, not allow old observations to recreate a forgotten contact.
pub(super) fn contact_keys(
    validator: &impl PhoneValidator,
    contact: &Card,
    default_region: Option<&str>,
) -> Result<BTreeSet<Key>, KeyError> {
    let mut keys = BTreeSet::new();
    let mut add = |kind, platform: &str, value: &str, country: Option<&str>| match canonical_value(
        validator, kind, value, country, platform,
    ) {
        Ok(value) => {
            keys.insert(Key {
                kind,
                platform: platform.to_owned(),
                value,
            });
            Ok(())
        }
        Err(KeyError::Invalid) => Ok(()),
        #[cfg(test)]
        Err(error) => Err(error),
    };
    for identity in &contact.identities {
        if identity.kind != "messenger" {
            continue;
        }
        let (kind, platform) = if identity.namespace == "mail" {
            (Kind::Email, "")
        } else {
            (Kind::InstantMessaging, identity.namespace.as_str())
        };
        add(kind, platform, &identity.external_id, default_region)?;
    }
    for phone in &contact.coordinates.phone_numbers {
        let region = country_from_localization(phone.country.as_deref().unwrap_or_default());
        let country = if region.is_empty() {
            default_region
        } else {
            Some(region)
        };
        add(Kind::Phone, "", &phone.number, country)?;
    }
    for address in &contact.coordinates.postal_addresses {
        let full = [
            &address.street,
            &address.postal_code,
            &address.city,
            &address.region,
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
        for value in [full.as_str(), address.street.as_str()] {
            if !value.is_empty() {
                add(Kind::PostalAddress, "", value, None)?;
            }
        }
    }
    Ok(keys)
}

#[cfg(test)]
#[path = "tests/keys/mod.rs"]
mod tests;
