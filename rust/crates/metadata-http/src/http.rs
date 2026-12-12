use std::fmt;
use std::io::{self, Read};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use serde::de::DeserializeOwned;
use ureq::Body;
use ureq::http::{Response, StatusCode, Uri};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::cancel::{Cancel, CancelError};
use crate::ratelimit::wait_for_host;

pub const METADATA_USER_AGENT: &str = "potflix-metadata/1.0";
pub const ACCEPT_JSON: &str = "application/json";
pub const CONTENT_TYPE_JSON: &str = "application/json";
pub const MAX_BODY_BYTES: u64 = 4 << 20;
pub const MAX_RETRY_WAIT: Duration = Duration::from_secs(10);
pub const MAX_429_RETRIES: u32 = 3;
const MAX_TRANSIENT_RETRIES: u32 = 2;
pub const MAX_REDIRECT_HOPS: u32 = 5;
pub const RETRY_BASE_DELAY: Duration = Duration::from_millis(200);
pub const RETRY_JITTER_CAP: Duration = Duration::from_millis(100);
pub const DRAIN_BODY_CAP: u64 = 512 << 10;
const CLOSE_DRAIN_BYTES: u64 = 64 << 10;
pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug)]
pub enum Error {
    Cancelled(CancelError),
    Url(String),
    Encode(serde_json::Error),
    Transport(ureq::Error),
    Status(StatusCode),
    RedirectBlocked,
    Decode(serde_json::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Cancelled(reason) => write!(f, "metadata: {reason}"),
            Error::Url(reason) => write!(f, "metadata: invalid request URL: {reason}"),
            Error::Encode(err) => write!(f, "metadata: encode request: {err}"),
            Error::Transport(err) => write!(f, "metadata: request failed: {err}"),
            Error::Status(status) => {
                write!(f, "metadata: unexpected HTTP status {status}")
            }
            Error::RedirectBlocked => write!(f, "metadata: redirect blocked"),
            Error::Decode(err) => write!(f, "metadata: decode response: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Cancelled(reason) => Some(reason),
            Error::Encode(err) | Error::Decode(err) => Some(err),
            Error::Transport(err) => Some(err),
            Error::Url(_) | Error::Status(_) | Error::RedirectBlocked => None,
        }
    }
}

pub(crate) type RedirectGuard = Arc<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct HttpClient {
    agent: ureq::Agent,
    timeout: Duration,
    redirect_guard: Option<RedirectGuard>,
}

impl fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpClient")
            .field("timeout", &self.timeout)
            .field("redirect_guard", &self.redirect_guard.is_some())
            .finish_non_exhaustive()
    }
}

fn build_agent(timeout: Duration, max_redirects: u32) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(max_redirects)
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .http_status_as_error(false)
        .build()
        .into()
}

impl HttpClient {
    pub fn new(timeout: Duration) -> Self {
        let timeout = if timeout.is_zero() {
            DEFAULT_HTTP_TIMEOUT
        } else {
            timeout
        };
        HttpClient {
            agent: build_agent(timeout, 10),
            timeout,
            redirect_guard: None,
        }
    }

    pub fn with_redirect_guard<F>(self, guard: F) -> Self
    where
        F: Fn(&str) -> bool + Send + Sync + 'static,
    {
        HttpClient {
            agent: build_agent(self.timeout, 0),
            timeout: self.timeout,
            redirect_guard: Some(Arc::new(guard)),
        }
    }

    pub fn get(&self, cancel: &Cancel, url: &str) -> Result<Response<Body>, Error> {
        self.fetch(cancel, url, None, "", true)
    }

    pub fn get_with_accept(
        &self,
        cancel: &Cancel,
        url: &str,
        accept: &str,
    ) -> Result<Response<Body>, Error> {
        self.fetch(cancel, url, None, accept, true)
    }

    pub fn post_json<T: Serialize>(
        &self,
        cancel: &Cancel,
        url: &str,
        payload: &T,
    ) -> Result<Response<Body>, Error> {
        let body = serde_json::to_vec(payload).map_err(Error::Encode)?;
        self.fetch(cancel, url, Some(body), "", false)
    }

    pub fn post_json_idempotent<T: Serialize>(
        &self,
        cancel: &Cancel,
        url: &str,
        payload: &T,
    ) -> Result<Response<Body>, Error> {
        let body = serde_json::to_vec(payload).map_err(Error::Encode)?;
        self.fetch(cancel, url, Some(body), "", true)
    }

