pub const DEFAULT_FOCUS: u32 = 45 * 60;
pub const DEFAULT_REST: u32 = 5 * 60;
pub const MAX_SECONDS: u32 = 180 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Running { deadline_ms: u64 },
    Paused { remaining_ms: u64 },
    Due,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Session {
    Focus,
    Rest,
}

#[derive(Clone, Copy, Debug)]
pub struct Reminder {
    pub seconds: u32,
    pub session: Session,
    pub phase: Phase,
}

impl Reminder {
    pub fn new(seconds: u32, session: Session, now_ms: u64) -> Self {
        let mut reminder = Self {
            seconds,
            session,
            phase: Phase::Due,
        };
        reminder.restart(now_ms);
        reminder
    }

    pub fn idle(seconds: u32, session: Session) -> Self {
        Self {
            seconds,
            session,
            phase: Phase::Idle,
        }
    }

    pub fn duration_ms(self) -> u64 {
        u64::from(self.seconds) * 1000
    }

    pub fn rest_finished(self) -> bool {
        self.session == Session::Rest && self.phase == Phase::Due
    }

    pub fn waiting_for_focus(self) -> bool {
        self.rest_finished() || (self.session == Session::Focus && self.phase == Phase::Idle)
    }

    pub fn progress(self, now_ms: u64) -> (u64, u64) {
        let duration = self.duration_ms();
        let remaining = self.remaining_ms(now_ms);
        let filled = match self.session {
            Session::Focus => duration - remaining,
            Session::Rest => remaining,
        };
        (filled, duration)
    }

    pub fn remaining_ms(self, now_ms: u64) -> u64 {
        match self.phase {
            Phase::Idle => self.duration_ms(),
            Phase::Running { deadline_ms } => deadline_ms.saturating_sub(now_ms),
            Phase::Paused { remaining_ms } => remaining_ms,
            Phase::Due => 0,
        }
    }

    pub fn update(&mut self, now_ms: u64) -> bool {
        if let Phase::Running { deadline_ms } = self.phase
            && now_ms >= deadline_ms
        {
            self.phase = Phase::Due;
            return true;
        }
        false
    }

    pub fn toggle(&mut self, now_ms: u64) {
        match self.phase {
            Phase::Running { .. } => {
                self.phase = Phase::Paused {
                    remaining_ms: self.remaining_ms(now_ms),
                };
            }
            Phase::Paused { remaining_ms } => {
                self.phase = Phase::Running {
                    deadline_ms: now_ms + remaining_ms,
                };
            }
            Phase::Idle | Phase::Due => self.restart(now_ms),
        }
    }

    pub fn restart(&mut self, now_ms: u64) {
        self.phase = Phase::Running {
            deadline_ms: now_ms + self.duration_ms(),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_tick_emits_one_reminder() {
        let mut reminder = Reminder::new(60, Session::Focus, 100);
        assert!(!reminder.update(60_099));
        assert_eq!(reminder.remaining_ms(60_099), 1);
        assert!(reminder.update(400_000));
        assert!(!reminder.update(500_000));
        assert_eq!(reminder.phase, Phase::Due);
    }

    #[test]
    fn resume_preserves_partial_seconds() {
        let mut reminder = Reminder::new(60, Session::Focus, 0);
        reminder.toggle(19_123);
        assert!(!reminder.update(90_000));
        assert_eq!(reminder.remaining_ms(90_000), 40_877);
        reminder.toggle(90_000);
        assert!(!reminder.update(130_876));
        assert!(reminder.update(130_877));
    }

    #[test]
    fn acknowledging_or_changing_interval_starts_a_full_cycle() {
        let mut reminder = Reminder::new(60, Session::Focus, 0);
        assert!(reminder.update(60_000));
        reminder.toggle(500_000);
        assert_eq!(reminder.remaining_ms(500_000), 60_000);
        let reminder = Reminder::new(MAX_SECONDS, Session::Focus, 600_000);
        assert_eq!(reminder.remaining_ms(600_000), 10_800_000);
    }

    #[test]
    fn focus_fills_and_rest_drains() {
        let focus = Reminder::new(10, Session::Focus, 0);
        let mut rest = Reminder::new(10, Session::Rest, 0);
        assert_eq!(focus.progress(2500), (2500, 10_000));
        assert_eq!(rest.progress(2500), (7500, 10_000));
        assert!(rest.update(10_000));
        assert_eq!(rest.progress(12_000), (0, 10_000));
    }

    #[test]
    fn idle_reminder_waits_until_started() {
        let mut reminder = Reminder::idle(60, Session::Focus);
        assert!(reminder.waiting_for_focus());
        assert!(!reminder.update(100_000));
        assert_eq!(reminder.remaining_ms(100_000), 60_000);
        assert_eq!(reminder.progress(100_000), (0, 60_000));

        reminder.toggle(100_000);
        assert!(!reminder.waiting_for_focus());
        assert!(!reminder.update(159_999));
        assert!(reminder.update(160_000));
    }
}
