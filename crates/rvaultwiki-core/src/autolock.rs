//! Auto-lock helpers. The idle timer: the desktop app records user activity
//! with [`AutoLock::touch`] and drops (= locks and zeroizes) the vault once
//! [`AutoLock::expired`] returns `true`. The daily lock: the app remembers the
//! local calendar day the vault was unlocked on ([`LocalDay`]) and locks as
//! soon as [`is_new_day`] says the day has changed.

use std::time::{Duration, Instant};

/// Shortest and longest idle timeouts accepted from settings.
pub const MIN_MINUTES: u32 = 1;
pub const MAX_MINUTES: u32 = 240;

/// A local calendar date `(year, month 1..=12, day 1..=31)`.
pub type LocalDay = (i32, u32, u32);

/// Daily lock rule: lock once the local calendar date differs from the one
/// the vault was unlocked on (past midnight, the next working day, or the
/// clock / time zone moved backwards).
pub fn is_new_day(unlocked_on: LocalDay, today: LocalDay) -> bool {
    unlocked_on != today
}

/// Clamp a minutes setting (idle lock or secret window) to 1..=240.
pub fn clamp_minutes(minutes: u32) -> u32 {
    minutes.clamp(MIN_MINUTES, MAX_MINUTES)
}

#[derive(Debug, Clone)]
pub struct AutoLock {
    timeout: Duration,
    last_activity: Instant,
}

impl AutoLock {
    pub fn new(minutes: u32) -> Self {
        Self {
            timeout: Self::clamp(minutes),
            last_activity: Instant::now(),
        }
    }

    fn clamp(minutes: u32) -> Duration {
        Duration::from_secs(u64::from(clamp_minutes(minutes)) * 60)
    }

    pub fn set_minutes(&mut self, minutes: u32) {
        self.timeout = Self::clamp(minutes);
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn touch(&mut self) {
        self.last_activity = Instant::now();
    }

    pub fn idle_for(&self) -> Duration {
        self.last_activity.elapsed()
    }

    pub fn expired(&self) -> bool {
        self.idle_for() >= self.timeout
    }

    /// For tests: pretend the last activity happened `ago` in the past.
    pub fn backdate(&mut self, ago: Duration) {
        if let Some(t) = Instant::now().checked_sub(ago) {
            self.last_activity = t;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_and_expires() {
        assert_eq!(AutoLock::new(0).timeout(), Duration::from_secs(60));
        assert_eq!(
            AutoLock::new(10_000).timeout(),
            Duration::from_secs(240 * 60)
        );
        let mut a = AutoLock::new(5);
        assert!(!a.expired());
        a.backdate(Duration::from_secs(301));
        if a.idle_for() >= Duration::from_secs(300) {
            assert!(a.expired());
        }
        a.touch();
        assert!(!a.expired());
        a.set_minutes(1);
        assert_eq!(a.timeout(), Duration::from_secs(60));
    }

    #[test]
    fn daily_lock_triggers_on_a_new_calendar_day_only() {
        let day = (2026, 12, 12);
        assert!(!is_new_day(day, (2026, 12, 12)));
        assert!(is_new_day(day, (2026, 12, 13)), "past midnight");
        assert!(is_new_day(day, (2026, 12, 15)), "next working day");
        assert!(is_new_day((2026, 12, 31), (2027, 1, 1)), "new year");
        assert!(is_new_day(day, (2026, 12, 11)), "clock moved back");
    }

    #[test]
    fn minutes_are_clamped() {
        assert_eq!(clamp_minutes(0), 1);
        assert_eq!(clamp_minutes(30), 30);
        assert_eq!(clamp_minutes(1_000), 240);
    }
}
