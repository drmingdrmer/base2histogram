//! A model of the sliding window: a queue of periods, each with the bucket counts of its own
//! samples. After every operation, the histogram's buckets hold the sum of the periods that the
//! model keeps.

use std::collections::VecDeque;

use base2histogram::Histogram;
use base2histogram::LogScale;
use proptest::arbitrary::any;
use proptest::collection::vec;
use proptest::prop_assert;
use proptest::prop_assert_eq;
use proptest::prop_oneof;
use proptest::proptest;
use proptest::strategy::Just;
use proptest::strategy::Strategy;
use proptest::test_runner::TestCaseError;

/// The widest scale the property uses: width 4 has 496 buckets, which keeps a debug run of 256
/// cases under a second.
const MAX_WIDTH: usize = 4;

/// One period of the window.
#[derive(Debug, Clone)]
struct Period {
    data: Option<u32>,
    /// Bucket counts of this period's samples, at the model's width.
    buckets: Vec<u64>,
}

impl Period {
    fn empty(width: usize, data: Option<u32>) -> Self {
        Self {
            data,
            buckets: vec![0; LogScale::get(width).num_buckets()],
        }
    }
}

/// The periods of a window, oldest first; the last one is the current period.
#[derive(Debug, Clone)]
struct Model {
    width: usize,
    slot_limit: usize,
    periods: VecDeque<Period>,
}

impl Model {
    fn new(width: usize, slot_limit: usize) -> Self {
        Self {
            width,
            slot_limit: slot_limit.max(1),
            periods: VecDeque::from([Period::empty(width, None)]),
        }
    }

    fn current(&mut self) -> &mut Period {
        self.periods.back_mut().expect("a window always has a current period")
    }

    fn record_n(&mut self, value: u64, count: u64) {
        let index = LogScale::get(self.width).calculate_bucket(value);
        self.current().buckets[index] += count;
    }

    /// A single-slot window replaces its only period and returns `None`. A wider window drops its
    /// oldest period once it is full, and returns that period's data.
    fn advance(&mut self, data: u32) -> Option<u32> {
        let next = Period::empty(self.width, Some(data));
        if self.slot_limit == 1 {
            self.periods = VecDeque::from([next]);
            return None;
        }

        self.periods.push_back(next);
        if self.periods.len() > self.slot_limit {
            self.periods.pop_front().and_then(|period| period.data)
        } else {
            None
        }
    }

    fn set_current_data(&mut self, data: u32) -> Option<u32> {
        self.current().data.replace(data)
    }

    fn clear(&mut self) {
        self.periods = VecDeque::from([Period::empty(self.width, None)]);
    }

    /// Re-bins each period on its own.
    fn rescale(&mut self, width: usize) {
        for period in &mut self.periods {
            period.buckets = rebin(self.width, &period.buckets, width);
        }
        self.width = width;
    }

    /// Pairs the periods from the newest, the current ones included, and puts the older periods
    /// that only `other` has in front.
    fn merge(&mut self, other: &Model) {
        let mut other = other.clone();
        if other.width != self.width {
            other.rescale(self.width);
        }

        let paired = self.periods.len().min(other.periods.len());
        for i in 1..=paired {
            let mine = self.periods.len() - i;
            let theirs = other.periods.len() - i;
            for (sum, count) in self.periods[mine].buckets.iter_mut().zip(&other.periods[theirs].buckets) {
                *sum += count;
            }
        }

        let extra = other.periods.len() - paired;
        for period in other.periods.iter().take(extra).rev() {
            self.periods.push_front(period.clone());
        }
        self.slot_limit = self.slot_limit.max(other.slot_limit);
    }

    fn aggregate(&self) -> Vec<u64> {
        let mut sum = vec![0; LogScale::get(self.width).num_buckets()];
        for period in &self.periods {
            for (total, count) in sum.iter_mut().zip(&period.buckets) {
                *total += count;
            }
        }
        sum
    }
}

/// Re-bins one period by rescaling a single-slot histogram that holds only that period's samples.
fn rebin(from: usize, buckets: &[u64], to: usize) -> Vec<u64> {
    let scale = LogScale::get(from);
    let mut hist = Histogram::<()>::with_log_scale(from, 1);
    for (index, &count) in buckets.iter().enumerate().filter(|(_, count)| **count > 0) {
        hist.record_n(scale.bucket_span(index).left(), count);
    }
    hist.rescale(to).bucket_data().map(|bucket| bucket.count()).collect()
}

/// The non-empty buckets as `(index, count)`, which keeps failure messages short.
fn non_empty(counts: &[u64]) -> Vec<(usize, u64)> {
    counts.iter().copied().enumerate().filter(|(_, count)| *count > 0).collect()
}