    fn fetch(
        &self,
        cancel: &Cancel,
        url: &str,
        payload: Option<Vec<u8>>,
        accept: &str,
        idempotent: bool,
    ) -> Result<Response<Body>, Error> {
        let uri: Uri = url
            .parse()
            .map_err(|err: ureq::http::uri::InvalidUri| Error::Url(err.to_string()))?;
        let started = Instant::now();
        let mut attempt: u32 = 0;
        let mut transient_attempt: u32 = 0;
        loop {
            let response = match self.attempt(cancel, &uri, payload.as_deref(), accept) {
                Ok(response) => response,
                Err(Error::Transport(err))
                    if idempotent && transient_attempt < MAX_TRANSIENT_RETRIES =>
                {
                    let remaining = self.timeout.saturating_sub(started.elapsed());
                    if remaining.is_zero() {
                        return Err(Error::Transport(err));
                    }
                    let wait = retry_wait_for_attempt(Duration::ZERO, transient_attempt);
                    cancel.wait(wait.min(remaining)).map_err(Error::Cancelled)?;
                    transient_attempt += 1;
                    continue;
                }
                Err(err) => return Err(err),
            };
            if response.status().as_u16() == StatusCode::TOO_MANY_REQUESTS.as_u16() {
                if !idempotent || attempt >= MAX_429_RETRIES {
                    return Ok(response);
                }
                let retry_after = response
                    .headers()
                    .get("Retry-After")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default();
                let server_wait = parse_retry_after(retry_after, SystemTime::now());
                let wait = retry_wait_for_attempt(server_wait, attempt);
                let remaining = self.timeout.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Ok(response);
                }
                drain_and_close(response);
                cancel.wait(wait.min(remaining)).map_err(Error::Cancelled)?;
                attempt += 1;
                continue;
            }
            if response.status().is_server_error()
                && idempotent
                && transient_attempt < MAX_TRANSIENT_RETRIES
            {
                let retry_after = response
                    .headers()
                    .get("Retry-After")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default();
                let server_wait = parse_retry_after(retry_after, SystemTime::now());
                let wait = retry_wait_for_attempt(server_wait, transient_attempt);
                let remaining = self.timeout.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Ok(response);
                }
                drain_and_close(response);
                cancel.wait(wait.min(remaining)).map_err(Error::Cancelled)?;
                transient_attempt += 1;
                continue;
            }
            return Ok(response);
        }
    }

    fn attempt(
        &self,
        cancel: &Cancel,
        uri: &Uri,
        payload: Option<&[u8]>,
        accept: &str,
    ) -> Result<Response<Body>, Error> {
        let accept = if accept.is_empty() {
            ACCEPT_JSON
        } else {
            accept
        };
        let mut uri = uri.clone();
        let mut body: Option<Vec<u8>> = payload.map(<[u8]>::to_vec);
        let mut hops: u32 = 0;
        loop {
            wait_for_host(cancel, uri.host().unwrap_or_default()).map_err(Error::Cancelled)?;
            if let Some(reason) = cancel.err() {
                return Err(Error::Cancelled(reason));
            }
            let result = match body.as_deref() {
                Some(bytes) => self
                    .agent
                    .post(uri.clone())
                    .header("User-Agent", METADATA_USER_AGENT)
                    .header("Accept", accept)
                    .header("Content-Type", CONTENT_TYPE_JSON)
                    .send(bytes),
                None => self
                    .agent
                    .get(uri.clone())
                    .header("User-Agent", METADATA_USER_AGENT)
                    .header("Accept", accept)
                    .call(),
            };
            let response = result.map_err(Error::Transport)?;
            let Some(guard) = &self.redirect_guard else {
                return Ok(response);
            };
            let status = response.status();
            if !is_followable_redirect(status) {
                return Ok(response);
            }
            let Some(location) = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
            else {
                return Ok(response);
            };
            if hops >= MAX_REDIRECT_HOPS {
                drain_and_close(response);
                return Err(Error::RedirectBlocked);
            }
            let next = resolve_redirect(&uri, &location)?;
            if !guard(&next.to_string()) {
                drain_and_close(response);
                return Err(Error::RedirectBlocked);
            }
            drain_and_close(response);
            if status.as_u16() == 303 || (matches!(status.as_u16(), 301 | 302) && body.is_some()) {
                body = None;
            }
            uri = next;
            hops += 1;
        }
    }
}

