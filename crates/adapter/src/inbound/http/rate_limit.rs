//! Sliding-window rate limits for the login and register forms (ADR 0009).
//!
//! In memory, like the queue lock and the event broadcaster: limits reset on
//! restart and assume one server process.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;

use crate::state::AppState;

/// Allows `limit` hits per key within any `window`.
pub struct RateLimiter {
    limit: usize,
    window: Duration,
    hits: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl RateLimiter {
    pub fn new(limit: usize, window: Duration) -> Self {
        Self {
            limit,
            window,
            hits: Mutex::new(HashMap::new()),
        }
    }

    /// `Err(wait)` when the key has used its allowance; `wait` is how long
    /// until the oldest hit leaves the window.
    pub fn check(&self, key: &str) -> Result<(), Duration> {
        self.check_at(key, Instant::now())
    }

    pub fn record(&self, key: &str) {
        self.record_at(key, Instant::now());
    }

    pub fn clear(&self, key: &str) {
        self.hits.lock().expect("rate limit lock").remove(key);
    }

    /// Forget keys whose hits have all expired, so memory tracks recent
    /// activity rather than every address ever seen.
    pub fn sweep(&self) {
        let now = Instant::now();
        self.hits
            .lock()
            .expect("rate limit lock")
            .retain(|_, hits| hits.back().is_some_and(|t| now - *t < self.window));
    }

    fn check_at(&self, key: &str, now: Instant) -> Result<(), Duration> {
        let mut map = self.hits.lock().expect("rate limit lock");
        let Some(hits) = map.get_mut(key) else {
            return Ok(());
        };
        while hits.front().is_some_and(|t| now - *t >= self.window) {
            hits.pop_front();
        }
        match hits.front() {
            Some(oldest) if hits.len() >= self.limit => Err(self.window - (now - *oldest)),
            _ => Ok(()),
        }
    }

    fn record_at(&self, key: &str, now: Instant) {
        let mut map = self.hits.lock().expect("rate limit lock");
        let hits = map.entry(key.to_string()).or_default();
        hits.push_back(now);
        // Only the newest `limit` hits matter.
        while hits.len() > self.limit {
            hits.pop_front();
        }
    }
}

/// The limits on the auth forms.
pub struct AuthLimits {
    /// Failed logins per client address: generous, as players may share a NAT.
    pub login_per_ip: RateLimiter,
    /// Failed logins per email, against guessing one account's password from
    /// many addresses.
    pub login_per_email: RateLimiter,
    /// Registrations attempted per client address.
    pub register_per_ip: RateLimiter,
}

impl AuthLimits {
    pub fn new() -> Self {
        const MINUTE: Duration = Duration::from_secs(60);
        Self {
            login_per_ip: RateLimiter::new(20, 15 * MINUTE),
            login_per_email: RateLimiter::new(10, 15 * MINUTE),
            register_per_ip: RateLimiter::new(10, 60 * MINUTE),
        }
    }

    pub fn sweep(&self) {
        self.login_per_ip.sweep();
        self.login_per_email.sweep();
        self.register_per_ip.sweep();
    }
}

impl Default for AuthLimits {
    fn default() -> Self {
        Self::new()
    }
}

/// The address of the client, for rate limiting.
///
/// Behind `TRUSTED_PROXY_HOPS` reverse proxies that each append the address
/// they received from to `X-Forwarded-For`, the client is that many entries
/// from the end; entries before it are whatever the client sent and can't be
/// trusted.
pub struct ClientIp(pub IpAddr);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(addr)| addr.ip())
            .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let forwarded = parts
            .headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok());
        Ok(ClientIp(client_ip(
            peer,
            forwarded,
            state.trusted_proxy_hops,
        )))
    }
}

fn client_ip(peer: IpAddr, forwarded_for: Option<&str>, hops: usize) -> IpAddr {
    if hops == 0 {
        return peer;
    }
    let Some(list) = forwarded_for else {
        return peer;
    };
    let entries: Vec<&str> = list.split(',').map(str::trim).collect();
    entries
        .len()
        .checked_sub(hops)
        .and_then(|i| entries[i].parse().ok())
        .unwrap_or(peer)
}

/// "Try again in N minutes" text for a wait.
pub fn retry_message(wait: Duration) -> String {
    let minutes = wait.as_secs().div_ceil(60).max(1);
    let unit = if minutes == 1 { "minute" } else { "minutes" };
    format!("Too many attempts. Try again in {minutes} {unit}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_within_a_sliding_window() {
        let rl = RateLimiter::new(2, Duration::from_secs(60));
        let t0 = Instant::now();
        assert!(rl.check_at("a", t0).is_ok());
        rl.record_at("a", t0);
        rl.record_at("a", t0 + Duration::from_secs(10));
        assert_eq!(
            rl.check_at("a", t0 + Duration::from_secs(20)),
            Err(Duration::from_secs(40))
        );
        // Other keys are independent.
        assert!(rl.check_at("b", t0).is_ok());
        // The first hit expires and frees one slot.
        assert!(rl.check_at("a", t0 + Duration::from_secs(60)).is_ok());

        rl.clear("a");
        assert!(rl.check_at("a", t0 + Duration::from_secs(20)).is_ok());
    }

    #[test]
    fn sweep_forgets_expired_keys() {
        let rl = RateLimiter::new(1, Duration::from_millis(1));
        rl.record("a");
        std::thread::sleep(Duration::from_millis(5));
        rl.sweep();
        assert!(rl.hits.lock().unwrap().is_empty());
    }

    #[test]
    fn client_ip_trusts_only_proxy_appended_entries() {
        let peer: IpAddr = "10.0.0.1".parse().unwrap();
        let xff = Some("6.6.6.6, 203.0.113.7");
        assert_eq!(client_ip(peer, xff, 0), peer);
        assert_eq!(
            client_ip(peer, xff, 1),
            "203.0.113.7".parse::<IpAddr>().unwrap()
        );
        assert_eq!(
            client_ip(peer, xff, 2),
            "6.6.6.6".parse::<IpAddr>().unwrap()
        );
        // Fewer entries than proxies, or garbage: fall back to the peer.
        assert_eq!(client_ip(peer, xff, 3), peer);
        assert_eq!(client_ip(peer, Some("junk"), 1), peer);
        assert_eq!(client_ip(peer, None, 1), peer);
    }

    #[test]
    fn retry_message_rounds_up() {
        assert_eq!(
            retry_message(Duration::from_secs(5)),
            "Too many attempts. Try again in 1 minute."
        );
        assert_eq!(
            retry_message(Duration::from_secs(61)),
            "Too many attempts. Try again in 2 minutes."
        );
    }
}
