use std::time::Duration;

const INITIAL_MS: u64 = 1_000;
const CAP_MS: u64 = 60_000;
const MIN_DELAY_MS: u64 = 500;

pub(crate) fn capped_delay_ms(attempt: u32) -> u64 {
    INITIAL_MS
        .saturating_mul(1u64 << attempt.min(16))
        .min(CAP_MS)
}

/// Equal-jitter exponential backoff: `[(cap / 2).max(MIN_DELAY_MS), cap]`.
pub(crate) fn reconnect_delay(attempt: u32) -> Duration {
    let cap = capped_delay_ms(attempt);
    let low = (cap / 2).max(MIN_DELAY_MS).min(cap);
    Duration::from_millis(rand::random_range(low..=cap))
}

#[cfg(test)]
mod tests {
    use super::{MIN_DELAY_MS, capped_delay_ms, reconnect_delay};

    #[test]
    fn delay_starts_at_one_second() {
        assert_eq!(capped_delay_ms(0), 1_000);
    }

    #[test]
    fn delay_doubles_until_cap() {
        assert_eq!(capped_delay_ms(1), 2_000);
        assert_eq!(capped_delay_ms(2), 4_000);
        assert_eq!(capped_delay_ms(5), 32_000);
        assert_eq!(capped_delay_ms(6), 60_000);
        assert_eq!(capped_delay_ms(10), 60_000);
        assert_eq!(capped_delay_ms(32), 60_000);
    }

    #[test]
    fn equal_jitter_stays_within_bounds() {
        for attempt in 0..=10 {
            let cap = capped_delay_ms(attempt);
            let low = (cap / 2).max(MIN_DELAY_MS);
            for _ in 0..64 {
                let d = reconnect_delay(attempt).as_millis() as u64;
                assert!(
                    d >= low && d <= cap,
                    "attempt={attempt}, d={d}, [{low}, {cap}]"
                );
            }
        }
    }
}
