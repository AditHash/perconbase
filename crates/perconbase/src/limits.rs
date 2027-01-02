//! Request limits for one server process. They start fresh on restart and are not a
//! spending cap.

use std::{
    collections::HashMap,
    hash::Hash,
    sync::{Arc, Mutex},
    time::Instant,
};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

struct Bucket {
    tokens: f64,
    at: Instant,
}

/// Allows `per_minute` requests per key on average, and up to `burst` at once.
pub struct RateLimiter<K> {
    per_second: f64,
    burst: f64,
    max_keys: usize,
    buckets: Mutex<HashMap<K, Bucket>>,
}

impl<K: Hash + Eq + Clone> RateLimiter<K> {
    pub fn new(per_minute: u32, burst: u32, max_keys: usize) -> Self {
        Self {
            per_second: f64::from(per_minute) / 60.0,
            burst: f64::from(burst),
            max_keys,
            buckets: Mutex::default(),
        }
    }

    pub fn allow(&self, key: &K) -> bool {
        self.allow_at(key, Instant::now())
    }

    fn allow_at(&self, key: &K, now: Instant) -> bool {
        let mut buckets = self.buckets.lock().expect("limiter lock poisoned");
        let refill = |b: &Bucket| {
            let elapsed = now.saturating_duration_since(b.at).as_secs_f64();
            (b.tokens + elapsed * self.per_second).min(self.burst)
        };
        if !buckets.contains_key(key) && buckets.len() >= self.max_keys {
            // A full bucket carries no information, so it can be forgotten.
            buckets.retain(|_, b| refill(b) < self.burst);
            if buckets.len() >= self.max_keys {
                return false;
            }
        }
        let b = buckets.entry(key.clone()).or_insert(Bucket {
            tokens: self.burst,
            at: now,
        });
        b.tokens = refill(b);
        b.at = now;
        if b.tokens < 1.0 {
            return false;
        }
        b.tokens -= 1.0;
        true
    }
}

/// Caps requests running at once, overall and per key. Keys must come from a bounded set.
pub struct Concurrency<K> {
    all: Arc<Semaphore>,
    per_key: usize,
    keys: Mutex<HashMap<K, Arc<Semaphore>>>,
}

pub struct Permit {
    _all: OwnedSemaphorePermit,
    _key: OwnedSemaphorePermit,
}

impl<K: Hash + Eq + Clone> Concurrency<K> {
    pub fn new(all: usize, per_key: usize) -> Self {
        Self {
            all: Arc::new(Semaphore::new(all)),
            per_key,
            keys: Mutex::default(),
        }
    }

    pub fn try_enter(&self, key: &K) -> Option<Permit> {
        let of_key = self
            .keys
            .lock()
            .expect("limiter lock poisoned")
            .entry(key.clone())
            .or_insert_with(|| Arc::new(Semaphore::new(self.per_key)))
            .clone();
        Some(Permit {
            _key: of_key.try_acquire_owned().ok()?,
            _all: self.all.clone().try_acquire_owned().ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn rate_limits_refill_and_stay_bounded() {
        let l = RateLimiter::new(60, 2, 2);
        let t = Instant::now();
        assert!(l.allow_at(&"a", t) && l.allow_at(&"a", t));
        assert!(!l.allow_at(&"a", t));
        assert!(l.allow_at(&"a", t + Duration::from_secs(1)));
        assert!(l.allow_at(&"b", t + Duration::from_secs(1)));
        // Both keys are in use, so a third is refused until one is idle again.
        assert!(!l.allow_at(&"c", t + Duration::from_secs(1)));
        assert!(l.allow_at(&"c", t + Duration::from_secs(60)));
    }

    #[test]
    fn concurrency_is_capped_per_key_and_overall() {
        let c = Concurrency::new(3, 2);
        let a = (c.try_enter(&1), c.try_enter(&1));
        assert!(a.0.is_some() && a.1.is_some());
        assert!(c.try_enter(&1).is_none());
        let b = c.try_enter(&2);
        assert!(b.is_some() && c.try_enter(&2).is_none());
        drop(a);
        assert!(c.try_enter(&2).is_some());
    }
}
