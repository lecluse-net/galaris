use super::*;
#[test]
fn benchmark_analysis_requires_every_case_without_truncating_the_report() {
    let result = json!({"summary":"Summary","conclusion":"Conclusion","case_analyses":[{"case_name":"Case","assessment":"Complete"}]});
    assert!(validate(result.clone(), 1).is_ok());
    assert!(validate(result, 2).is_err());
    let evidence = "é水📚".repeat(4_001);
    let case = json!({"case_name":"Case","assessment":"Complete"});
    let report =
        json!({"summary":evidence,"conclusion":"Conclusion","case_analyses":vec![case;501]});
    assert_eq!(validate(report, 501).unwrap()["summary"], evidence);
}
