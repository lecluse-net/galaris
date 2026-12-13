//! Repetitions share a source case. Each source contributes one mean.
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Serialize)]
pub(super) struct Estimate {
    pub(super) cases: usize,
    pub(super) observations: usize,
    pub(super) mean: Option<f64>,
    pub(super) lower: Option<f64>,
    pub(super) upper: Option<f64>,
    pub(super) confidence: f64,
    pub(super) method: &'static str,
    pub(super) resamples: usize,
    pub(super) sufficient: bool,
}

pub(super) type Cases<'a> = BTreeMap<&'a str, Vec<f64>>;

impl Estimate {
    pub(super) fn bounded(samples: Cases<'_>) -> Self {
        let cases = samples.len();
        let observations = samples.values().map(Vec::len).sum();
        let mean = (cases > 0).then(|| {
            samples
                .values()
                .map(|case| case.iter().sum::<f64>() / case.len() as f64)
                .sum::<f64>()
                / cases as f64
        });
        let interval = mean.filter(|_| cases >= 2).map(|mean| {
            let radius = 100.0 * (40.0_f64.ln() / (2.0 * cases as f64)).sqrt();
            ((mean - radius).max(0.0), (mean + radius).min(100.0))
        });
        Self {
            cases,
            observations,
            mean,
            lower: interval.map(|(lower, _)| lower),
            upper: interval.map(|(_, upper)| upper),
            confidence: 0.95,
            method: "case-cluster-hoeffding/v1",
            resamples: 0,
            sufficient: cases >= 20,
        }
    }
}

impl Estimate {
    pub(super) fn bootstrap(samples: Cases<'_>) -> Self {
        let means: Vec<_> = samples
            .values()
            .map(|case| case.iter().sum::<f64>() / case.len() as f64)
            .collect();
        Self::from_cluster_means(means, samples.values().map(Vec::len).sum())
    }

    pub(super) fn from_cluster_means(mut means: Vec<f64>, observations: usize) -> Self {
        means.sort_by(f64::total_cmp);
        let cases = means.len();
        let mut estimate = Self {
            cases,
            observations,
            mean: (cases > 0).then(|| means.iter().sum::<f64>() / cases as f64),
            lower: None,
            upper: None,
            confidence: 0.95,
            method: "case-cluster-percentile-bootstrap/v1",
            resamples: 2000,
            sufficient: cases >= 20,
        };
        if means.len() >= 2 {
            let mut rng = Sampler::seed_zero();
            let count = means.len() as f64;
            let mut draws = Vec::with_capacity(estimate.resamples);
            for _ in 0..estimate.resamples {
                let sum = (0..means.len())
                    .map(|_| means[(rng.unit() * count) as usize])
                    .sum::<f64>();
                draws.push(sum / count);
            }
            draws.sort_by(f64::total_cmp);
            estimate.lower = Some(draws[49]);
            estimate.upper = Some(draws[1949]);
        }
        estimate
    }
}

// Reproduce the historical Random(0).choices sequence for reconstructible
// reports. MT19937 with the single-word seed array [0], never used for secrets.
struct Sampler {
    words: [u32; 624],
    index: usize,
}
impl Sampler {
    fn seed_zero() -> Self {
        let mut words = [0u32; 624];
        words[0] = 19650218;
        for i in 1..624 {
            let prev = words[i - 1];
            words[i] = 1812433253u32
                .wrapping_mul(prev ^ (prev >> 30))
                .wrapping_add(i as u32);
        }
        let mut i = 1;
        for (rounds, multiplier) in [(624, 1664525u32), (623, 1566083941u32)] {
            for _ in 0..rounds {
                let prev = words[i - 1];
                words[i] ^= multiplier.wrapping_mul(prev ^ (prev >> 30));
                if rounds == 623 {
                    words[i] = words[i].wrapping_sub(i as u32);
                }
                i += 1;
                if i == 624 {
                    words[0] = words[623];
                    i = 1;
                }
            }
        }
        words[0] = 1 << 31;
        Self { words, index: 0 }
    }

    fn word(&mut self) -> u32 {
        let i = self.index;
        let joined = (self.words[i] & 0x80000000) | (self.words[(i + 1) % 624] & 0x7fffffff);
        let mut x = self.words[(i + 397) % 624] ^ (joined >> 1);
        if joined & 1 != 0 {
            x ^= 0x9908b0df
        }
        self.words[i] = x;
        self.index = (i + 1) % 624;
        x ^= x >> 11;
        x ^= (x << 7) & 0x9d2c5680;
        x ^= (x << 15) & 0xefc60000;
        x ^ (x >> 18)
    }

    fn unit(&mut self) -> f64 {
        let high = (self.word() >> 5) as u64;
        let low = (self.word() >> 6) as u64;
        ((high << 26) | low) as f64 / (1u64 << 53) as f64
    }
}

#[cfg(test)]
mod tests {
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
}
