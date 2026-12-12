use core::fmt;
use std::collections::VecDeque;

use crate::clock::IntervalClock;
use crate::{Activity, Button, abs64};

pub const HEARTBEAT_MS: i64 = 30_000;

pub const DIVERGENCE_MS: i64 = 2_000;

pub const DIVERGENCE_THROTTLE_MS: i64 = 5_000;

pub const RATE_WINDOW_MS: i64 = 20_000;

pub const RATE_MAX_SENDS: usize = 5;

pub const REASON_UNCHANGED: &str = "unchanged";

pub const REASON_DEBOUNCE: &str = "debounce";

pub const REASON_HEARTBEAT_NOT_DUE: &str = "heartbeat-not-due";

pub const REASON_PAUSED: &str = "paused";

pub const REASON_RATE_LIMITED: &str = "rate-limited";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verdict {
    pub send: bool,
    pub clear: bool,
    pub reason: String,
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.send {
            if self.clear {
                f.write_str("sent+clear")
            } else {
                f.write_str("sent")
            }
        } else {
            write!(f, "suppressed:{}", self.reason)
        }
    }
}

fn is_paused_card(card: &Activity) -> bool {
    card.paused || card.small_image == "pause"
}

fn buttons_equal(a: &[Button], b: &[Button]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter()
        .zip(b.iter())
        .all(|(x, y)| x.label == y.label && x.url == y.url)
}

#[derive(Debug, Clone, Default)]
pub struct Gate {
    has_sent: bool,
    last: Activity,
    last_start: i64,
    last_sent_at: i64,
    last_divergence_at: i64,
    force: bool,
    clock: IntervalClock,
    send_times: VecDeque<i64>,
    pending: Option<Activity>,
}

impl Gate {
    pub fn new() -> Gate {
        Gate::default()
    }

    pub fn force_next(&mut self) {
        self.force = true;
    }

    pub fn decide(
        &mut self,
        card: Activity,
        pos: i64,
        total: i64,
        now: i64,
        event: bool,
        debounced: bool,
    ) -> (Activity, Verdict) {
        let clk = self.clock.tick(now);
        self.prune_rate(clk);
        let mut out = card;
        if out.has_start && pos > 0 {
            out.start = now - pos;
            out.end = 0;
            if total > pos {
                out.end = now + (total - pos);
            }
        }

        if is_paused_card(&out) {
            if self.has_sent
                && is_paused_card(&self.last)
                && self.last.paused == out.paused
                && self.last.name == out.name
                && self.last.details == out.details
                && self.last.state == out.state
                && self.last.large_image == out.large_image
                && buttons_equal(&self.last.buttons, &out.buttons)
            {
                return (
                    out,
                    Verdict {
                        reason: REASON_PAUSED.to_string(),
                        ..Verdict::default()
                    },
                );
            }
            out.has_start = false;
            out.start = 0;
            out.end = 0;
            if self.send_times.len() >= RATE_MAX_SENDS {
                self.pending = Some(out.clone());
                return (
                    out,
                    Verdict {
                        reason: REASON_RATE_LIMITED.to_string(),
                        ..Verdict::default()
                    },
                );
            }
            self.pending = None;
            return (self.commit(out, clk), Verdict::sent());
        }

        if self.force {
            self.force = false;
            self.pending = None;
            return (self.commit(out, clk), Verdict::sent());
        }

        if self.pending.is_some() && self.send_times.len() < RATE_MAX_SENDS {
            let content_changed = self.content_changed(&out);
            let anchor_moved = out.has_start && out.start != self.last_start;
            let divergence_due = out.has_start
                && pos > 0
                && abs64(pos - (now - self.last_start)) > DIVERGENCE_MS
                && (clk - self.last_divergence_at) >= DIVERGENCE_THROTTLE_MS;
            let heartbeat_due = self.has_sent && (clk - self.last_sent_at) >= HEARTBEAT_MS;
            if self.has_sent && (content_changed || anchor_moved || divergence_due || heartbeat_due)
            {
                if divergence_due {
                    self.last_divergence_at = clk;
                }
                self.pending = None;
                return (self.commit(out, clk), Verdict::sent());
            }
            if self.has_sent {
                self.pending = None;
            }
        }

        if !self.has_sent {
            return (self.commit(out, clk), Verdict::sent());
        }

        let content_changed = self.content_changed(&out);
        let anchor_moved = out.has_start && out.start != self.last_start;

        if content_changed {
            return self.send_or_hold(out, clk);
        }
        if event && anchor_moved {
            return self.send_or_hold(out, clk);
        }
        if out.has_start
            && pos > 0
            && abs64(pos - (now - self.last_start)) > DIVERGENCE_MS
            && (clk - self.last_divergence_at) >= DIVERGENCE_THROTTLE_MS
        {
            if self.send_times.len() >= RATE_MAX_SENDS {
                self.pending = Some(out.clone());
                return (
                    out,
                    Verdict {
                        reason: REASON_RATE_LIMITED.to_string(),
                        ..Verdict::default()
                    },
                );
            }
            self.last_divergence_at = clk;
            self.pending = None;
            return (self.commit(out, clk), Verdict::sent());
        }
        if clk - self.last_sent_at >= HEARTBEAT_MS {
            return self.send_or_hold(out, clk);
        }

        let reason = if debounced {
            REASON_DEBOUNCE
        } else if event {
            REASON_UNCHANGED
        } else {
            REASON_HEARTBEAT_NOT_DUE
        };
        (
            out,
            Verdict {
                reason: reason.to_string(),
                ..Verdict::default()
            },
        )
    }

    fn content_changed(&self, out: &Activity) -> bool {
        out.name != self.last.name
            || out.details != self.last.details
            || out.state != self.last.state
            || out.paused != self.last.paused
            || out.small_image != self.last.small_image
            || out.large_image != self.last.large_image
            || !buttons_equal(&self.last.buttons, &out.buttons)
            || out.has_start != self.last.has_start
    }

    fn prune_rate(&mut self, clk: i64) {
        while self
            .send_times
            .front()
            .is_some_and(|t| clk - *t >= RATE_WINDOW_MS)
        {
            self.send_times.pop_front();
        }
    }

    fn send_or_hold(&mut self, out: Activity, clk: i64) -> (Activity, Verdict) {
        if self.send_times.len() >= RATE_MAX_SENDS {
            self.pending = Some(out.clone());
            return (
                out,
                Verdict {
                    reason: REASON_RATE_LIMITED.to_string(),
                    ..Verdict::default()
                },
            );
        }
        self.pending = None;
        (self.commit(out, clk), Verdict::sent())
    }

    fn commit(&mut self, out: Activity, clk: i64) -> Activity {
        self.has_sent = true;
        self.last = out.clone();
        self.last_start = out.start;
        self.last_sent_at = clk;
        self.prune_rate(clk);
        self.send_times.push_back(clk);
        out
    }
}

impl Verdict {
    fn sent() -> Verdict {
        Verdict {
            send: true,
            ..Verdict::default()
        }
    }
}
