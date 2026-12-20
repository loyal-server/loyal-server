//! Each request has an ID, which its answer, its log lines and its row in the
//! telemetry carry.

use std::cell::RefCell;
use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use app_data::telemetry::{Kind, Way};

/// Milliseconds since 1970.
pub fn milliseconds(time: SystemTime) -> u64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    since.as_millis() as u64
}

/// Identifies one request. It grows with time, which makes it fast to store
/// and to sort, and its last 20 bits are random, so that it says little about
/// how many requests there are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RequestId(u64);

/// Crockford's base 32: no I, L, O or U, which could be misread.
const DIGITS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const RANDOM_BITS: u32 = app_data::telemetry::TIME_SHIFT;

impl RequestId {
    pub fn new() -> Self {
        let mut random = [0; 4];
        aws_lc_rs::rand::fill(&mut random).expect("the system has random numbers");
        let random = u64::from(u32::from_le_bytes(random)) & ((1 << RANDOM_BITS) - 1);
        Self(milliseconds(SystemTime::now()) << RANDOM_BITS | random)
    }

    pub fn number(self) -> u64 {
        self.0
    }

    pub fn from_number(number: u64) -> Self {
        Self(number)
    }

    /// The other way around from showing it. Small letters and misread ones are
    /// accepted, as people type them.
    pub fn parse(text: &str) -> Option<Self> {
        if text.is_empty() || text.len() > 13 {
            return None;
        }
        let mut number: u64 = 0;
        for byte in text.bytes() {
            let byte = match byte.to_ascii_uppercase() {
                b'O' => b'0',
                b'I' | b'L' => b'1',
                byte => byte,
            };
            let digit = DIGITS.iter().position(|&known| known == byte)?;
            number = number.checked_mul(32)?.checked_add(digit as u64)?;
        }
        Some(Self(number))
    }
}

impl Default for RequestId {
    fn default() -> Self {
        Self::new()
    }
}

/// Always 13 letters, so that IDs sort as text the same as by time.
impl fmt::Display for RequestId {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        let mut text = [0; 13];
        for (place, digit) in text.iter_mut().rev().enumerate() {
            *digit = DIGITS[(self.0 >> (5 * place) & 31) as usize];
        }
        out.write_str(std::str::from_utf8(&text).expect("is ASCII"))
    }
}

/// What is learned about a request while it is answered, for its row in the
/// telemetry.
#[derive(Debug, Default)]
pub struct Facts {
    pub kind: Option<Kind>,
    /// An endpoint's name, or the path.
    pub name: Option<String>,
    /// The code in the error's JSON.
    pub error: Option<String>,
    pub user: Option<String>,
    pub way: Option<Way>,
    /// The grant with which an agent calls.
    pub grant: Option<String>,
    /// Waiting for a worker.
    pub queued: Duration,
    /// Of the heap when the call ended.
    pub memory: Option<u64>,
    /// What the handler recorded with `track`, unchecked.
    pub tracked: Vec<String>,
    /// Database writes, which happen elsewhere.
    pub writing: Writing,
}

/// Microseconds, counted where the request's database writes happen.
pub type Writing = Arc<AtomicU64>;

struct Current {
    id: RequestId,
    facts: RefCell<Facts>,
}

tokio::task_local! {
    static CURRENT: Current;
}

/// Runs `answering` as the request `id`, and gives what was learned about it.
pub async fn within<F: Future>(id: RequestId, answering: F) -> (F::Output, Facts) {
    let current = Current {
        id,
        facts: RefCell::default(),
    };
    let (output, current) = CURRENT
        .scope(current, async {
            let output = answering.await;
            (output, CURRENT.with(|current| current.facts.take()))
        })
        .await;
    (output, current)
}

/// The request being answered, if any.
pub fn id() -> Option<RequestId> {
    CURRENT.try_with(|current| current.id).ok()
}

/// Where the writes of the request being answered are counted, if any.
pub fn writing() -> Option<Writing> {
    CURRENT
        .try_with(|current| current.facts.borrow().writing.clone())
        .ok()
}

/// Adds to what is known about the request being answered, if any.
pub fn note(change: impl FnOnce(&mut Facts)) {
    let _ = CURRENT.try_with(|current| change(&mut current.facts.borrow_mut()));
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn request_ids_sort_by_time_and_read_back() {
        let first = RequestId::new();
        std::thread::sleep(Duration::from_millis(2));
        let second = RequestId::new();
        assert!(first < second);
        assert!(first.to_string() < second.to_string());
        assert_eq!(first.to_string().len(), 13);
        assert_eq!(RequestId::parse(&first.to_string()), Some(first));
        let typed = first.to_string().to_lowercase().replace('0', "o");
        assert_eq!(RequestId::parse(&typed), Some(first));
        assert_eq!(RequestId::from_number(0).to_string(), "0000000000000");
        assert_eq!(
            RequestId::from_number(u64::MAX).to_string(),
            "FZZZZZZZZZZZZ"
        );
        assert_eq!(RequestId::parse("FZZZZZZZZZZZZ"), Some(RequestId(u64::MAX)));
        for wrong in ["", "G0000000000000", "U", "ZZZZZZZZZZZZZZ", "-1"] {
            assert_eq!(RequestId::parse(wrong), None, "{wrong}");
        }
        // Until the year 2223, the number fits in SQLite's signed integers.
        let later = SystemTime::UNIX_EPOCH + Duration::from_secs(8_000_000_000);
        assert!(milliseconds(later) << RANDOM_BITS < i64::MAX as u64);
    }

    #[tokio::test]
    async fn facts_belong_to_their_request() {
        note(|facts| facts.name = Some("lost".into()));
        assert_eq!(id(), None);
        let first = RequestId::new();
        let ((), facts) = within(first, async {
            assert_eq!(id(), Some(first));
            note(|facts| facts.name = Some("a".into()));
            tokio::task::yield_now().await;
            note(|facts| facts.error = Some("internal".into()));
        })
        .await;
        assert_eq!(facts.name.as_deref(), Some("a"));
        assert_eq!(facts.error.as_deref(), Some("internal"));
        let ((), facts) = within(RequestId::new(), async {}).await;
        assert_eq!(facts.name, None);
    }
}
