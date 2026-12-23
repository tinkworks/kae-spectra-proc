//! Counts the kernel reports, turned into time. Pure, so tested on every platform.
#![deny(clippy::arithmetic_side_effects)]

use std::time::Duration;

const NANOS_PER_SEC: u128 = 1_000_000_000;

/// `ticks` Mach absolute-time ticks as time: `ticks * numer / denom` nanoseconds
/// (`mach_timebase_info`). `None` for a zero `denom` or a result past `Duration::MAX`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn mach_ticks(ticks: u64, numer: u32, denom: u32) -> Option<Duration> {
    let nanos = u128::from(ticks).checked_mul(u128::from(numer))?.checked_div(u128::from(denom))?;
    from_nanos(nanos)
}

/// `ticks` clock ticks of `per_second` a second as time (Linux's `USER_HZ`). `None` for a zero
/// `per_second`.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn clock_ticks(ticks: u64, per_second: u64) -> Option<Duration> {
    let nanos = u128::from(ticks).checked_mul(NANOS_PER_SEC)?.checked_div(u128::from(per_second))?;
    from_nanos(nanos)
}

fn from_nanos(nanos: u128) -> Option<Duration> {
    let secs = u64::try_from(nanos.checked_div(NANOS_PER_SEC)?).ok()?;
    let sub = u32::try_from(nanos.checked_rem(NANOS_PER_SEC)?).ok()?;
    Some(Duration::new(secs, sub))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_silicon_timebase_is_125_over_3() {
        // 0.378 s of CPU read as 9,076,888 ticks (docs of the waaagh build scheduler, 2026-12-21).
        let d = mach_ticks(9_076_888, 125, 3).unwrap();
        assert_eq!(d.as_millis(), 378);
        assert_eq!(mach_ticks(3, 125, 3), Some(Duration::from_nanos(125)));
    }

    #[test]
    fn intel_timebase_is_one() {
        assert_eq!(mach_ticks(1_500_000_000, 1, 1), Some(Duration::from_millis(1500)));
    }

    #[test]
    fn mach_ticks_refuses_a_zero_denominator() {
        assert_eq!(mach_ticks(1, 1, 0), None);
    }

    #[test]
    fn mach_ticks_at_the_top() {
        // u64::MAX ticks of 125/3 ns is about 24,000 years; of u32::MAX ns, past Duration::MAX.
        assert!(mach_ticks(u64::MAX, 125, 3).unwrap() > Duration::from_secs(700_000_000_000));
        assert_eq!(mach_ticks(u64::MAX, u32::MAX, 1), None);
    }

    #[test]
    fn clock_ticks_at_100_hz() {
        assert_eq!(clock_ticks(250, 100), Some(Duration::from_millis(2500)));
        assert_eq!(clock_ticks(1, 100), Some(Duration::from_millis(10)));
        assert_eq!(clock_ticks(0, 100), Some(Duration::ZERO));
    }

    #[test]
    fn clock_ticks_refuses_zero_hz() {
        assert_eq!(clock_ticks(1, 0), None);
    }

    #[test]
    fn clock_ticks_at_the_top() {
        assert_eq!(clock_ticks(u64::MAX, 1), Some(Duration::from_secs(u64::MAX)));
        assert!(clock_ticks(u64::MAX, 100).is_some());
    }

    #[test]
    fn conversions_never_panic_and_grow_with_ticks() {
        // A small exhaustive sweep; `props` below covers the whole range.
        let rates = [1_u64, 3, 100, 250, 1000, 1_000_000_007, u64::MAX];
        let ticks = [0_u64, 1, 2, 99, 100, 101, 1 << 31, 1 << 53, u64::MAX - 1, u64::MAX];
        for &hz in &rates {
            for pair in ticks.windows(2) {
                let (a, b) = (clock_ticks(pair[0], hz), clock_ticks(pair[1], hz));
                // Past Duration::MAX is None, and stays None above.
                assert!(b.is_none() || a <= b, "{pair:?} at {hz} Hz");
            }
        }
        for (numer, denom) in [(1_u32, 1_u32), (125, 3), (u32::MAX, 1), (1, u32::MAX)] {
            for pair in ticks.windows(2) {
                let (a, b) = (mach_ticks(pair[0], numer, denom), mach_ticks(pair[1], numer, denom));
                assert!(b.is_none() || a <= b, "{pair:?} at {numer}/{denom}");
            }
        }
    }
}

#[cfg(test)]
mod props {
    use proptest::prelude::*;

    use super::*;

    /// `ticks * numer / denom` ns, the definition, in `u128` where `u64 * u32` can't overflow.
    fn nanos(ticks: u64, numer: u64, denom: u64) -> u128 {
        u128::from(ticks).checked_mul(u128::from(numer)).unwrap().checked_div(u128::from(denom)).unwrap()
    }

    proptest! {
        #[test]
        fn clock_ticks_is_the_exact_quotient_or_none(ticks: u64, hz in 1_u64..) {
            let want = u128::from(ticks).checked_mul(NANOS_PER_SEC).unwrap().checked_div(u128::from(hz)).unwrap();
            match clock_ticks(ticks, hz) {
                Some(d) => prop_assert_eq!(d.as_nanos(), want),
                None => prop_assert!(want > Duration::MAX.as_nanos()),
            }
        }

        #[test]
        fn mach_ticks_is_the_exact_quotient_or_none(ticks: u64, numer: u32, denom in 1_u32..) {
            let want = nanos(ticks, u64::from(numer), u64::from(denom));
            match mach_ticks(ticks, numer, denom) {
                Some(d) => prop_assert_eq!(d.as_nanos(), want),
                None => prop_assert!(want > Duration::MAX.as_nanos()),
            }
        }

        #[test]
        fn a_zero_rate_is_none(ticks: u64, numer: u32) {
            prop_assert_eq!(clock_ticks(ticks, 0), None);
            prop_assert_eq!(mach_ticks(ticks, numer, 0), None);
        }

        #[test]
        fn more_ticks_never_give_less_time(a: u64, b: u64, hz: u64, numer: u32, denom: u32) {
            let (lo, hi) = (a.min(b), a.max(b));
            // None is past Duration::MAX: it stays None above.
            if let Some(d) = clock_ticks(hi, hz) {
                prop_assert!(clock_ticks(lo, hz).is_some_and(|l| l <= d));
            }
            if let Some(d) = mach_ticks(hi, numer, denom) {
                prop_assert!(mach_ticks(lo, numer, denom).is_some_and(|l| l <= d));
            }
        }
    }
}
