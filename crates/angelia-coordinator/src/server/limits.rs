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
//!
//! A passkey login under ADR 0050 drains the same buckets. Its finishing
//! request is an attempt from [`LoginLimits::begin_passkey`], which takes
//! tokens but no password check slot. Its options request goes through
//! [`LoginLimits::options`]. That is refused while either login bucket is
//! empty, and it takes a token from a third bucket per client address that
//! nothing gives back, since each options request stores a challenge.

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

/// Passkey login options one client address may ask for in a burst. A
/// login asks once, and a browser that is cancelled and retried asks again.
pub const OPTIONS_BURST: u32 = 10;
/// The time after which one client address may ask for options once more.
/// With [`OPTIONS_BURST`], one address stores at most 60 challenges in the
/// five minutes a challenge lives, so filling the 1024 pending login
/// challenges takes at least 18 addresses.
pub const OPTIONS_REFILL: Duration = Duration::from_secs(6);

/// Client addresses tracked at once, for the login buckets and the options
/// buckets each. Beyond this, only the global bucket limits an address
/// that is new, and nothing limits its options requests.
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

/// The bucket of `address` in `addresses`, filled to `burst` when it is new
/// and refilled to `now`. Once [`TRACKED_ADDRESSES`] are tracked, full
/// buckets are dropped to make room, and `None` means there was none.
fn tracked_bucket(
    addresses: &mut HashMap<IpAddr, Bucket>,
    address: IpAddr,
    burst: u32,
    refill: Duration,
    now: Instant,
) -> Option<&mut Bucket> {
    if !addresses.contains_key(&address) && addresses.len() >= TRACKED_ADDRESSES {
        addresses.retain(|_, bucket| {
            bucket.refill(burst, refill, now);
            !bucket.is_full(burst)
        });
    }
    let tracked = addresses.len() < TRACKED_ADDRESSES || addresses.contains_key(&address);
    tracked.then(|| {
        let bucket = addresses
            .entry(address)
            .or_insert_with(|| Bucket::full(burst, now));
        bucket.refill(burst, refill, now);
        bucket
    })
}

