use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Focus {
    session: Option<(Instant, Duration)>,
    pub received: u32,
    ended: Option<Instant>,
}
impl Focus {
    pub fn start(&mut self, now: Instant, minutes: u64) {
        let duration = Duration::from_secs(minutes * 60);
        self.session = Some((now + duration, duration));
        self.received = 0;
        self.ended = None;
    }
    pub fn stop(&mut self, now: Instant) {
        if self.session.take().is_some() {
            self.ended = Some(now);
        }
    }
    pub fn update(&mut self, now: Instant) {
        if self.session.is_some_and(|(deadline, _)| now >= deadline) {
            self.stop(now);
        }
    }
    pub fn active(&self) -> bool {
        self.session.is_some()
    }
    pub fn visible(&self, now: Instant) -> bool {
        self.active() || self.ended.is_some_and(|end| now.saturating_duration_since(end) < Duration::from_secs(8))
    }
    pub fn fraction(&self, now: Instant) -> f32 {
        self.session.map_or(0.0, |(end, length)| {
            end.saturating_duration_since(now).as_secs_f32() / length.as_secs_f32()
        })
    }
    pub fn display(&self, now: Instant) -> Option<String> {
        self.session.map(|(end, _)| {
            let duration = end.saturating_duration_since(now);
            let seconds = duration.as_secs() + u64::from(duration.subsec_nanos() > 0);
            format!("{:02}:{:02}", seconds / 60, seconds % 60)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_expires_without_losing_the_notification_count() {
        let now = Instant::now();
        let mut focus = Focus::default();
        focus.start(now, 25);
        focus.received += 1;
        assert_eq!(focus.display(now).as_deref(), Some("25:00"));
        assert_eq!(focus.fraction(now + Duration::from_secs(750)), 0.5);
        let end = now + Duration::from_secs(1500);
        focus.update(end);
        assert!(!focus.active() && focus.visible(end));
        assert_eq!(focus.received, 1);
        assert!(!focus.visible(end + Duration::from_secs(8)));
        focus.start(end, 50);
        assert_eq!(focus.received, 0);
    }
}
