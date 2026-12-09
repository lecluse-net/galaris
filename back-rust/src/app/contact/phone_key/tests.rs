use serde::Deserialize;

use super::normalize;

#[derive(Deserialize)]
struct Oracle {
    version: String,
    regions: usize,
    cases: Vec<(String, Option<String>, Option<String>)>,
}

#[test]
fn phone_comparison_matches_the_pinned_python_numbering_plans() {
    let oracle: Oracle = serde_json::from_str(include_str!("python-reference.json")).unwrap();
    let cases = oracle.cases.len();
    assert_eq!(oracle.version, "9.0.42");
    let regions = oracle
        .cases
        .iter()
        .filter_map(|row| row.1.as_deref())
        .filter(|region| super::DATA.regions.contains_key(*region))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(regions.len(), oracle.regions);
    let mut differences = Vec::new();
    for (input, region, expected) in &oracle.cases {
        let actual = normalize(input, region.as_deref());
        if actual != *expected {
            differences.push((input, region, expected, actual));
        }
    }
    assert!(
        differences.is_empty(),
        "{} of {cases} differences: {:?}",
        differences.len(),
        &differences[..differences.len().min(20)]
    );
    eprintln!(
        "{cases} values matched phonenumberslite {} across {} regions",
        oracle.version,
        regions.len()
    );
}

#[test]
fn extension_and_dialing_region_are_part_of_the_comparison_key() {
    let mainland = normalize("01 99 00 00 00 x004", Some("FR"));
    assert_eq!(normalize("+33199000000;ext=004", None), mainland);
    assert_ne!(normalize("+33199000000;ext=4", None), mainland);
    assert_ne!(normalize("+33199000000", None), mainland);
    assert_eq!(normalize("01 99 00 00 00 x004", None), None);
}
