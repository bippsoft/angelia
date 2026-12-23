//! Bounds on password checks, since each Argon2id run of ADR 0039 holds
//! 64 MiB for about 70 ms.
//!
//! [`PASSWORD_CHECKS`] runs may be in progress at once, so password hashing
//! holds at most 128 MiB. A request that finds every slot taken is refused at
//! once instead of queued, so a flood cannot build up waiting requests.
//!
//! Failed attempts drain two token buckets, one per client address and one for
//! the whole coordinator. Each attempt takes a token from both before any
//! hashing, and an attempt that succeeds gives them back. An attempt that finds
//! either bucket empty is refused without a hash. The client address is the
//! one [`super::client_address`] finds, so behind a proxy named in
//! `trustedProxies` each client has its own bucket. Behind any other proxy
//! every client shares the proxy's address, so the two buckets act as one.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Password checks that may run at once.
pub const PASSWORD_CHECKS: usize = 2;

/// Failed attempts one client address may make in a burst.
pub const ADDRESS_BURST: u32 = 5;
/// The time after which one client address may fail once more.
pub const ADDRESS_REFILL: Duration = Duration::from_secs(12);

/// Failed attempts every client together may make in a burst.
pub const GLOBAL_BURST: u32 = 20;
/// The time after which the coordinator accepts one more failed attempt.
pub const GLOBAL_REFILL: Duration = Duration::from_secs(3);

/// Client addresses tracked at once. Beyond this, only the global bucket
/// limits an address that is new.
pub const TRACKED_ADDRESSES: usize = 4096;

/// Why an attempt was refused before any password was checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Too many attempts failed. The client may retry after this long.
    RateLimited { retry_after: Duration },
    /// Every password check slot is in use.
    Busy,
}

/// A token bucket refilled continuously.
#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: f64,
    updated: Instant,
}

impl Bucket {
    fn full(burst: u32, now: Instant) -> Self {
        Self {
            tokens: f64::from(burst),
            updated: now,
        }
    }

    fn refill(&mut self, burst: u32, refill: Duration, now: Instant) {
        let elapsed = now.saturating_duration_since(self.updated);
        self.tokens =
            (self.tokens + elapsed.as_secs_f64() / refill.as_secs_f64()).min(f64::from(burst));
        self.updated = now;
    }

    fn is_full(&self, burst: u32) -> bool {
        self.tokens >= f64::from(burst)
    }

    /// The wait until one token is available, or `None` when one is now.
    fn wait(&self, refill: Duration) -> Option<Duration> {
        (self.tokens < 1.0).then(|| refill.mul_f64(1.0 - self.tokens))
    }
}

#[derive(Debug)]
struct Buckets {
    global: Bucket,
    addresses: HashMap<IpAddr, Bucket>,
}

/// The login limits of one server.
#[derive(Debug)]
pub struct LoginLimits {
    checks: Arc<Semaphore>,
    buckets: Mutex<Buckets>,
}

impl Default for LoginLimits {
    fn default() -> Self {
        Self::new()
    }
}

impl LoginLimits {
    pub fn new() -> Self {
        Self {
            checks: Arc::new(Semaphore::new(PASSWORD_CHECKS)),
            buckets: Mutex::new(Buckets {
                global: Bucket::full(GLOBAL_BURST, Instant::now()),
                addresses: HashMap::new(),
            }),
        }
    }

    /// Starts an attempt from `address`, taking a token from both buckets and
    /// a password check slot. Drop the attempt to count it as failed, or call
    /// [`Attempt::succeeded`] to give the tokens back.
    pub fn begin(&self, address: IpAddr, now: Instant) -> Result<Attempt<'_>, Refusal> {
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let Buckets { global, addresses } = &mut *buckets;
        global.refill(GLOBAL_BURST, GLOBAL_REFILL, now);
        if !addresses.contains_key(&address) && addresses.len() >= TRACKED_ADDRESSES {
            addresses.retain(|_, bucket| {
                bucket.refill(ADDRESS_BURST, ADDRESS_REFILL, now);
                !bucket.is_full(ADDRESS_BURST)
            });
        }
        let tracked = addresses.len() < TRACKED_ADDRESSES || addresses.contains_key(&address);
        let mut own = tracked.then(|| {
            let bucket = addresses
                .entry(address)
                .or_insert_with(|| Bucket::full(ADDRESS_BURST, now));
            bucket.refill(ADDRESS_BURST, ADDRESS_REFILL, now);
            bucket
        });

