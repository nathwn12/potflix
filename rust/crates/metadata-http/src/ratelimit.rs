use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use crate::cancel::{Cancel, CancelError};

const DEFAULT_HOST_INTERVALS: &[(&str, Duration)] = &[
    ("api.tvmaze.com", Duration::from_millis(500)),
    ("graphql.anilist.co", Duration::from_millis(2000)),
    ("api.jikan.moe", Duration::from_millis(350)),
    ("itunes.apple.com", Duration::from_millis(3000)),
    ("en.wikipedia.org", Duration::from_millis(1000)),
    ("v3-cinemeta.strem.io", Duration::from_millis(1000)),
    ("api.tenrai.org", Duration::from_millis(500)),
    ("kitsu.io", Duration::from_millis(1000)),
    ("apis.justwatch.com", Duration::from_millis(2000)),
    ("www.episodate.com", Duration::from_millis(2000)),
    ("api.bgm.tv", Duration::from_millis(2000)),
    ("www.livechart.me", Duration::from_millis(2000)),
    ("cdn.animenewsnetwork.com", Duration::from_millis(2000)),
];

pub const SCAN_SPEED_TURBO: &str = "turbo";
pub const SCAN_SPEED_BALANCED: &str = "balanced";
pub const SCAN_SPEED_GENTLE: &str = "gentle";

type Gate = Arc<Mutex<Option<Instant>>>;

struct Limiter {
    intervals: HashMap<String, Duration>,
    gates: HashMap<String, Gate>,
    enabled: bool,
    profile: &'static str,
}

impl Limiter {
    fn new() -> Self {
        let mut intervals = HashMap::with_capacity(DEFAULT_HOST_INTERVALS.len());
        for (host, interval) in DEFAULT_HOST_INTERVALS {
            intervals.insert((*host).to_string(), *interval);
        }
        Limiter {
            intervals,
            gates: HashMap::new(),
            enabled: true,
            profile: SCAN_SPEED_TURBO,
        }
    }
}

static LIMITER: OnceLock<Mutex<Limiter>> = OnceLock::new();

fn lock() -> MutexGuard<'static, Limiter> {
    LIMITER
        .get_or_init(|| Mutex::new(Limiter::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn normalize_rate_profile(p: &str) -> &'static str {
    match p.trim().to_lowercase().as_str() {
        SCAN_SPEED_BALANCED => SCAN_SPEED_BALANCED,
        SCAN_SPEED_GENTLE => SCAN_SPEED_GENTLE,
        _ => SCAN_SPEED_TURBO,
    }
}

pub fn set_rate_profile(profile: &str) {
    let profile = normalize_rate_profile(profile);
    let multiplier = match profile {
        SCAN_SPEED_BALANCED => 2,
        SCAN_SPEED_GENTLE => 4,
        _ => 1,
    };
    let mut limiter = lock();
    for (host, interval) in DEFAULT_HOST_INTERVALS {
        limiter
            .intervals
            .insert((*host).to_string(), *interval * multiplier);
    }
    limiter.profile = profile;
}

pub fn current_rate_profile() -> &'static str {
    lock().profile
}

pub fn rate_interval_for_host(host: &str) -> Duration {
    let host = normalize_rate_host(host);
    if host.is_empty() {
        return Duration::ZERO;
    }
    let limiter = lock();
    if !limiter.enabled {
        return Duration::ZERO;
    }
    limiter
        .intervals
        .get(&host)
        .copied()
        .unwrap_or(Duration::ZERO)
}

pub fn set_host_interval(host: &str, d: Duration) {
    let host = normalize_rate_host(host);
    if host.is_empty() {
        return;
    }
    let mut limiter = lock();
    if d.is_zero() {
        limiter.intervals.remove(&host);
        return;
    }
    limiter.intervals.insert(host, d);
}

pub fn set_rate_limiting_enabled(enabled: bool) {
    lock().enabled = enabled;
}

#[doc(hidden)]
pub fn reset_rate_limiter() {
    lock().gates.clear();
}

pub fn normalize_rate_host(h: &str) -> String {
    let h = h.trim();
    if h.is_empty() {
        return String::new();
    }
    let h = split_host_port(h).map_or(h, |(host, _port)| host);
    h.strip_suffix('.').unwrap_or(h).to_lowercase()
}

fn split_host_port(h: &str) -> Option<(&str, &str)> {
    if let Some(rest) = h.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        return after.strip_prefix(':').map(|port| (host, port));
    }
    let (host, port) = h.rsplit_once(':')?;
    if host.contains(':') {
        return None;
    }
    Some((host, port))
}

fn gate_for_host(limiter: &mut Limiter, host: &str) -> Gate {
    Arc::clone(limiter.gates.entry(host.to_string()).or_default())
}

pub fn wait_for_host(cancel: &Cancel, host: &str) -> Result<(), CancelError> {
    let host = normalize_rate_host(host);
    if host.is_empty() {
        return Ok(());
    }
    let (interval, gate) = {
        let mut limiter = lock();
        if !limiter.enabled {
            return Ok(());
        }
        let interval = limiter
            .intervals
            .get(&host)
            .copied()
            .unwrap_or(Duration::ZERO);
        if interval.is_zero() {
            return Ok(());
        }
        (interval, gate_for_host(&mut limiter, &host))
    };
    let mut last = gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(previous) = *last {
        let elapsed = previous.elapsed();
        if elapsed < interval {
            cancel.wait(interval - elapsed)?;
        }
    }
    *last = Some(Instant::now());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_host_strips_port_brackets_and_dot() {
        assert_eq!(normalize_rate_host("API.TVmaze.com:443"), "api.tvmaze.com");
        assert_eq!(normalize_rate_host("[::1]:8080"), "::1");
        assert_eq!(normalize_rate_host("Example.COM."), "example.com");
        assert_eq!(normalize_rate_host("  example.com:80  "), "example.com");
        assert_eq!(normalize_rate_host("[::1]"), "[::1]");
        assert_eq!(normalize_rate_host("::1"), "::1");
        assert_eq!(normalize_rate_host(":8080"), "");
    }

    #[test]
    fn split_host_port_matches_net_split_host_port() {
        assert_eq!(
            split_host_port("example.com:80"),
            Some(("example.com", "80"))
        );
        assert_eq!(split_host_port("example.com"), None);
        assert_eq!(split_host_port("[::1]:80"), Some(("::1", "80")));
        assert_eq!(split_host_port("[::1]"), None);
        assert_eq!(split_host_port("a:b:c"), None);
        assert_eq!(split_host_port(":80"), Some(("", "80")));
    }
}