fn is_followable_redirect(status: StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

fn resolve_redirect(base: &Uri, location: &str) -> Result<Uri, Error> {
    let location = location.trim();
    if location.is_empty() || location.chars().any(char::is_control) {
        return Err(Error::Url("empty redirect Location".to_string()));
    }
    let url_err = |err: ureq::http::uri::InvalidUri| Error::Url(err.to_string());
    if has_scheme(location) {
        return location.parse().map_err(url_err);
    }
    let scheme = base.scheme_str().unwrap_or("http");
    let authority = base
        .authority()
        .map(|authority| authority.as_str())
        .unwrap_or_default();
    let path = base.path();
    let resolved = if let Some(rest) = location.strip_prefix("//") {
        format!("{scheme}://{rest}")
    } else if location.starts_with('/') {
        format!("{scheme}://{authority}{location}")
    } else if location.starts_with('?') {
        let base_path = if path.is_empty() { "/" } else { path };
        format!("{scheme}://{authority}{base_path}{location}")
    } else if location.starts_with('#') {
        return Ok(base.clone());
    } else {
        let dir = match path.rfind('/') {
            Some(index) => &path[..=index],
            None => "/",
        };
        format!("{scheme}://{authority}{dir}{location}")
    };
    resolved.parse().map_err(url_err)
}

fn has_scheme(value: &str) -> bool {
    let Some(colon) = value.find(':') else {
        return false;
    };
    let first_separator = value.find(['/', '?', '#']).unwrap_or(usize::MAX);
    if colon == 0 || colon > first_separator {
        return false;
    }
    let mut chars = value[..colon].chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() => {
            chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        }
        _ => false,
    }
}

pub fn backoff_for_attempt(attempt: u32) -> Duration {
    let shift = attempt.min(6);
    RETRY_BASE_DELAY
        .saturating_mul(1 << shift)
        .min(MAX_RETRY_WAIT)
}

fn jitter_for_attempt(attempt: u32) -> Duration {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0x9E37_79B9, |elapsed| elapsed.subsec_nanos());
    let mixed = nanos
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add(attempt.wrapping_mul(0x85EB_CA6B));
    Duration::from_nanos((mixed % (RETRY_JITTER_CAP.as_nanos() as u32 + 1)) as u64)
}

pub fn compute_retry_wait(server_wait: Duration, attempt: u32, jitter: Duration) -> Duration {
    let jitter = jitter.min(RETRY_JITTER_CAP);
    let base = if server_wait.is_zero() {
        backoff_for_attempt(attempt)
    } else {
        server_wait.min(MAX_RETRY_WAIT)
    };
    (base + jitter).min(MAX_RETRY_WAIT + RETRY_JITTER_CAP)
}

pub fn retry_wait_for_attempt(server_wait: Duration, attempt: u32) -> Duration {
    compute_retry_wait(server_wait, attempt, jitter_for_attempt(attempt))
}

pub fn parse_retry_after(value: &str, now: SystemTime) -> Duration {
    let value = value.trim();
    if value.is_empty() {
        return Duration::ZERO;
    }
    if let Ok(secs) = value.parse::<i64>() {
        return if secs < 0 {
            Duration::ZERO
        } else {
            Duration::from_secs(secs as u64)
        };
    }
    if let Some(at) = parse_http_date(value)
        && let Ok(wait) = at.duration_since(now)
    {
        return wait;
    }
    Duration::ZERO
}

pub fn drain_and_close(response: Response<Body>) {
    let mut body = response.into_body();
    drain(&mut body, CLOSE_DRAIN_BYTES);
}

pub fn decode_capped<T: DeserializeOwned>(response: Response<Body>) -> Result<T, Error> {
    let status = response.status();
    let mut body = response.into_body();
    if !status.is_success() {
        drain(&mut body, CLOSE_DRAIN_BYTES);
        return Err(Error::Status(status));
    }
    let decoded = {
        let reader = body.as_reader().take(MAX_BODY_BYTES);
        let mut deserializer = serde_json::Deserializer::from_reader(reader);
        T::deserialize(&mut deserializer)
    };
    drain(&mut body, DRAIN_BODY_CAP);
    decoded.map_err(Error::Decode)
}

fn drain(body: &mut Body, cap: u64) {
    let mut reader = body.as_reader().take(cap);
    let _ = io::copy(&mut reader, &mut io::sink());
}

fn parse_http_date(value: &str) -> Option<SystemTime> {
    if !value.is_ascii() {
        return None;
    }
    let normalized = value.replace([',', '-'], " ");
    let fields: Vec<&str> = normalized.split_whitespace().collect();
    let (year, month, day, time) = match fields.as_slice() {
        [_weekday, day, month, year, time, zone] => {
            if !is_gmt(zone) {
                return None;
            }
            (*year, *month, *day, *time)
        }
        [_weekday, month, day, time, year] => (*year, *month, *day, *time),
        _ => return None,
    };

    let year: i64 = match year.len() {
        4 => year.parse().ok()?,
        2 => {
            let short: i64 = year.parse().ok()?;
            if short >= 69 {
                1900 + short
            } else {
                2000 + short
            }
        }
        _ => return None,
    };
    let month = month_number(month)?;
    let day: i64 = day.parse().ok()?;
    if !(1..=31).contains(&day) {
        return None;
    }
    let (hour, minute, second) = parse_clock(time)?;
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second;
    if secs < 0 {
        return None;
    }
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs as u64))
}

