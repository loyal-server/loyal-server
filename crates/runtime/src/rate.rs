//! Counts how often something happens, such as calls of an endpoint by one client.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hash};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Must be a power of two. 8 MB, which the system only provides once used.
const SLOTS: usize = 1 << 20;

/// Everything that is allowed in some time can happen at once, and comes back evenly.
///
/// The table never grows, whatever number of addresses an attacker has. Different
/// keys can share a slot, so each uses two, and the emptier one counts. Which ones
/// is decided by a hash that nobody can predict.
pub struct Rates {
    /// When everything used is back, in nanoseconds since `start`.
    slots: Mutex<Vec<u64>>,
    hasher: RandomState,
    start: Instant,
}

/// What counts as one client. Whoever has an IPv6 address has a whole /64 network of them.
pub fn network(ip: IpAddr) -> u64 {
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

    /// Counts once for `key`, or says how long to wait. It can happen `most` times
    /// in `time`, which must be the same whenever the key is.
    pub fn count(&self, key: impl Hash, most: u32, time: Duration) -> Result<Counted, Duration> {
        self.count_at(self.start.elapsed(), key, most, time)
    }

    fn count_at(
        &self,
        now: Duration,
        key: impl Hash,
        most: u32,
        time: Duration,
    ) -> Result<Counted, Duration> {
        let (now, time) = (now.as_nanos() as u64, time.as_nanos() as u64);
        let hash = self.hasher.hash_one(key);
        let places = [hash as usize % SLOTS, (hash >> 32) as usize % SLOTS];
        let mut slots = self.slots.lock().expect("nothing panics with it");
        let used = places.map(|place| slots[place]);
        let end = used[0].min(used[1]).max(now) + time / u64::from(most.max(1));
        if let Some(wait) = end.checked_sub(now + time).filter(|wait| *wait > 0) {
            return Err(Duration::from_nanos(wait));
        }
        Ok(Counted(places.map(|place| {
            let before = slots[place].max(now);
            slots[place] = slots[place].max(end);
            (place, slots[place].saturating_sub(before))
        })))
    }

    /// As if it had not happened.
    pub fn give_back(&self, Counted(added): Counted) {
        let mut slots = self.slots.lock().expect("nothing panics with it");
        for (place, time) in added {
            slots[place] = slots[place].saturating_sub(time);
        }
    }
}

/// What was added to which slots.
#[derive(Debug, PartialEq)]
pub struct Counted([(usize, u64); 2]);

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn calls_come_back_evenly() {
        let rates = Rates::new();
        let a = ip("1.1.1.1");
        let count = |seconds: f64| {
            let now = Duration::from_secs_f64(seconds);
            rates.count_at(now, (network(a), 0), 6, MINUTE).map(drop)
        };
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
        let count = |_: &u32| rates.count_at(Duration::from_secs(5), 1, 7, MINUTE).is_ok();
        assert_eq!((0..20).filter(count).count(), 7);
    }

    #[test]
    fn clients_and_endpoints_count_apart() {
        let rates = Rates::new();
        let count = |text, endpoint| {
            rates
                .count_at(Duration::ZERO, (network(ip(text)), endpoint), 1, MINUTE)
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
        let count = |number: u32| rates.count_at(Duration::ZERO, number, 1, MINUTE).is_ok();
        // All of them use up everything they have.
        (0..50_000).for_each(|number| _ = count(number));
        let blocked = (1_000_000..1_010_000).filter(|number| !count(*number));
        // One slot each would be about 500 of 10,000.
        let blocked = blocked.count();
        assert!(blocked < 200, "{blocked}");
    }

    #[test]
    fn what_is_given_back_can_be_used_again() {
        let rates = Rates::new();
        let count = |seconds| rates.count_at(Duration::from_secs(seconds), "a", 2, MINUTE);
        let _kept = count(0).unwrap();
        for seconds in [0, 1, 5, 20] {
            rates.give_back(count(seconds).unwrap());
        }
        assert!(count(20).is_ok() && count(20).is_err());
    }
}
