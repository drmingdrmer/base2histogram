//! Properties of `percentile()`, `percentiles()` and `percentile_stats()`, checked against the
//! exact samples that a histogram keeps.
//!
//! Totals stay below 2^53, which `f64` holds exactly. Above it, the rank `⌈total·p⌉` can round past
//! the total.

use std::collections::VecDeque;

use base2histogram::Histogram;
use base2histogram::LogScale;
use proptest::arbitrary::any;
use proptest::collection::vec;
use proptest::prop_assert;
use proptest::prop_assert_eq;
use proptest::prop_oneof;
use proptest::proptest;
use proptest::sample::select;
use proptest::strategy::Just;
use proptest::strategy::Strategy;

/// The widest scale the properties use: width 8 has 7,424 buckets.
const MAX_WIDTH: usize = 8;

/// The points that `percentile_stats()` reports.
const STATS_POINTS: [f64; 8] = [0.001, 0.01, 0.05, 0.10, 0.50, 0.90, 0.99, 0.999];

#[derive(Debug, Clone)]
enum Op {
    RecordN(u64, u64),
    Advance,
}

fn build(width: usize, slot_limit: usize, ops: &[Op]) -> Histogram<()> {
    let mut hist = Histogram::with_log_scale(width, slot_limit);
    for op in ops {
        match *op {
            Op::RecordN(value, 1) => hist.record(value),
            Op::RecordN(value, count) => hist.record_n(value, count),
            Op::Advance => {
                hist.advance(());
            }
        }
    }
    hist
}

/// The samples, as sorted `(value, count)`, of the periods that a histogram with `slot_limit`
/// keeps after `ops`.
fn kept_samples(slot_limit: usize, ops: &[Op]) -> Vec<(u64, u64)> {
    let mut periods = VecDeque::from([vec![]]);
    for op in ops {
        match *op {
            Op::RecordN(value, count) => periods.back_mut().expect("a current period").push((value, count)),
            Op::Advance => {
                periods.push_back(vec![]);
                if periods.len() > slot_limit.max(1) {
                    periods.pop_front();
                }
            }
        }
    }

    let mut samples: Vec<(u64, u64)> = periods.into_iter().flatten().filter(|(_, count)| *count > 0).collect();
    samples.sort_unstable();
    samples
}

/// The value of the sample at 1-based `rank`.
fn value_at_rank(samples: &[(u64, u64)], rank: u64) -> u64 {
    let mut seen = 0;
    for &(value, count) in samples {
        seen += count;
        if seen >= rank {
            return value;
        }
    }
    panic!("rank {rank} is above the total {seen}");
}

/// Mostly small values, so that samples share buckets, plus powers of two and any `u64`.
fn value_strategy() -> impl Strategy<Value = u64> {
    prop_oneof![
        3 => 0u64..=64,
        3 => 0u64..=100_000,
        1 => (0u32..64).prop_map(|bit| 1u64 << bit),
        1 => any::<u64>(),
    ]
}

/// Mostly a few samples at a time, sometimes up to 2^40, so that 64 operations stay below 2^53.
fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => (value_strategy(), 0u64..=3).prop_map(|(value, count)| Op::RecordN(value, count)),
        2 => (value_strategy(), 0u64..=1 << 40).prop_map(|(value, count)| Op::RecordN(value, count)),
        1 => Just(Op::Advance),
    ]
}

/// Probabilities in `[0, 1]`, often an end or a point that `percentile_stats()` reports.
fn probability_strategy() -> impl Strategy<Value = f64> {
    prop_oneof![
        1 => select(vec![0.0, 0.001, 0.01, 0.5, 0.99, 0.999, 1.0]),
        3 => 0.0..=1.0f64,
    ]
}

proptest! {
    /// `percentile(p)` lies in the bucket of the exact sample at rank `max(1, ⌈p·n⌉)`, bounds
    /// included: the interpolation can return the bucket's upper bound, where the next bucket
    /// starts. A greater `p` never gives a lower value, and an empty histogram gives 0.
    #[test]
    fn prop_percentile_lies_in_the_bucket_of_its_rank(
        width in 1..=MAX_WIDTH,
        slot_limit in 0usize..=4,
        ops in vec(op_strategy(), 0..64),
        mut ps in vec(probability_strategy(), 1..16),
    ) {
        let hist = build(width, slot_limit, &ops);
        let samples = kept_samples(slot_limit, &ops);
        let total: u64 = samples.iter().map(|(_, count)| count).sum();
        prop_assert_eq!(hist.total(), total);

        ps.sort_by(f64::total_cmp);
        let scale = LogScale::get(width);
        let mut previous = 0;
        for p in ps {
            let got = hist.percentile(p);
            if total == 0 {
                prop_assert_eq!(got, 0, "p {}", p);
                continue;
            }

            let rank = (total as f64 * p).ceil().max(1.0) as u64;
            let exact = value_at_rank(&samples, rank);
            let span = scale.bucket_span(scale.calculate_bucket(exact));
            prop_assert!(
                span.left() <= got && got <= span.right(),
                "p {}: rank {} holds {} of bucket [{}, {}], got {}",
                p, rank, exact, span.left(), span.right(), got
            );
            prop_assert!(previous <= got, "p {}: got {} after {}", p, got, previous);
            previous = got;
        }
    }

    /// `percentiles()` scans the buckets once, and `percentile()` finds each rank through the
    /// region sums. Both give the same values, and so does `percentile_stats()`.
    #[test]
    fn prop_percentiles_and_stats_match_percentile(
        width in 1..=MAX_WIDTH,
        slot_limit in 0usize..=4,
        ops in vec(op_strategy(), 0..64),
        mut ps in vec(probability_strategy(), 1..16),
    ) {
        let hist = build(width, slot_limit, &ops);

        ps.sort_by(f64::total_cmp);
        let one_by_one: Vec<u64> = ps.iter().map(|&p| hist.percentile(p)).collect();
        prop_assert_eq!(hist.percentiles(&ps).collect::<Vec<_>>(), one_by_one);

        let stats = hist.percentile_stats();
        prop_assert_eq!(stats.samples, hist.total());
        prop_assert_eq!(
            [stats.p0_1, stats.p1, stats.p5, stats.p10, stats.p50, stats.p90, stats.p99, stats.p99_9],
            STATS_POINTS.map(|p| hist.percentile(p))
        );
    }
}
