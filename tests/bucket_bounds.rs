//! Properties of the bucket bounds of every `LogScale` width.
//!
//! CI also runs these tests on wasm32-wasip1, where `usize` is 32 bits wide.

use base2histogram::LogScale;
use proptest::arbitrary::any;
use proptest::prop_assert;
use proptest::prop_assert_eq;
use proptest::prop_oneof;
use proptest::proptest;
use proptest::strategy::Just;
use proptest::strategy::Strategy;

const WIDTHS: std::ops::RangeInclusive<usize> = 1..=16;

/// Values near the bucket bounds: around each power of two, small values that the cache serves,
/// `u64::MAX`, and any value.
fn value_strategy() -> impl Strategy<Value = u64> {
    prop_oneof![
        (0u32..64, -2i64..=2).prop_map(|(bit, offset)| (1u64 << bit).saturating_add_signed(offset)),
        0u64..=4100,
        Just(u64::MAX),
        any::<u64>(),
    ]
}

/// Every bucket starts above the one before it, and its lower bound maps back to it.
#[test]
fn test_bucket_lower_bounds_increase_and_map_back() {
    for width in WIDTHS {
        let scale = LogScale::get(width);
        let mut previous = None;
        for index in 0..scale.num_buckets() {
            let left = scale.bucket_span(index).left();
            assert!(
                previous < Some(left),
                "width {width}: bucket {index} starts at {left}, not above {previous:?}"
            );
            assert_eq!(index, scale.calculate_bucket(left), "width {width}: lower bound {left}");
            previous = Some(left);
        }
    }
}

proptest! {
    /// The bucket that `calculate_bucket()` picks for a value holds it; the last bucket ends at
    /// `u64::MAX`, inclusive.
    #[test]
    fn prop_bucket_holds_its_value(value in value_strategy()) {
        for width in WIDTHS {
            let scale = LogScale::get(width);
            let index = scale.calculate_bucket(value);
            prop_assert_eq!(index, scale.calculate_bucket_uncached(value), "width {}", width);

            let span = scale.bucket_span(index);
            let below_right = value < span.right() || span.is_last();
            prop_assert!(
                span.left() <= value && below_right,
                "width {}: value {} in bucket {} [{}, {})",
                width, value, index, span.left(), span.right()
            );
        }
    }

    /// A greater value never maps to a lower bucket.
    #[test]
    fn prop_calculate_bucket_never_decreases(a in value_strategy(), b in value_strategy()) {
        let (low, high) = (a.min(b), a.max(b));
        for width in WIDTHS {
            let scale = LogScale::get(width);
            prop_assert!(scale.calculate_bucket(low) <= scale.calculate_bucket(high), "width {}: {} and {}", width, low, high);
        }
    }
}
