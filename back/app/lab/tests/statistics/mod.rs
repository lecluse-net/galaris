use super::*;
#[test]
fn historical_cluster_intervals_weight_cases_equally() {
    let mut sampler = Sampler::seed_zero();
    assert_eq!(sampler.unit(), 0.8444218515250481);
    assert_eq!(sampler.unit(), 0.7579544029403025);
    let estimate =
        Estimate::bootstrap(BTreeMap::from([("a", vec![0.; 100]), ("b", vec![100.])]));
    assert_eq!(estimate.mean, Some(50.));
    assert_eq!((estimate.cases, estimate.observations), (2, 101));
    assert_eq!((estimate.lower, estimate.upper), (Some(0.), Some(100.)));
    assert_eq!(
        Estimate::bootstrap(BTreeMap::from([("a", vec![42.; 100])])).lower,
        None
    );
}
