use super::super::{SAMPLE_SECONDS, Sample, Usage};
use std::collections::VecDeque;

#[derive(Default)]
pub(in crate::team::monitor) struct Metrics {
    pub start: Option<u64>,
    pub last: Option<u64>,
    pub work_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub running: bool,
    pub total: Option<Usage>,
    pub turn: Option<Usage>,
    pub tools: Option<u64>,
    pub exit: Option<i32>,
    pub repeated_at: Vec<u64>,
    pub samples: Vec<Sample>,
    pub prior_deltas: Vec<(u64, Option<u64>)>,
    pub journal: VecDeque<(u64, String)>,
    pub reports: VecDeque<(u64, u64)>,
}

impl Metrics {
    // Use the last 12 occupied OR empty five-second buckets. A tool-only
    // sample copies report_ms and must not manufacture a token observation.
    pub fn delta(&self, now: u64) -> Option<u64> {
        let end = if self.running { now } else { self.last? };
        if self.samples.is_empty() && self.prior_deltas.is_empty() {
            return self
                .reports
                .iter()
                .filter(|(ts, _)| end.checked_sub(*ts).is_some_and(|age| age < 60))
                .map(|(_, n)| *n)
                .reduce(u64::saturating_add);
        }
        let mut delta = None;
        let reports = super::super::sample_deltas(self.samples.iter().copied());
        for (bucket, n) in self.prior_deltas.iter().copied().chain(reports) {
            if (end / SAMPLE_SECONDS)
                .checked_sub(bucket)
                .is_some_and(|age| age < 12)
            {
                delta = Some(delta.unwrap_or(0u64).saturating_add(n?));
            }
        }
        delta
    }
}

#[test]
fn report_delta_uses_baseline_and_does_not_count_refreshes_or_revisions() {
    let sample = |bucket, total, report_ms| Sample {
        bucket,
        total,
        report_ms,
        ..Default::default()
    };
    let mut m = Metrics {
        running: true,
        samples: vec![sample(1, 80, 2), sample(10, 80, 2), sample(14, 150, 4)],
        ..Default::default()
    };
    assert_eq!(m.delta(70), Some(70));
    assert_eq!(m.delta(70), Some(70));
    assert_eq!(m.delta(150), None);
    m.samples.push(sample(15, 100, 6));
    assert_eq!(m.delta(75), None);
}
