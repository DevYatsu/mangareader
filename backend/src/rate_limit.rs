//! In-memory sliding-window rate limiting and client IP resolution.
//!
//! State lives in process memory: a restart forgets it, which is acceptable
//! for a single-instance self-hosted app (YAGNI on a shared store).

use axum::{extract::FromRequestParts, http::request::Parts};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Above this many tracked keys, stale keys are swept on the next check, so
/// memory stays bounded under a flood of distinct addresses.
const SWEEP_THRESHOLD: usize = 10_000;

#[derive(Default)]
pub struct RateLimiter {
    hits: Mutex<HashMap<String, Vec<Instant>>>,
}

impl RateLimiter {
    /// Record a hit for `key` and return whether it stays within `limit`
    /// hits per `window`. A refused hit is not recorded, so a blocked caller
    /// recovers as soon as old hits age out.
    pub fn allow(&self, key: &str, limit: usize, window: Duration) -> bool {
        self.allow_at(key, limit, window, Instant::now())
    }

    /// Non-recording check: is `key` currently within `limit` hits per
    /// `window`? Used when a hit should only count on a specific outcome
    /// (e.g. a failed sign-in), not on every request.
    pub fn check(&self, key: &str, limit: usize, window: Duration) -> bool {
        let now = Instant::now();
        let hits = self.hits.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = hits.get(key) else {
            return true;
        };
        entry
            .iter()
            .filter(|t| now.duration_since(**t) < window)
            .count()
            < limit
    }

    fn allow_at(&self, key: &str, limit: usize, window: Duration, now: Instant) -> bool {
        let mut hits = self.hits.lock().unwrap_or_else(|e| e.into_inner());
        if hits.len() > SWEEP_THRESHOLD {
            hits.retain(|_, v| v.iter().any(|t| now.duration_since(*t) < window));
        }
        let entry = hits.entry(key.to_string()).or_default();
        entry.retain(|t| now.duration_since(*t) < window);
        if entry.len() >= limit {
            return false;
        }
        entry.push(now);
        true
    }
}

/// How many clients' worth of hits one untrusted peer may forward.
const PEER_FACTOR: usize = 10;

/// The requesting client's address, for rate-limit keys.
///
/// The bundled frontend proxies every browser request, so the socket peer is
/// usually the frontend and the visitor is the last `X-Forwarded-For` entry.
/// That entry is only proven with `MANGAREAD_TRUST_PROXY=1`; without it a
/// visitor may forge it, so the peer is capped as well.
pub struct ClientIp {
    ip: String,
    untrusted_peer: Option<String>,
}

impl ClientIp {
    /// Record a hit for this client under `scope`; `false` when over `limit`.
    pub fn allow(&self, rl: &RateLimiter, scope: &str, limit: usize, window: Duration) -> bool {
        if !rl.allow(&format!("{scope}:ip:{}", self.ip), limit, window) {
            return false;
        }
        self.untrusted_peer.as_ref().is_none_or(|peer| {
            rl.allow(&format!("{scope}:peer:{peer}"), limit * PEER_FACTOR, window)
        })
    }

    fn resolve(peer: String, forwarded: Option<&str>, trust_proxy: bool) -> Self {
        // The last entry is the one the nearest proxy added; earlier ones are
        // whatever the client sent.
        let last = forwarded
            .and_then(|v| v.rsplit(',').next())
            .map(str::trim)
            .filter(|v| !v.is_empty());
        match last {
            Some(ip) => ClientIp {
                ip: ip.to_string(),
                untrusted_peer: (!trust_proxy).then_some(peer),
            },
            None => ClientIp {
                ip: peer,
                untrusted_peer: None,
            },
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<axum::extract::ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip().to_string())
            .unwrap_or_else(|| "unknown".to_string());
        let forwarded = parts
            .headers
            .get_all("x-forwarded-for")
            .iter()
            .next_back()
            .and_then(|v| v.to_str().ok());
        let trust = std::env::var("MANGAREAD_TRUST_PROXY").as_deref() == Ok("1");
        Ok(Self::resolve(peer, forwarded, trust))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_up_to_limit_then_recovers_after_window() {
        let rl = RateLimiter::default();
        let w = Duration::from_secs(3600);
        let t0 = Instant::now();
        assert!(rl.allow_at("k", 2, w, t0));
        assert!(rl.allow_at("k", 2, w, t0));
        assert!(!rl.allow_at("k", 2, w, t0));
        assert!(rl.allow_at("other", 2, w, t0), "keys are independent");
        assert!(rl.allow_at("k", 2, w, t0 + w), "old hits age out");
    }

    #[test]
    fn check_does_not_record() {
        let rl = RateLimiter::default();
        let w = Duration::from_secs(3600);
        assert!(rl.check("k", 2, w));
        assert!(rl.check("k", 2, w), "check does not consume quota");
        assert!(rl.allow("k", 2, w));
        assert!(rl.allow("k", 2, w));
        assert!(!rl.check("k", 2, w), "two recorded hits exhaust the limit");
    }

    #[test]
    fn visitors_behind_the_frontend_have_separate_limits() {
        let rl = RateLimiter::default();
        let w = Duration::from_secs(3600);
        let client = |xff| ClientIp::resolve("10.0.0.2".into(), Some(xff), false);
        assert!(client("1.1.1.1").allow(&rl, "s", 1, w));
        assert!(!client("1.1.1.1").allow(&rl, "s", 1, w));
        assert!(
            !client("9.9.9.9, 1.1.1.1").allow(&rl, "s", 1, w),
            "a client-sent prefix does not dodge the limit"
        );
        assert!(client("2.2.2.2").allow(&rl, "s", 1, w));
    }

    #[test]
    fn forged_addresses_are_capped_per_peer_unless_the_proxy_is_trusted() {
        let w = Duration::from_secs(3600);
        for (trust, expected) in [(false, PEER_FACTOR), (true, PEER_FACTOR + 5)] {
            let rl = RateLimiter::default();
            let passed = (0..PEER_FACTOR + 5)
                .filter(|i| {
                    ClientIp::resolve("10.0.0.2".into(), Some(&format!("1.1.1.{i}")), trust)
                        .allow(&rl, "s", 1, w)
                })
                .count();
            assert_eq!(passed, expected);
        }
    }
}
