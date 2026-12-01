use std::time::{Duration, Instant};
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Timer,
    Stopwatch,
}
pub struct Timers {
    pub mode: Mode,
    timer_preset: Duration,
    timer_remaining: Duration,
    timer_started: Option<Instant>,
    timer_armed: bool,
    pub finished: bool,
    stopwatch_elapsed: Duration,
    stopwatch_started: Option<Instant>,
}
impl Default for Timers {
    fn default() -> Self {
        Self {
            mode: Mode::Timer,
            timer_preset: Duration::from_secs(300),
            timer_remaining: Duration::from_secs(300),
            timer_started: None,
            timer_armed: false,
            finished: false,
            stopwatch_elapsed: Duration::ZERO,
            stopwatch_started: None,
        }
    }
}
impl Timers {
    pub fn running(&self) -> bool {
        match self.mode {
            Mode::Timer => self.timer_started.is_some(),
            Mode::Stopwatch => self.stopwatch_started.is_some(),
        }
    }
    pub fn any_running(&self) -> bool {
        self.timer_started.is_some() || self.stopwatch_started.is_some()
    }
    pub fn remaining(&self, now: Instant) -> Duration {
        self.timer_remaining.saturating_sub(
            self.timer_started
                .map_or(Duration::ZERO, |start| now.saturating_duration_since(start)),
        )
    }
    pub fn elapsed(&self, now: Instant) -> Duration {
        self.stopwatch_elapsed.saturating_add(
            self.stopwatch_started
                .map_or(Duration::ZERO, |start| now.saturating_duration_since(start)),
        )
    }
    pub fn toggle(&mut self, now: Instant) {
        match self.mode {
            Mode::Timer => {
                if self.timer_started.is_some() {
                    self.timer_remaining = self.remaining(now);
                    self.timer_started = None;
                } else {
                    if self.finished || self.timer_remaining.is_zero() {
                        self.timer_remaining = self.timer_preset;
                    }
                    self.finished = false;
                    self.timer_armed = true;
                    self.timer_started = Some(now);
                }
            }
            Mode::Stopwatch => {
                if self.stopwatch_started.is_some() {
                    self.stopwatch_elapsed = self.elapsed(now);
                    self.stopwatch_started = None;
                } else {
                    self.stopwatch_started = Some(now);
                }
            }
        }
    }
    pub fn reset(&mut self) {
        match self.mode {
            Mode::Timer => {
                self.timer_started = None;
                self.timer_remaining = self.timer_preset;
                self.timer_armed = false;
                self.finished = false;
            }
            Mode::Stopwatch => {
                self.stopwatch_started = None;
                self.stopwatch_elapsed = Duration::ZERO;
            }
        }
    }
    pub fn set_minutes(&mut self, minutes: u32) -> bool {
        if self.mode != Mode::Timer || self.timer_started.is_some() || !(1..=180).contains(&minutes)
        {
            return false;
        }
        self.timer_preset = Duration::from_secs(u64::from(minutes) * 60);
        self.timer_remaining = self.timer_preset;
        self.timer_armed = false;
        self.finished = false;
        true
    }
    pub fn adjust_minutes(&mut self, delta: i32) {
        if self.mode != Mode::Timer || self.timer_started.is_some() {
            return;
        }
        let minutes =
            ((self.timer_remaining.as_secs().saturating_add(59) / 60) as i32 + delta).clamp(1, 180);
        self.timer_preset = Duration::from_secs(minutes as u64 * 60);
        self.timer_remaining = self.timer_preset;
        self.timer_armed = false;
        self.finished = false;
    }
    pub fn update(&mut self, now: Instant) -> bool {
        if self.timer_started.is_some() && self.remaining(now).is_zero() {
            self.timer_started = None;
            self.timer_remaining = Duration::ZERO;
            self.finished = true;
            return true;
        }
        false
    }
    pub fn display(&self, now: Instant) -> String {
        match self.mode {
            Mode::Timer => format_duration(self.remaining(now), true),
            Mode::Stopwatch => format_duration(self.elapsed(now), false),
        }
    }
    pub fn compact_display(&self, now: Instant) -> Option<String> {
        if self.finished || self.timer_started.is_some() {
            Some(format_duration(self.remaining(now), true))
        } else if self.stopwatch_started.is_some()
            || (self.mode == Mode::Stopwatch && !self.stopwatch_elapsed.is_zero())
        {
            Some(format_duration(self.elapsed(now), false))
        } else if self.timer_armed {
            Some(format_duration(self.remaining(now), true))
        } else if !self.stopwatch_elapsed.is_zero() {
            Some(format_duration(self.elapsed(now), false))
        } else {
            None
        }
    }
}
fn format_duration(duration: Duration, round_up: bool) -> String {
    let secs = duration
        .as_secs()
        .saturating_add(u64::from(round_up && duration.subsec_nanos() != 0));
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timer_pause_resume_and_finish_once() {
        let now = Instant::now();
        let mut t = Timers::default();
        t.adjust_minutes(-4);
        t.toggle(now);
        assert_eq!(t.display(now + Duration::from_secs(10)), "00:50");
        t.toggle(now + Duration::from_secs(10));
        assert_eq!(t.display(now + Duration::from_secs(30)), "00:50");
        t.toggle(now + Duration::from_secs(30));
        assert!(!t.update(now + Duration::from_secs(79)));
        assert!(t.update(now + Duration::from_secs(80)));
        assert!(!t.update(now + Duration::from_secs(81)));
        assert!(t.finished);
        t.reset();
        assert!(t.compact_display(now).is_none());
    }
    #[test]
    fn running_stopwatch_takes_priority_over_paused_timer() {
        let now = Instant::now();
        let mut t = Timers::default();
        t.toggle(now);
        t.toggle(now + Duration::from_secs(10));
        t.mode = Mode::Stopwatch;
        t.toggle(now + Duration::from_secs(10));
        assert_eq!(
            t.compact_display(now + Duration::from_secs(13)).as_deref(),
            Some("00:03")
        );
    }

    #[test]
    fn typed_minutes_are_validated_and_cannot_change_running_timer() {
        let now = Instant::now();
        let mut t = Timers::default();
        assert!(!t.set_minutes(0));
        assert!(!t.set_minutes(181));
        assert!(t.set_minutes(25));
        assert_eq!(t.display(now), "25:00");
        t.toggle(now);
        assert!(!t.set_minutes(1));
        assert_eq!(t.display(now + Duration::from_secs(10)), "24:50");
    }

    #[test]
    fn stopwatch_pauses_and_resumes_without_losing_time() {
        let now = Instant::now();
        let mut t = Timers::default();
        t.mode = Mode::Stopwatch;
        t.toggle(now);
        t.toggle(now + Duration::from_secs(12));
        assert_eq!(t.display(now + Duration::from_secs(50)), "00:12");
        t.toggle(now + Duration::from_secs(50));
        assert_eq!(t.display(now + Duration::from_secs(53)), "00:15");
        t.reset();
        assert_eq!(t.display(now), "00:00");
    }
}
