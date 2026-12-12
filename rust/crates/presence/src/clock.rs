#[derive(Debug, Clone, Default)]
pub(crate) struct IntervalClock {
    started: bool,
    last: i64,
    value: i64,
}

impl IntervalClock {
    pub(crate) fn tick(&mut self, now: i64) -> i64 {
        if !self.started {
            self.started = true;
            self.last = now;
            self.value = now;
            return self.value;
        }
        let delta = now - self.last;
        if delta > 0 {
            self.value += delta;
        }
        self.last = now;
        self.value
    }
}
