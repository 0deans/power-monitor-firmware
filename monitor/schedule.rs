const INTERVAL_MS: u32 = 60_000;
const RETRY_MS: u32 = 10_000;

pub fn next_attempt_ms(success: bool, elapsed_ms: u32) -> u32 {
    let period = if success { INTERVAL_MS } else { RETRY_MS };
    period.saturating_sub(elapsed_ms).max(1_000)
}

#[cfg(test)]
mod tests {
    use super::next_attempt_ms;

    #[test]
    fn compensates_for_network_time() {
        assert_eq!(next_attempt_ms(true, 0), 60_000);
        assert_eq!(next_attempt_ms(true, 450), 59_550);
    }

    #[test]
    fn failure_retries_earlier() {
        assert_eq!(next_attempt_ms(false, 2_000), 8_000);
    }

    #[test]
    fn slow_requests_never_busy_loop_or_wrap() {
        assert_eq!(next_attempt_ms(false, 10_000), 1_000);
        assert_eq!(next_attempt_ms(true, u32::MAX), 1_000);
    }
}
