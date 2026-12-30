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
