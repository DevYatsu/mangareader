//! In-memory sliding-window rate limiting and client IP resolution.
//!
//! State lives in process memory: a restart forgets it, which is acceptable
//! for a single-instance self-hosted app (YAGNI on a shared store).

use std::collections::HashMap;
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
}