/// The login limits of one server.
#[derive(Debug)]
pub struct LoginLimits {
    checks: Arc<Semaphore>,
    buckets: Mutex<Buckets>,
    options: Mutex<HashMap<IpAddr, Bucket>>,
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
            options: Mutex::new(HashMap::new()),
        }
    }

    /// Admits a request for passkey login options from `address`. It is
    /// refused while a login from the address would be, and otherwise
    /// takes a token from the address's options bucket for good.
    pub fn options(&self, address: IpAddr, now: Instant) -> Result<(), Refusal> {
        self.check(address, now)?;
        let mut options = self.options.lock().unwrap_or_else(|e| e.into_inner());
        let Some(bucket) =
            tracked_bucket(&mut options, address, OPTIONS_BURST, OPTIONS_REFILL, now)
        else {
            return Ok(());
        };
        if let Some(wait) = bucket.wait(OPTIONS_REFILL) {
            return Err(Refusal::RateLimited {
                retry_after: wait.max(Duration::from_secs(1)),
            });
        }
        bucket.tokens -= 1.0;
        Ok(())
    }

    /// Starts an attempt from `address`, taking a token from both buckets and
    /// a password check slot. Drop the attempt to count it as failed, or call
    /// [`Attempt::succeeded`] to give the tokens back.
    pub fn begin(&self, address: IpAddr, now: Instant) -> Result<Attempt<'_>, Refusal> {
        self.take(address, now, true)
    }

    /// Starts a passkey attempt from `address`, which takes a token from
    /// both buckets as [`LoginLimits::begin`] does and no password check
    /// slot, since a signature check takes microseconds.
    pub fn begin_passkey(&self, address: IpAddr, now: Instant) -> Result<Attempt<'_>, Refusal> {
        self.take(address, now, false)
    }

    /// Refuses `address` when an attempt from it would be rate limited now,
    /// without taking a token.
    pub fn check(&self, address: IpAddr, now: Instant) -> Result<(), Refusal> {
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let Buckets { global, addresses } = &mut *buckets;
        global.refill(GLOBAL_BURST, GLOBAL_REFILL, now);
        let own = addresses.get_mut(&address).map(|bucket| {
            bucket.refill(ADDRESS_BURST, ADDRESS_REFILL, now);
            *bucket
        });
        let wait = [
            global.wait(GLOBAL_REFILL),
            own.and_then(|bucket| bucket.wait(ADDRESS_REFILL)),
        ]
        .into_iter()
        .flatten()
        .max();
        match wait {
            Some(wait) => Err(Refusal::RateLimited {
                retry_after: wait.max(Duration::from_secs(1)),
            }),
            None => Ok(()),
        }
    }

    fn take(
        &self,
        address: IpAddr,
        now: Instant,
        check_slot: bool,
    ) -> Result<Attempt<'_>, Refusal> {
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let Buckets { global, addresses } = &mut *buckets;
        global.refill(GLOBAL_BURST, GLOBAL_REFILL, now);
        let mut own = tracked_bucket(addresses, address, ADDRESS_BURST, ADDRESS_REFILL, now);
        let tracked = own.is_some();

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
        let permit = if check_slot {
            let Ok(permit) = Arc::clone(&self.checks).try_acquire_owned() else {
                return Err(Refusal::Busy);
            };
            Some(permit)
        } else {
            None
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

/// An attempt in progress. A password attempt holds a password check slot
/// until it is dropped.
#[must_use]
pub struct Attempt<'a> {
    limits: &'a LoginLimits,
    address: Option<IpAddr>,
    _permit: Option<OwnedSemaphorePermit>,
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
    fn passkey_attempts_share_the_buckets_but_need_no_check_slot() {
        let limits = LoginLimits::new();
        let now = Instant::now();
        let held: Vec<_> = (0..PASSWORD_CHECKS)
            .map(|n| limits.begin(address(n as u32), now).unwrap())
            .collect();
        // Every password check slot is taken, and passkey attempts still run.
        for _ in 0..ADDRESS_BURST {
            assert!(limits.check(ONE, now).is_ok());
            drop(limits.begin_passkey(ONE, now).unwrap());
        }
        // Failed passkey attempts drain the address bucket for both kinds.
        assert!(matches!(
            limits.check(ONE, now),
            Err(Refusal::RateLimited { .. })
        ));
        assert!(matches!(
            limits.begin_passkey(ONE, now),
            Err(Refusal::RateLimited { .. })
        ));
        drop(held);
        assert!(matches!(
            limits.begin(ONE, now),
            Err(Refusal::RateLimited { .. })
        ));
        // A successful one gives its tokens back.
        limits.begin_passkey(TWO, now).unwrap().succeeded();
        assert!(limits.check(TWO, now).is_ok());
    }

    #[test]
    fn a_check_takes_no_token() {
        let limits = LoginLimits::new();
        let now = Instant::now();
        for _ in 0..ADDRESS_BURST * 3 {
            assert!(limits.check(ONE, now).is_ok());
        }
        for _ in 0..ADDRESS_BURST {
            drop(limits.begin_passkey(ONE, now).unwrap());
        }
        match limits.check(ONE, now) {
            Err(Refusal::RateLimited { retry_after }) => assert_eq!(retry_after, ADDRESS_REFILL),
            other => panic!("expected a rate limit, got {other:?}"),
        }
    }

    #[test]
    fn options_have_their_own_bucket_per_address() {
        let limits = LoginLimits::new();
        let now = Instant::now();
        for _ in 0..OPTIONS_BURST {
            limits.options(ONE, now).unwrap();
        }
        match limits.options(ONE, now) {
            Err(Refusal::RateLimited { retry_after }) => assert_eq!(retry_after, OPTIONS_REFILL),
            other => panic!("expected a rate limit, got {other:?}"),
        }
        // The login buckets are untouched, and another address has its own.
        for _ in 0..ADDRESS_BURST {
            drop(limits.begin_passkey(ONE, now).unwrap());
        }
        limits.options(TWO, now).unwrap();
        // One refill period later, one more request is admitted.
        limits.options(TWO, now + OPTIONS_REFILL).unwrap();
        // An address whose logins are limited gets no options either, and
        // the refusal takes no options token.
        let later = now + OPTIONS_REFILL;
        assert!(matches!(
            limits.options(ONE, later),
            Err(Refusal::RateLimited { .. })
        ));
        // Once a login token is back, the two options tokens that refilled
        // meanwhile are both there.
        let recovered = now + ADDRESS_REFILL;
        limits.options(ONE, recovered).unwrap();
        limits.options(ONE, recovered).unwrap();
        assert!(limits.options(ONE, recovered).is_err());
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
        drop(buckets);
        for n in 0..TRACKED_ADDRESSES as u32 + 10 {
            limits.options(address(n), start).unwrap();
        }
        assert!(limits.options.lock().unwrap().len() <= TRACKED_ADDRESSES);
    }
}