fn is_gmt(zone: &str) -> bool {
    zone.eq_ignore_ascii_case("GMT") || zone.eq_ignore_ascii_case("UTC")
}

fn month_number(name: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    MONTHS
        .iter()
        .position(|month| month.eq_ignore_ascii_case(name))
        .map(|index| index as i64 + 1)
}

fn parse_clock(time: &str) -> Option<(i64, i64, i64)> {
    let mut parts = time.split(':');
    let hour: i64 = parts.next()?.parse().ok()?;
    let minute: i64 = parts.next()?.parse().ok()?;
    let second: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=60).contains(&second) {
        return None;
    }
    Some((hour, minute, second))
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_seconds_dates_and_junk() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert_eq!(parse_retry_after("", now), Duration::ZERO);
        assert_eq!(parse_retry_after("   ", now), Duration::ZERO);
        assert_eq!(parse_retry_after("5", now), Duration::from_secs(5));
        assert_eq!(parse_retry_after(" 12 ", now), Duration::from_secs(12));
        assert_eq!(parse_retry_after("-3", now), Duration::ZERO);
        assert_eq!(parse_retry_after("soon", now), Duration::ZERO);
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        assert_eq!(
            parse_retry_after("Sun, 09 Sep 2001 01:46:40 GMT", at),
            Duration::ZERO
        );
        assert_eq!(
            parse_retry_after(
                "Sun, 09 Sep 2001 01:46:40 GMT",
                at - Duration::from_secs(30)
            ),
            Duration::from_secs(30)
        );
        assert_eq!(
            parse_retry_after(
                "Sunday, 09-Sep-01 01:46:40 GMT",
                at - Duration::from_secs(30)
            ),
            Duration::from_secs(30)
        );
        assert_eq!(
            parse_retry_after("Sun Sep  9 01:46:40 2001", at - Duration::from_secs(30)),
            Duration::from_secs(30)
        );
        assert_eq!(
            parse_retry_after(
                "Sun, 09 Sep 2001 01:46:40 PST",
                at - Duration::from_secs(30)
            ),
            Duration::ZERO
        );
    }

    #[test]
    fn backoff_doubles_per_attempt_and_caps() {
        assert_eq!(backoff_for_attempt(0), Duration::from_millis(200));
        assert_eq!(backoff_for_attempt(1), Duration::from_millis(400));
        assert_eq!(backoff_for_attempt(2), Duration::from_millis(800));
        assert_eq!(backoff_for_attempt(3), Duration::from_millis(1600));
        assert_eq!(backoff_for_attempt(100), MAX_RETRY_WAIT);
    }

    #[test]
    fn compute_retry_wait_honors_retry_after_and_caps() {
        let jitter = Duration::from_millis(50);
        assert_eq!(
            compute_retry_wait(Duration::ZERO, 0, jitter),
            Duration::from_millis(250)
        );
        assert_eq!(
            compute_retry_wait(Duration::ZERO, 1, jitter),
            Duration::from_millis(450)
        );
        assert_eq!(
            compute_retry_wait(Duration::from_secs(2), 0, jitter),
            Duration::from_millis(2050)
        );
        assert_eq!(
            compute_retry_wait(Duration::from_secs(3600), 0, jitter),
            MAX_RETRY_WAIT + jitter
        );
        assert_eq!(
            compute_retry_wait(Duration::ZERO, 100, jitter),
            MAX_RETRY_WAIT + jitter
        );
        assert_eq!(
            compute_retry_wait(Duration::ZERO, 0, Duration::from_secs(60)),
            RETRY_BASE_DELAY + RETRY_JITTER_CAP
        );
    }

    #[test]
    fn retry_wait_for_attempt_stays_in_bounds() {
        for attempt in 0..=MAX_429_RETRIES {
            let wait = retry_wait_for_attempt(Duration::ZERO, attempt);
            let base = backoff_for_attempt(attempt);
            assert!(
                wait >= base,
                "attempt {attempt}: {wait:?} must carry the {base:?} backoff floor"
            );
            assert!(
                wait <= base + RETRY_JITTER_CAP,
                "attempt {attempt}: {wait:?} must not exceed backoff + jitter"
            );
        }
        let honoring = retry_wait_for_attempt(Duration::from_secs(3), 0);
        assert!(
            honoring >= Duration::from_secs(3)
                && honoring <= Duration::from_secs(3) + RETRY_JITTER_CAP,
            "a 3 s Retry-After must be honored plus jitter, got {honoring:?}"
        );
    }
}