        let wait = [
            global.wait(GLOBAL_REFILL),
            own.as_ref().and_then(|bucket| bucket.wait(ADDRESS_REFILL)),
        ]
        .into_iter()
        .flatten()
        .max();
        if let Some(wait) = wait {
            return Err(Refusal::RateLimited {
                retry_after: wait.max(Duration::from_secs(1)),
            });
        }
        let Ok(permit) = Arc::clone(&self.checks).try_acquire_owned() else {
            return Err(Refusal::Busy);
        };

        global.tokens -= 1.0;
        if let Some(bucket) = own.as_mut() {
            bucket.tokens -= 1.0;
        }
        Ok(Attempt {
            limits: self,
            address: tracked.then_some(address),
            _permit: permit,
        })
    }

    fn refund(&self, address: Option<IpAddr>) {
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        buckets.global.tokens = (buckets.global.tokens + 1.0).min(f64::from(GLOBAL_BURST));
        if let Some(bucket) = address.and_then(|address| buckets.addresses.get_mut(&address)) {
            bucket.tokens = (bucket.tokens + 1.0).min(f64::from(ADDRESS_BURST));
        }
    }
}

/// An attempt in progress, holding a password check slot until it is dropped.
#[must_use]
pub struct Attempt<'a> {
    limits: &'a LoginLimits,
    address: Option<IpAddr>,
    _permit: OwnedSemaphorePermit,
}

impl Attempt<'_> {
    /// Counts the attempt as not failed, which gives its tokens back.
    pub fn succeeded(self) {
        self.limits.refund(self.address);
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    const ONE: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
    const TWO: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 2));

    fn address(n: u32) -> IpAddr {
        IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + n))
    }

    #[test]
    fn an_address_is_limited_after_its_burst_and_refills() {
        let limits = LoginLimits::new();
        let now = Instant::now();
        for _ in 0..ADDRESS_BURST {
            drop(limits.begin(ONE, now).unwrap());
        }
        match limits.begin(ONE, now) {
            Err(Refusal::RateLimited { retry_after }) => assert_eq!(retry_after, ADDRESS_REFILL),
            other => panic!("expected a rate limit, got {:?}", other.map(|_| ())),
        }
        // Another address still has its own burst.
        drop(limits.begin(TWO, now).unwrap());
        // One refill period later, one more attempt is allowed.
        drop(limits.begin(ONE, now + ADDRESS_REFILL).unwrap());
        assert!(limits.begin(ONE, now + ADDRESS_REFILL).is_err());
    }

    #[test]
    fn success_gives_the_tokens_back() {
        let limits = LoginLimits::new();
        let now = Instant::now();
        for _ in 0..ADDRESS_BURST * 3 {
            limits.begin(ONE, now).unwrap().succeeded();
        }
        drop(limits.begin(ONE, now).unwrap());
    }

    #[test]
    fn the_global_bucket_limits_every_address_together() {
        let limits = LoginLimits::new();
        let now = Instant::now();
        for n in 0..GLOBAL_BURST {
            drop(limits.begin(address(n), now).unwrap());
        }
        match limits.begin(address(GLOBAL_BURST), now) {
            Err(Refusal::RateLimited { retry_after }) => assert_eq!(retry_after, GLOBAL_REFILL),
            other => panic!("expected a rate limit, got {:?}", other.map(|_| ())),
        }
    }

    #[test]
    fn concurrent_checks_are_bounded() {
        let limits = LoginLimits::new();
        let now = Instant::now();
        let held: Vec<_> = (0..PASSWORD_CHECKS)
            .map(|n| limits.begin(address(n as u32), now).unwrap())
            .collect();
        assert!(matches!(limits.begin(ONE, now), Err(Refusal::Busy)));
        drop(held);
        drop(limits.begin(ONE, now).unwrap());
    }

    #[test]
    fn a_busy_refusal_takes_no_token() {
        let limits = LoginLimits::new();
        let now = Instant::now();
        let held: Vec<_> = (0..PASSWORD_CHECKS)
            .map(|n| limits.begin(address(n as u32), now).unwrap())
            .collect();
        for _ in 0..ADDRESS_BURST * 2 {
            assert!(matches!(limits.begin(ONE, now), Err(Refusal::Busy)));
        }
        drop(held);
        for _ in 0..ADDRESS_BURST {
            drop(limits.begin(ONE, now).unwrap());
        }
    }

    #[test]
    fn tracked_addresses_stay_bounded() {
        let limits = LoginLimits::new();
        let start = Instant::now();
        // Spread the attempts out so the global bucket never runs dry.
        for n in 0..TRACKED_ADDRESSES as u32 + 10 {
            let now = start + GLOBAL_REFILL * n;
            drop(limits.begin(address(n), now).unwrap());
        }
        let buckets = limits.buckets.lock().unwrap();
        assert!(buckets.addresses.len() <= TRACKED_ADDRESSES);
    }
}
