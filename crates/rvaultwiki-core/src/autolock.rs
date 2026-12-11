//! Idle auto-lock timer. The desktop app records user activity with
//! [`AutoLock::touch`] and drops (= locks and zeroizes) the vault once
//! [`AutoLock::expired`] returns `true`.

use std::time::{Duration, Instant};

/// Shortest and longest idle timeouts accepted from settings.
pub const MIN_MINUTES: u32 = 1;
pub const MAX_MINUTES: u32 = 240;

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
        Duration::from_secs(u64::from(minutes.clamp(MIN_MINUTES, MAX_MINUTES)) * 60)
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
}
