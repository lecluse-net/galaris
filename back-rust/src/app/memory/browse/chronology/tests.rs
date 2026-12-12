use super::*;

fn period(query: &str) -> Period {
    parse_on(query, NaiveDate::from_ymd_opt(2027, 1, 4).unwrap()).unwrap()
}

fn source(title: &str, body: &str) -> Row {
    Row {
        snapshot: Value::Null,
        title: title.into(),
        excerpt: body.into(),
        anchor: None,
        can_date_event: true,
        needs_provider: false,
    }
}

#[test]
fn distinguishes_source_date_coverage_and_year_mentions() {
    let report = source("Bilan 2021 — publié le 15 février 2022", "");
    assert_eq!(
        period("sur 2021").rank_date(&report),
        NaiveDate::from_ymd_opt(2021, 1, 1)
    );
    assert!(period("written in 2021").rank_date(&report).is_none());
    assert_eq!(
        period("rédigés en 2022").rank_date(&report),
        NaiveDate::from_ymd_opt(2022, 2, 15)
    );
    let year = period("from 2021");
    assert!(year.rank_date(&source("Inventaire 2021", "")).is_some());
    for invalid in [
        "2021-02-29",
        "FCT-2021",
        "Budget 2021-2022",
        "Écrit le 15/01/2021, publié le 18/01/2021",
    ] {
        assert!(year.rank_date(&source(invalid, "")).is_none(), "{invalid}");
    }
}

#[test]
fn relative_dates_use_complete_local_periods_and_unambiguous_event_evidence() {
    let previous = period("le truc de la semaine dernière");
    assert_eq!(previous.start, NaiveDate::from_ymd_opt(2026, 12, 28));
    assert_eq!(previous.end, NaiveDate::from_ymd_opt(2027, 1, 4).unwrap());
    assert_eq!(previous.lookup, "");
    assert_eq!(period("last month").start, NaiveDate::from_ymd_opt(2026, 12, 1));
    for body in [
        "On January 3, 2027, a record.",
        "Le 1 janvier 2027, une donnée.",
        "Le 2026-12-29, réunion.",
    ] {
        let row = source("Journal", body);
        assert!(previous.rank_date(&row).is_some(), "{body}");
        assert!(period("written last week").rank_date(&row).is_none());
    }
    for body in [
        "On 2027-01-04, a record.",
        "On 2027-01-02, dated 2026",
        "Le 2026-12-32, réunion.",
    ] {
        assert!(previous.rank_date(&source("Journal", body)).is_none());
    }
}

#[test]
fn preserves_ordinary_search_and_distinguishes_latest_from_recent() {
    let today = NaiveDate::from_ymd_opt(2027, 1, 4).unwrap();
    for query in [
        "dernier rapport",
        "récemment indexé",
        "latest OR previous",
        "last week in 2021",
        "\"latest\"",
    ] {
        assert!(parse_on(query, today).is_none(), "{query}");
    }
    assert_eq!(period("mon dernier rapport").lookup, "rapport");
    assert_eq!(period("latest report").start, None);
    assert_eq!(
        period("rapport récent").start,
        NaiveDate::from_ymd_opt(2026, 12, 6)
    );
    assert_eq!(
        period("Nola Prisme last week").participants.as_deref(),
        Some("(nola <-> prisme)")
    );
}
