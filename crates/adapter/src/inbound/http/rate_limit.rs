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
use poe_queue_domain::user::value::{normalize_email, MAX_EMAIL_LEN};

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

    /// Count a hit now, before the work it limits, so parallel requests can't
    /// all pass on the same allowance. `Err(wait)` when the key has used its
    /// allowance; `wait` is how long until the oldest hit leaves the window.
    pub fn reserve(&self, key: &str) -> Result<Hit, Duration> {
        self.reserve_at(key, Instant::now())
    }

    /// Take back a hit that turned out not to count.
    pub fn release(&self, key: &str, hit: Hit) {
        let mut map = self.hits.lock().expect("rate limit lock");
        let Some(hits) = map.get_mut(key) else {
            return;
        };
        if let Some(i) = hits.iter().position(|t| *t == hit.0) {
            hits.remove(i);
        }
        if hits.is_empty() {
            map.remove(key);
        }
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

    fn reserve_at(&self, key: &str, now: Instant) -> Result<Hit, Duration> {
        let mut map = self.hits.lock().expect("rate limit lock");
        let hits = map.entry(key.to_string()).or_default();
        while hits.front().is_some_and(|t| now - *t >= self.window) {
            hits.pop_front();
        }
        match hits.front() {
            Some(oldest) if hits.len() >= self.limit => Err(self.window - (now - *oldest)),
            _ => {
                hits.push_back(now);
                Ok(Hit(now))
            }
        }
    }
}

/// A counted hit, to `release` if it shouldn't count after all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit(Instant);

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

    /// Count a login against both limits until its outcome is known.
    pub fn reserve_login(&self, ip: IpAddr, email: &str) -> Result<LoginAttempt<'_>, Duration> {
        let ip_key = ip.to_string();
        // Cut to what a valid email can hold, as keys stay in memory.
        let email_key: String = normalize_email(email).chars().take(MAX_EMAIL_LEN).collect();
        let by_ip = self.login_per_ip.reserve(&ip_key);
        let by_email = self.login_per_email.reserve(&email_key);
        match (by_ip, by_email) {
            (Ok(ip_hit), Ok(email_hit)) => Ok(LoginAttempt {
                limits: self,
                ip_key,
                ip_hit,
                email_key,
                email_hit,
            }),
            (Ok(hit), Err(wait)) => {
                self.login_per_ip.release(&ip_key, hit);
                Err(wait)
            }
            (Err(wait), Ok(hit)) => {
                self.login_per_email.release(&email_key, hit);
                Err(wait)
            }
            (Err(a), Err(b)) => Err(a.max(b)),
        }
    }

    pub fn sweep(&self) {
        self.login_per_ip.sweep();
        self.login_per_email.sweep();
        self.register_per_ip.sweep();
    }
}

/// A login in progress. Dropping it leaves it counted as a failure, which
/// includes clients that hang up before the answer.
pub struct LoginAttempt<'a> {
    limits: &'a AuthLimits,
    ip_key: String,
    ip_hit: Hit,
    email_key: String,
    email_hit: Hit,
}

impl LoginAttempt<'_> {
    /// The password was right: forget the email's earlier failures too.
    pub fn succeeded(self) {
        self.limits.login_per_ip.release(&self.ip_key, self.ip_hit);
        self.limits.login_per_email.clear(&self.email_key);
    }

    /// The password was never checked.
    pub fn not_counted(self) {
        self.limits.login_per_ip.release(&self.ip_key, self.ip_hit);
        self.limits
            .login_per_email
            .release(&self.email_key, self.email_hit);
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
        assert!(rl.reserve_at("a", t0).is_ok());
        assert!(rl.reserve_at("a", t0 + Duration::from_secs(10)).is_ok());
        assert_eq!(
            rl.reserve_at("a", t0 + Duration::from_secs(20)),
            Err(Duration::from_secs(40))
        );
        // Other keys are independent.
        assert!(rl.reserve_at("b", t0).is_ok());
        // The first hit expires and frees one slot.
        assert!(rl.reserve_at("a", t0 + Duration::from_secs(60)).is_ok());
        assert!(rl.reserve_at("a", t0 + Duration::from_secs(60)).is_err());

        rl.clear("a");
        assert!(rl.reserve_at("a", t0 + Duration::from_secs(60)).is_ok());
    }

    #[test]
    fn released_hits_free_their_slot() {
        let rl = RateLimiter::new(1, Duration::from_secs(60));
        let hit = rl.reserve("a").unwrap();
        assert!(rl.reserve("a").is_err());
        rl.release("a", hit);
        assert!(rl.hits.lock().unwrap().is_empty());
        assert!(rl.reserve("a").is_ok());
    }

    #[test]
    fn only_failed_logins_stay_counted() {
        let limits = AuthLimits::new();
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        for _ in 0..9 {
            drop(limits.reserve_login(ip, "a@example.test").unwrap());
        }
        for _ in 0..20 {
            limits
                .reserve_login(ip, "a@example.test")
                .unwrap()
                .not_counted();
        }
        drop(limits.reserve_login(ip, "a@example.test").unwrap());
        assert!(limits.reserve_login(ip, "a@example.test").is_err());
        // Spelled differently, it is still the same account.
        assert!(limits.reserve_login(ip, " A@Example.test").is_err());

        // Refusals for one email don't use up the address's allowance.
        for _ in 0..20 {
            limits
                .reserve_login(ip, "b@example.test")
                .unwrap()
                .succeeded();
        }
    }

    #[test]
    fn email_keys_are_bounded() {
        let limits = AuthLimits::new();
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        drop(limits.reserve_login(ip, &"a".repeat(1_000_000)).unwrap());
        let hits = limits.login_per_email.hits.lock().unwrap();
        assert!(hits.keys().all(|k| k.len() <= MAX_EMAIL_LEN));
    }

    #[test]
    fn sweep_forgets_expired_keys() {
        let rl = RateLimiter::new(1, Duration::from_millis(1));
        rl.reserve("a").unwrap();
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
