use crate::protocol::elapsed_ms;

const WIFI_ON_MS: u32 = 500;
const WIFI_PERIOD_MS: u32 = 1_000;
const CLOCK_PULSE_MS: u32 = 100;
const CLOCK_SECOND_START_MS: u32 = 250;
const CLOCK_SECOND_END_MS: u32 = 350;
const CLOCK_PERIOD_MS: u32 = 2_000;
const SENDING_ON_MS: u32 = 50;
const SENDING_PERIOD_MS: u32 = 100;
const SUCCESS_MS: u32 = 300;
const ERROR_ON_MS: u32 = 150;
const ERROR_GAP_MS: u32 = 200;
const ERROR_SLOT_MS: u32 = ERROR_ON_MS + ERROR_GAP_MS;
const ERROR_PAUSE_MS: u32 = 1_800;
const ERROR_HOLD_GAP_MS: u32 = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    Wifi,
    Dns,
    Tcp,
    Tls,
    Http,
    Timeout,
}

impl ErrorCode {
    pub const fn blinks(self) -> u32 {
        match self {
            Self::Wifi => 1,
            Self::Dns => 2,
            Self::Tcp => 3,
            Self::Tls => 4,
            Self::Http => 5,
            Self::Timeout => 6,
        }
    }

    const fn active_ms(self) -> u32 {
        self.blinks() * ERROR_SLOT_MS - ERROR_GAP_MS
    }

    const fn cycle_ms(self) -> u32 {
        self.active_ms() + ERROR_PAUSE_MS
    }

    const fn hold_ms(self) -> u32 {
        self.active_ms() + ERROR_HOLD_GAP_MS
    }

    const fn is_on(self, elapsed: u32) -> bool {
        let position = elapsed % self.cycle_ms();
        position < self.active_ms() && (position % ERROR_SLOT_MS) < ERROR_ON_MS
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedState {
    Idle,
    WifiConnecting,
    ClockSync,
    Sending,
    Success,
    Error(ErrorCode),
}

impl LedState {
    const fn is_on(self, elapsed: u32) -> bool {
        match self {
            Self::Idle => false,
            Self::WifiConnecting => (elapsed % WIFI_PERIOD_MS) < WIFI_ON_MS,
            Self::ClockSync => {
                let position = elapsed % CLOCK_PERIOD_MS;
                position < CLOCK_PULSE_MS
                    || (position >= CLOCK_SECOND_START_MS && position < CLOCK_SECOND_END_MS)
            }
            Self::Sending => (elapsed % SENDING_PERIOD_MS) < SENDING_ON_MS,
            Self::Success => elapsed < SUCCESS_MS,
            Self::Error(code) => code.is_on(elapsed),
        }
    }
}

pub struct Controller {
    current: LedState,
    started_us: u32,
    hold_ms: u32,
}

impl Controller {
    pub const NEW: Self = Self {
        current: LedState::Idle,
        started_us: 0,
        hold_ms: 0,
    };

    pub fn update(&mut self, now_us: u32, target: LedState) -> bool {
        let elapsed = elapsed_ms(self.started_us, now_us);
        if self.hold_ms > 0 && elapsed >= self.hold_ms {
            self.hold_ms = 0;
            if self.current == LedState::Success {
                self.set(target, now_us);
                return self.current.is_on(0);
            }
        }
        if target != self.current && self.can_transition(target) {
            self.set(target, now_us);
        }
        self.current.is_on(elapsed_ms(self.started_us, now_us))
    }

    fn can_transition(&self, target: LedState) -> bool {
        if self.hold_ms == 0 || target == LedState::Success {
            return true;
        }
        matches!(
            (self.current, target),
            (LedState::Error(current), LedState::Error(next)) if current != next
        )
    }

    fn set(&mut self, state: LedState, now_us: u32) {
        self.current = state;
        self.started_us = now_us;
        self.hold_ms = match state {
            LedState::Success => SUCCESS_MS,
            LedState::Error(code) => code.hold_ms(),
            _ => 0,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_blinks(code: ErrorCode) -> u32 {
        let mut on_edges = 0;
        let mut previous = false;
        for ms in (0..code.cycle_ms()).step_by(25) {
            let on = code.is_on(ms);
            if on && !previous {
                on_edges += 1;
            }
            previous = on;
        }
        on_edges
    }

    #[test]
    fn every_error_code_produces_its_exact_blink_count() {
        for (code, expected) in [
            (ErrorCode::Wifi, 1),
            (ErrorCode::Dns, 2),
            (ErrorCode::Tcp, 3),
            (ErrorCode::Tls, 4),
            (ErrorCode::Http, 5),
            (ErrorCode::Timeout, 6),
        ] {
            assert_eq!(sample_blinks(code), expected, "{code:?}");
            assert!(!code.is_on(code.active_ms()), "{code:?} should pause");
            assert!(
                !code.is_on(code.cycle_ms() - 25),
                "{code:?} pause should finish cycle"
            );
        }
    }

    #[test]
    fn wifi_clock_and_sending_patterns_are_distinct() {
        let mut controller = Controller::NEW;
        assert!(controller.update(0, LedState::WifiConnecting));
        assert!(!controller.update(500_000, LedState::WifiConnecting));
        assert!(controller.update(1_000_000, LedState::WifiConnecting));

        assert!(controller.update(1_025_000, LedState::ClockSync));
        assert!(!controller.update(1_125_000, LedState::ClockSync));
        assert!(controller.update(1_275_000, LedState::ClockSync));
        assert!(!controller.update(1_375_000, LedState::ClockSync));

        assert!(controller.update(2_000_000, LedState::Sending));
        assert!(!controller.update(2_050_000, LedState::Sending));
    }

    #[test]
    fn success_pulse_holds_for_full_duration_and_preempts_errors() {
        let mut controller = Controller::NEW;
        assert!(controller.update(0, LedState::Error(ErrorCode::Http)));
        assert!(controller.update(25_000, LedState::Success));
        assert!(controller.update(225_000, LedState::Idle));
        assert!(!controller.update(325_000, LedState::Idle));
        // After timer wrap-around, idle stays off without re-pulsing.
        assert!(!controller.update(325_000_u32.wrapping_add(1_000_000), LedState::Idle));
    }

    #[test]
    fn timeout_error_completes_all_six_blinks_before_sending_resumes() {
        let mut controller = Controller::NEW;
        assert!(controller.update(0, LedState::Error(ErrorCode::Timeout)));
        // Sending resumes after 1 s, while the 6-blink sequence runs until 1.9 s (+400 ms gap).
        assert!(!controller.update(1_000_000, LedState::Sending));
        assert!(controller.update(1_750_000, LedState::Sending));
        assert!(!controller.update(2_000_000, LedState::Sending));
        // Once the hold expires at 2.3 s, Sending rapid blink takes over.
        assert!(controller.update(2_300_000, LedState::Sending));
        assert!(!controller.update(2_350_000, LedState::Sending));
    }

    #[test]
    fn timer_wrap_preserves_blink_phase() {
        let mut controller = Controller::NEW;
        let start = u32::MAX - 100_000;
        assert!(controller.update(start, LedState::Error(ErrorCode::Dns)));
        assert!(!controller.update(start.wrapping_add(150_000), LedState::Error(ErrorCode::Dns)));
        assert!(controller.update(start.wrapping_add(350_000), LedState::Error(ErrorCode::Dns)));
    }
}
