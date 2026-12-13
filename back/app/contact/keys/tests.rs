use chrono::{DateTime, Utc};
use serde_json::json;
use uuid::Uuid;

use crate::app::contact::{coordinates::Coordinates, directory::Identity};

use super::*;

/// A boundary double for possible-number validation only.
struct FixtureValidator;

impl PhoneValidator for FixtureValidator {
    fn possible_international_phone(
        &self,
        value: &str,
        region: Option<&str>,
    ) -> Result<String, KeyError> {
        match (value, region) {
            ("01 99 00 00 00 ext. 4", Some("FR")) | ("+33199000000;ext=4", None) => {
                Ok("+33199000000;ext=4".to_owned())
            }
            ("020 7946 0958", Some("GB")) | ("+442079460958", None) => {
                Ok("+442079460958".to_owned())
            }
            ("bad", _) => Err(KeyError::Invalid),
            _ => Err(KeyError::ValidatorUnavailable),
        }
    }
}

fn observation(kind: &str, value: &str, normalized: &str, platform: Option<&str>) -> Observation {
    serde_json::from_value(json!({
        "type": kind, "value": value, "normalized_value": normalized,
        "start": 14, "end": 14 + value.chars().count(), "platform": platform,
    }))
    .unwrap()
}

fn contact(coordinates: Coordinates, identities: &[(&str, &str, &str)]) -> Contact {
    Contact {
        memory_item_id: Uuid::nil(),
        owner_agent_id: 1,
        display_name: "Fixture".into(),
        memory_title: "Contact — Fixture".into(),
        identities: identities
            .iter()
            .map(|(kind, namespace, external_id)| Identity {
                id: Uuid::nil(),
                kind: (*kind).into(),
                namespace: (*namespace).into(),
                external_id: (*external_id).into(),
                display_name: String::new(),
                galaris_user_id: None,
            })
            .collect(),
        linked_memory_count: 0,
        created_at: DateTime::<Utc>::UNIX_EPOCH,
        updated_at: None,
        coordinates,
    }
}

#[test]
fn directory_keys_match_both_postal_scopes_with_python_unicode_and_punctuation_rules() {
    let coordinates = serde_json::from_value(json!({"postal_addresses": [{
        "street": "１２ ＲＵＥ de l’ŒUVRE", "postal_code": "75001", "city": "Paris..."
    }]}))
    .unwrap();
    let card = contact(coordinates, &[]);
    let expected = [
        (
            "12 rue de l’œuvre;\n 75001, PARIS...",
            "12 rue de l’œuvre 75001 paris",
        ),
        ("１２ rue de l’Œuvre.", "12 rue de l’œuvre"),
    ];
    let keys = contact_keys(&FixtureValidator, &card, None).unwrap();
    assert_eq!(keys.len(), 2);
    for (raw, normalized) in expected {
        let job = observation("postal_address", raw, raw, None);
        let key = job.key(&FixtureValidator).unwrap();
        assert_eq!(key.value, normalized);
        assert!(keys.contains(&key));
    }
    let other = observation(
        "postal_address",
        "75002",
        "12 rue de l’œuvre 75002 paris",
        None,
    );
    assert!(!keys.contains(&other.key(&FixtureValidator).unwrap()));
    assert_eq!(
        observation(
            "postal_address",
            "Österreich Maße .",
            "Österreich Maße .",
            None
        )
        .key(&FixtureValidator)
        .unwrap()
        .value,
        "österreich masse ",
    );
}

#[test]
fn directory_keys_keep_platform_and_kind_scopes_and_dont_drop_unqualified_coordinates() {
    let coordinates = serde_json::from_value(json!({"phone_numbers": [
        {"number":"01 99 00 00 00 ext. 4","country":"France"},
        {"number":"020 7946 0958","country":""}, {"number":"bad"},
    ]}))
    .unwrap();
    let card = contact(
        coordinates,
        &[
            ("messenger", "mail", "\u{1f} Équipe@EXAMPLE.ORG "),
            ("messenger", "mail", "invalid"),
            ("messenger", "telegram", "@@Straße"),
            ("messenger", "matrix", "@Fiction:example.org"),
            ("messenger", "signal", "442079460958"),
            ("galaris_user", "galaris", "not-an-external-address"),
        ],
    );
    // Signal's bare number keeps the fallback region after inserting +.
    assert_eq!(
        contact_keys(&FixtureValidator, &card, Some("GB")),
        Err(KeyError::ValidatorUnavailable)
    );
    let mut card = card;
    card.identities
        .retain(|identity| identity.namespace != "signal");
    let keys = contact_keys(&FixtureValidator, &card, Some("GB")).unwrap();
    assert_eq!(keys.len(), 5);
    for (kind, raw, normalized, platform) in [
        ("email", "Équipe@example.org", "équipe@example.org", None),
        (
            "instant_messaging",
            "@STRASSE",
            "@STRASSE",
            Some("telegram"),
        ),
        (
            "instant_messaging",
            "@Fiction:example.org",
            "@Fiction:example.org",
            Some("matrix"),
        ),
        ("phone", "01 99 00 00 00 ext. 4", "+33199000000;ext=4", None),
        ("phone", "020 7946 0958", "+442079460958", None),
    ] {
        assert!(
            keys.contains(
                &observation(kind, raw, normalized, platform)
                    .key(&FixtureValidator)
                    .unwrap()
            )
        );
    }
    for (kind, raw, platform) in [
        ("instant_messaging", "STRASSE", Some("matrix")),
        ("instant_messaging", "@fiction:example.org", Some("matrix")),
        ("instant_messaging", "442079460958", Some("signal")),
        (
            "instant_messaging",
            "not-an-external-address",
            Some("galaris"),
        ),
    ] {
        assert!(
            !keys.contains(
                &observation(kind, raw, raw, platform)
                    .key(&FixtureValidator)
                    .unwrap()
            )
        );
    }
    let signal = observation(
        "instant_messaging",
        "442079460958",
        "442079460958",
        Some("signal"),
    );
    assert_eq!(
        signal.key(&FixtureValidator).unwrap().value,
        "+442079460958"
    );
    let opaque = observation(
        "instant_messaging",
        " 442079460958",
        " 442079460958",
        Some("signal"),
    );
    assert_eq!(
        opaque.key(&FixtureValidator).unwrap().value,
        " 442079460958"
    );
    let mut malformed = observation("instant_messaging", "@Straße", "straße", Some("telegram"));
    malformed.end += 1;
    assert_eq!(malformed.key(&FixtureValidator), Err(KeyError::Invalid));
}
