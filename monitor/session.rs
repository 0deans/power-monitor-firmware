use crate::led::ErrorCode;
use crate::protocol::elapsed_ms;
use crate::schedule::next_attempt_ms;

const CONNECT_TIMEOUT_MS: u32 = 20_000;
const REJOIN_MS: u32 = 30_000;
const LED_MS: u32 = 90;
pub const MIN_UNIX_TIME: u32 = 1_735_689_600;

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum Phase {
    Idle,
    Dns,
    Resolved,
    Connecting,
    Handshake,
    Streaming,
    Failed(ErrorCode),
    Pulse,
}

#[derive(PartialEq, Eq, Debug)]
pub enum Action {
    Wait,
    Join,
    Lookup(usize),
    Connect,
    StartTls,
    Transfer,
    Fail(ErrorCode),
    TurnOff,
}

pub struct Session {
    phase: Phase,
    generation: usize,
    started_us: u32,
    last_join_us: u32,
    delay_ms: u32,
    last_error: Option<ErrorCode>,
}

impl Session {
    pub const NEW: Self = Self {
        phase: Phase::Idle,
        generation: 0,
        started_us: 0,
        last_join_us: 0,
        delay_ms: 0,
        last_error: None,
    };

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn last_error(&self) -> Option<ErrorCode> {
        self.last_error
    }

    pub fn joining(&mut self, now: u32) {
        self.last_join_us = now;
    }

    pub fn resolved(&mut self, generation: usize, valid: bool) -> bool {
        if self.phase != Phase::Dns || generation != self.generation {
            return false;
        }
        self.phase = if valid {
            Phase::Resolved
        } else {
            Phase::Failed(ErrorCode::Dns)
        };
        valid
    }

    pub fn connected(&mut self, success: bool) {
        if self.phase == Phase::Connecting {
            self.phase = if success {
                Phase::Handshake
            } else {
                Phase::Failed(ErrorCode::Tcp)
            };
        }
    }

    pub fn failed(&mut self, code: ErrorCode) {
        self.phase = Phase::Failed(code);
    }

    pub fn finish(&mut self, now: u32, outcome: Result<(), ErrorCode>) {
        let success = outcome.is_ok();
        self.delay_ms = next_attempt_ms(success, elapsed_ms(self.started_us, now));
        self.started_us = now;
        match outcome {
            Ok(()) => {
                self.last_error = None;
                self.phase = Phase::Pulse;
            }
            Err(code) => {
                self.last_error = Some(code);
                self.phase = Phase::Idle;
            }
        }
    }

    pub fn poll(&mut self, now: u32, online: bool, unix: u32) -> Action {
        let elapsed = elapsed_ms(self.started_us, now);
        match self.phase {
            Phase::Pulse if elapsed >= LED_MS => {
                self.phase = Phase::Idle;
                Action::TurnOff
            }
            Phase::Pulse => Action::Wait,
            Phase::Idle if !online => {
                if elapsed_ms(self.last_join_us, now) >= REJOIN_MS {
                    Action::Join
                } else {
                    Action::Wait
                }
            }
            Phase::Idle if elapsed < self.delay_ms || unix < MIN_UNIX_TIME => Action::Wait,
            Phase::Idle => {
                self.started_us = now;
                self.generation = self.generation.wrapping_add(1);
                self.phase = Phase::Dns;
                Action::Lookup(self.generation)
            }
            Phase::Failed(code) => Action::Fail(code),
            _ if !online => Action::Fail(ErrorCode::Wifi),
            _ if elapsed >= CONNECT_TIMEOUT_MS => Action::Fail(ErrorCode::Timeout),
            Phase::Dns | Phase::Connecting => Action::Wait,
            Phase::Resolved => {
                self.phase = Phase::Connecting;
                Action::Connect
            }
            Phase::Handshake if unix < MIN_UNIX_TIME => Action::Fail(ErrorCode::Tls),
            Phase::Handshake => {
                self.phase = Phase::Streaming;
                Action::StartTls
            }
            Phase::Streaming => Action::Transfer,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waits_for_wifi_and_time_then_reports_every_minute() {
        let mut state = Session::NEW;
        assert_eq!(state.poll(29_000_000, false, 0), Action::Wait);
        assert_eq!(state.poll(30_000_000, false, 0), Action::Join);
        state.joining(30_000_000);
        assert_eq!(state.poll(31_000_000, true, 0), Action::Wait);
        let mut step = |now| state.poll(now, true, MIN_UNIX_TIME);
        assert_eq!(step(32_000_000), Action::Lookup(1));
        assert!(state.resolved(1, true));
        assert_eq!(state.poll(32_100_000, true, MIN_UNIX_TIME), Action::Connect);
        state.connected(true);
        assert_eq!(
            state.poll(32_200_000, true, MIN_UNIX_TIME),
            Action::StartTls
        );
        assert_eq!(
            state.poll(32_500_000, true, MIN_UNIX_TIME),
            Action::Transfer
        );
        state.finish(33_000_000, Ok(()));
        assert_eq!(state.last_error(), None);
        assert_eq!(state.poll(33_090_000, true, MIN_UNIX_TIME), Action::TurnOff);
        assert_eq!(state.poll(91_999_999, true, MIN_UNIX_TIME), Action::Wait);
        assert_eq!(
            state.poll(92_000_000, true, MIN_UNIX_TIME),
            Action::Lookup(2)
        );
    }

    #[test]
    fn ignores_late_dns_after_timeout_and_retry() {
        let mut s = Session::NEW;
        assert_eq!(s.poll(0, true, MIN_UNIX_TIME), Action::Lookup(1));
        assert_eq!(
            s.poll(20_000_000, true, MIN_UNIX_TIME),
            Action::Fail(ErrorCode::Timeout)
        );
        s.finish(20_000_000, Err(ErrorCode::Timeout));
        assert_eq!(s.last_error(), Some(ErrorCode::Timeout));
        assert_eq!(s.poll(21_000_000, true, MIN_UNIX_TIME), Action::Lookup(2));
        assert!(!s.resolved(1, true));
        assert_eq!(s.poll(21_100_000, true, MIN_UNIX_TIME), Action::Wait);
        assert!(!s.resolved(2, false));
        assert_eq!(
            s.poll(21_200_000, true, MIN_UNIX_TIME),
            Action::Fail(ErrorCode::Dns)
        );
    }

    #[test]
    fn lost_wifi_or_invalid_clock_stops_handshake() {
        for (online, time, expected) in [
            (false, MIN_UNIX_TIME, ErrorCode::Wifi),
            (true, 0, ErrorCode::Tls),
        ] {
            let mut s = Session::NEW;
            s.poll(0, true, MIN_UNIX_TIME);
            s.resolved(1, true);
            s.poll(25_000, true, MIN_UNIX_TIME);
            s.connected(true);
            assert_eq!(s.poll(50_000, online, time), Action::Fail(expected));
        }
    }

    #[test]
    fn success_clears_previous_error() {
        let mut s = Session::NEW;
        s.finish(0, Err(ErrorCode::Http));
        assert_eq!(s.last_error(), Some(ErrorCode::Http));
        s.finish(10_000_000, Ok(()));
        assert_eq!(s.last_error(), None);
    }
}
