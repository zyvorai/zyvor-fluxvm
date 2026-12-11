// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Firecracker-style token-bucket rate limiter for virtio blk/net.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

pub struct RateLimiter {
    inner: Mutex<Inner>,
    /// Set when `consume` refused a request, so the device can retry it later
    /// (a refused request is not re-announced by the guest).
    denied: AtomicBool,
}

struct Inner {
    capacity: u64,
    tokens: f64,
    refill_per_sec: f64,
    last: Instant,
}

impl RateLimiter {
    /// `mbit_limit == 0` means unlimited.
    pub fn from_mbit(mbit_limit: u32) -> Self {
        if mbit_limit == 0 {
            return Self::unlimited();
        }
        let bytes_per_sec = (mbit_limit as u64) * 1_000_000 / 8;
        Self {
            inner: Mutex::new(Inner {
                capacity: bytes_per_sec,
                tokens: bytes_per_sec as f64,
                refill_per_sec: bytes_per_sec as f64,
                last: Instant::now(),
            }),
            denied: AtomicBool::new(false),
        }
    }

    /// Change the limit of a running limiter (`0` = unlimited). Tokens already
    /// banked are capped to the new burst size.
    pub fn set_mbit(&self, mbit_limit: u32) {
        let mut g = self.inner.lock().unwrap();
        if mbit_limit == 0 {
            g.capacity = u64::MAX;
            g.tokens = f64::MAX;
            g.refill_per_sec = 0.0;
        } else {
            let bytes_per_sec = (mbit_limit as u64) * 1_000_000 / 8;
            g.capacity = bytes_per_sec;
            g.tokens = g.tokens.min(bytes_per_sec as f64);
            g.refill_per_sec = bytes_per_sec as f64;
        }
        g.last = Instant::now();
    }

    pub fn unlimited() -> Self {
        Self {
            inner: Mutex::new(Inner {
                capacity: u64::MAX,
                tokens: f64::MAX,
                refill_per_sec: 0.0,
                last: Instant::now(),
            }),
            denied: AtomicBool::new(false),
        }
    }

    pub fn consume(&self, bytes: u64) -> bool {
        let mut g = self.inner.lock().unwrap();
        if g.capacity == u64::MAX {
            return true;
        }
        let now = Instant::now();
        let elapsed = now.duration_since(g.last).as_secs_f64();
        g.last = now;
        g.tokens = (g.tokens + elapsed * g.refill_per_sec).min(g.capacity as f64);
        // A request bigger than the whole bucket could never pass; let it through
        // once the bucket is full and take the excess as debt that later requests
        // repay, so the average rate still holds.
        let needed = (bytes as f64).min(g.capacity as f64);
        if g.tokens >= needed {
            g.tokens -= bytes as f64;
            true
        } else {
            self.denied.store(true, Ordering::Relaxed);
            false
        }
    }

    /// Ask for another pass without a refusal (work was left behind).
    pub fn mark_denied(&self) {
        self.denied.store(true, Ordering::Relaxed);
    }

    /// Whether a request was refused since the last call; clears the flag.
    pub fn take_denied(&self) -> bool {
        self.denied.swap(false, Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_mbit_turns_an_unlimited_limiter_into_a_limited_one_and_back() {
        let l = RateLimiter::unlimited();
        assert!(l.consume(u64::MAX / 2));
        l.set_mbit(8); // 1_000_000 bytes per second
        assert!(l.consume(900_000));
        assert!(!l.consume(500_000), "only 100_000 left");
        assert!(l.take_denied(), "the refusal is recorded");
        assert!(!l.take_denied(), "and cleared by reading it");
        l.set_mbit(0);
        assert!(l.consume(u64::MAX / 2), "unlimited again");
    }

    #[test]
    fn set_mbit_caps_banked_tokens_to_the_new_burst() {
        let l = RateLimiter::from_mbit(80); // a 10_000_000 byte bucket, full
        l.set_mbit(8);
        assert!(l.inner.lock().unwrap().tokens <= 1_000_000.0);
        assert!(l.consume(900_000));
        assert!(!l.consume(200_000), "the bucket only holds 1_000_000");
    }

    #[test]
    fn set_mbit_raising_the_limit_does_not_invent_tokens() {
        let l = RateLimiter::from_mbit(8);
        assert!(l.consume(1_000_000), "drain the bucket");
        l.set_mbit(80);
        let g = l.inner.lock().unwrap();
        assert_eq!(g.capacity, 10_000_000);
        assert!(g.tokens < 1_000.0, "tokens {}", g.tokens);
    }

    #[test]
    fn a_request_larger_than_the_bucket_passes_once_and_leaves_debt() {
        let l = RateLimiter::from_mbit(8); // bucket of 1_000_000 bytes, full
        assert!(l.consume(3_000_000), "oversized, bucket full");
        assert!(!l.consume(1), "in debt: nothing else passes yet");
        assert!(l.take_denied());
        assert!(l.inner.lock().unwrap().tokens < -1_900_000.0);
    }
}