fn check(hist: &Histogram<u32>, model: &Model) -> Result<(), TestCaseError> {
    prop_assert_eq!(hist.width(), model.width);
    prop_assert_eq!(hist.slot_limit(), model.slot_limit);
    prop_assert_eq!(hist.active_slot_count(), model.periods.len());
    let current_data = model.periods.back().and_then(|period| period.data.as_ref());
    prop_assert_eq!(hist.current_data(), current_data);

    let expected = model.aggregate();
    let actual: Vec<u64> = hist.bucket_data().map(|bucket| bucket.count()).collect();
    prop_assert_eq!(hist.total(), expected.iter().sum::<u64>());
    prop_assert!(
        actual == expected,
        "non-empty buckets: {:?}, expected {:?}",
        non_empty(&actual),
        non_empty(&expected)
    );
    Ok(())
}

#[derive(Debug, Clone)]
enum Op {
    Record(u64),
    RecordN(u64, u64),
    Advance(u32),
    SetCurrentData(u32),
    Clear,
    Rescale(usize),
    /// Merges a histogram that these operations build from empty.
    Merge {
        width: usize,
        slot_limit: usize,
        ops: Vec<Op>,
    },
}

fn apply(hist: &mut Histogram<u32>, model: &mut Model, op: &Op) -> Result<(), TestCaseError> {
    match op {
        Op::Record(value) => {
            hist.record(*value);
            model.record_n(*value, 1);
        }
        Op::RecordN(value, count) => {
            hist.record_n(*value, *count);
            model.record_n(*value, *count);
        }
        Op::Advance(data) => {
            prop_assert_eq!(hist.advance(*data), model.advance(*data));
        }
        Op::SetCurrentData(data) => {
            prop_assert_eq!(hist.set_current_data(*data), model.set_current_data(*data));
        }
        Op::Clear => {
            hist.clear();
            model.clear();
        }
        Op::Rescale(width) => {
            *hist = hist.rescale(*width);
            model.rescale(*width);
        }
        Op::Merge { width, slot_limit, ops } => {
            let (other, other_model) = build(*width, *slot_limit, ops)?;
            hist.merge(&other);
            model.merge(&other_model);
        }
    }
    Ok(())
}

/// Applies `ops` to an empty histogram and model, and checks them after each one.
fn build(width: usize, slot_limit: usize, ops: &[Op]) -> Result<(Histogram<u32>, Model), TestCaseError> {
    let mut hist = Histogram::with_log_scale(width, slot_limit);
    let mut model = Model::new(width, slot_limit);
    check(&hist, &model)?;
    for op in ops {
        apply(&mut hist, &mut model, op)?;
        check(&hist, &model)?;
    }
    Ok((hist, model))
}

/// Mostly small values, so that periods often fill the same or adjacent buckets, plus powers of two
/// and any `u64`.
fn value_strategy() -> impl Strategy<Value = u64> {
    prop_oneof![
        4 => 0u64..=64,
        4 => 0u64..=4096,
        1 => (0u32..64).prop_map(|bit| 1u64 << bit),
        1 => any::<u64>(),
    ]
}

/// The operations that a merged histogram is built from.
fn period_op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => value_strategy().prop_map(Op::Record),
        3 => (value_strategy(), 0u64..=1000).prop_map(|(value, count)| Op::RecordN(value, count)),
        3 => any::<u32>().prop_map(Op::Advance),
        1 => any::<u32>().prop_map(Op::SetCurrentData),
    ]
}

fn op_strategy() -> impl Strategy<Value = Op> {
    let merge = (1..=MAX_WIDTH, 0usize..=4, vec(period_op_strategy(), 0..12))
        .prop_map(|(width, slot_limit, ops)| Op::Merge { width, slot_limit, ops });

    prop_oneof![
        10 => period_op_strategy(),
        1 => Just(Op::Clear),
        2 => (1..=MAX_WIDTH).prop_map(Op::Rescale),
        2 => merge,
    ]
}

proptest! {
    /// The histogram matches the model after every operation. At the end, `slot_limit` more
    /// advances evict every period, which compares each stored slot on its way out.
    #[test]
    fn prop_window_matches_model(
        width in 1..=MAX_WIDTH,
        slot_limit in 0usize..=5,
        ops in vec(op_strategy(), 0..40),
    ) {
        let (mut hist, mut model) = build(width, slot_limit, &ops)?;

        for data in (0u32..).take(model.slot_limit) {
            prop_assert_eq!(hist.advance(data), model.advance(data));
            check(&hist, &model)?;
        }
        prop_assert_eq!(hist.total(), 0);
    }
}
