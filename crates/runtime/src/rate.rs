//! Counts how often each client calls each endpoint.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MINUTE: u64 = 60_000_000_000;
/// Must be a power of two. 8 MB, which the system only provides once used.
const SLOTS: usize = 1 << 20;

/// A client may make all calls of a minute at once, and gets them back evenly over
/// time.
///
/// The table never grows, whatever number of addresses an attacker has. Clients
/// can share a slot, so each call uses two, and the emptier one counts. Which ones
/// is decided by a hash that nobody can predict.
pub struct Rates {
    /// When everything used is back, in nanoseconds since `start`.
    slots: Mutex<Vec<u64>>,
    hasher: RandomState,
    start: Instant,
}

/// What one client is. Whoever has an IPv6 address has a whole /64 network of them.
fn client(ip: IpAddr) -> u64 {
    match ip.to_canonical() {
        // Not in use as the start of an IPv6 address.
        IpAddr::V4(ip) => u64::from(ip.to_bits()),
        IpAddr::V6(ip) => (ip.to_bits() >> 64) as u64,
    }
}

impl Rates {
    pub fn new() -> Self {
        Self {
            slots: Mutex::new(vec![0; SLOTS]),
            hasher: RandomState::new(),
            start: Instant::now(),
        }
    }

    /// Counts a call, or says how long to wait for the next.
    pub fn count(&self, ip: IpAddr, endpoint: usize, per_minute: u32) -> Result<(), Duration> {
        let now = self.start.elapsed();
        self.count_at(now, ip, endpoint, per_minute)
    }

    fn count_at(
        &self,
        now: Duration,
        ip: IpAddr,
        endpoint: usize,
        per_minute: u32,
    ) -> Result<(), Duration> {
        let now = now.as_nanos() as u64;
        let hash = self.hasher.hash_one((client(ip), endpoint));
        let places = [hash as usize % SLOTS, (hash >> 32) as usize % SLOTS];
        let mut slots = self.slots.lock().expect("nothing panics with it");
        let used = places.map(|place| slots[place]);
        let end = used[0].min(used[1]).max(now) + MINUTE / u64::from(per_minute.max(1));
        if let Some(wait) = end.checked_sub(now + MINUTE).filter(|wait| *wait > 0) {
            return Err(Duration::from_nanos(wait));
        }
        for place in places {
            slots[place] = slots[place].max(end);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn calls_come_back_evenly() {
        let rates = Rates::new();
        let a = ip("1.1.1.1");
        let count = |seconds: f64| rates.count_at(Duration::from_secs_f64(seconds), a, 0, 6);
        for _ in 0..6 {
            assert_eq!(count(100.0), Ok(()));
        }
        assert_eq!(count(100.0), Err(Duration::from_secs(10)));
        // Refused calls do not make it worse.
        assert_eq!(count(104.0), Err(Duration::from_secs(6)));
        assert_eq!(count(110.0), Ok(()));
        assert_eq!(count(110.0), Err(Duration::from_secs(10)));
        let later = (0..20).filter(|_| count(1000.0).is_ok()).count();
        assert_eq!(later, 6);
        // Also with numbers that do not divide a minute.
        let count = |_: &u32| rates.count_at(Duration::from_secs(5), a, 1, 7).is_ok();
        assert_eq!((0..20).filter(count).count(), 7);
    }

    #[test]
    fn clients_and_endpoints_count_apart() {
        let rates = Rates::new();
        let count = |text, endpoint| {
            rates
                .count_at(Duration::ZERO, ip(text), endpoint, 1)
                .is_ok()
        };
        assert!(count("1.1.1.1", 0) && !count("1.1.1.1", 0));
        assert!(!count("::ffff:1.1.1.1", 0));
        assert!(count("1.1.1.1", 1) && count("1.1.1.2", 0));
        assert!(count("2001:db8::1", 0) && !count("2001:db8::ffff:2", 0));
        assert!(count("2001:db8:0:1::1", 0));
    }

    #[test]
    fn many_clients_do_not_block_others() {
        let rates = Rates::new();
        let count = |number: u32| {
            let ip = std::net::Ipv4Addr::from_bits(number).into();
            rates.count_at(Duration::ZERO, ip, 0, 1).is_ok()
        };
        // All of them use up everything they have.
        (0..50_000).for_each(|number| _ = count(number));
        let blocked = (1_000_000..1_010_000).filter(|number| !count(*number));
        // One slot each would be about 500 of 10,000.
        let blocked = blocked.count();
        assert!(blocked < 200, "{blocked}");
    }
}
