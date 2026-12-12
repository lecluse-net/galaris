//! Repetitions share one source case. Resample whole clusters with equal weight.
use serde_json::{Value, json};
pub(super) fn bootstrap(samples: Value) -> Value {
    let mut means = Vec::new();
    let mut observations = 0;
    for pair in samples.as_array().into_iter().flatten() {
        if let (Some(mean), Some(count)) = (pair[0].as_f64(), pair[1].as_u64()) {
            means.push(mean);
            observations += count;
        }
    }
    json!(crate::app::lab::statistics::Estimate::from_cluster_means(
        means,
        observations as usize
    ))
}
