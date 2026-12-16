//! Brings calls and free runtimes together, and limits how many calls each
//! endpoint can have at once.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};

/// Calls that wait for a free runtime. `J` is a call.
pub struct Queue<J> {
    state: Mutex<State<J>>,
    longest: usize,
}

struct State<J> {
    /// The one that has waited longest comes first.
    idle: VecDeque<Idle<J>>,
    waiting: VecDeque<(u64, J)>,
    next: u64,
}

/// A runtime without work.
struct Idle<J> {
    id: u64,
    /// The endpoint it was kept for. `None` if it is fresh.
    kept: Option<u32>,
    inbox: oneshot::Sender<J>,
}

impl<J> State<J> {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// The best runtime for a call that can use one kept for `wanted`.
    fn pick(&mut self, wanted: Option<u32>) -> Option<Idle<J>> {
        let idle = &self.idle;
        let same = || idle.iter().rposition(|idle| idle.kept == wanted);
        let best = wanted.and_then(|_| same());
        // The oldest, since a worker prepares the next runtime after answering.
        let best = best.or_else(|| idle.iter().position(|idle| idle.kept.is_none()));
        self.idle.remove(best.unwrap_or(0))
    }
}

impl<J> Queue<J> {
    pub fn new(longest: usize) -> Self {
        let state = State {
            idle: VecDeque::new(),
            waiting: VecDeque::new(),
            next: 0,
        };
        Self {
            state: Mutex::new(state),
            longest,
        }
    }

    fn state(&self) -> MutexGuard<'_, State<J>> {
        self.state
            .lock()
            .expect("nothing panics while it is locked")
    }

    /// Hands over a call, or lets it wait. `None` if too many are waiting. Drop
    /// the result to withdraw a call that still waits.
    pub fn push(&self, mut job: J, wanted: Option<u32>) -> Option<Place<'_, J>> {
        let mut state = self.state();
        while let Some(idle) = state.pick(wanted) {
            match idle.inbox.send(job) {
                Ok(()) => return Some(Place(self, None)),
                // Its worker is gone.
                Err(back) => job = back,
            }
        }
        if state.waiting.len() >= self.longest {
            return None;
        }
        let id = state.id();
        state.waiting.push_back((id, job));
        Some(Place(self, Some(id)))
    }

    /// The next call for a runtime. `None` if none comes before `until`.
    pub async fn pull(&self, kept: Option<u32>, until: Instant) -> Option<J> {
        let (idle, mut inbox) = {
            let mut state = self.state();
            if let Some((_, job)) = state.waiting.pop_front() {
                return Some(job);
            }
            let (send, inbox) = oneshot::channel();
            let id = state.id();
            state.idle.push_back(Idle {
                id,
                kept,
                inbox: send,
            });
            (Listed(self, id), inbox)
        };
        tokio::select! {
            job = &mut inbox => return job.ok(),
            () = tokio::time::sleep_until(until.into()) => {}
        }
        // Once this is off the list, nothing more can arrive. But something may
        // have just before.
        drop(idle);
        inbox.try_recv().ok()
    }
}

/// A call's place in the queue, if it has to wait.
pub struct Place<'a, J>(&'a Queue<J>, Option<u64>);

impl<J> Drop for Place<'_, J> {
    fn drop(&mut self) {
        let Some(place) = self.1 else { return };
        let mut state = self.0.state();
        // In order, so this is quick.
        if let Ok(index) = state.waiting.binary_search_by_key(&place, |(id, _)| *id) {
            state.waiting.remove(index);
        }
    }
}

/// Takes a runtime off the list, also when its worker is gone.
struct Listed<'a, J>(&'a Queue<J>, u64);

impl<J> Drop for Listed<'_, J> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        let index = state.idle.binary_search_by_key(&self.1, |idle| idle.id);
        if let Ok(index) = index {
            state.idle.remove(index);
        }
    }
}

/// Lets a number of calls through at once, so that one endpoint cannot take every
/// runtime. A few more can wait.
pub struct Gate {
    places: Arc<Semaphore>,
    waiting: AtomicUsize,
}

/// Keep this until the work has ended, even if nobody waits for its result.
pub type Permit = OwnedSemaphorePermit;

impl Gate {
    const MOST_WAITING: usize = 256;

    pub fn new(at_once: usize) -> Self {
        Self {
            places: Arc::new(Semaphore::new(at_once)),
            waiting: AtomicUsize::new(0),
        }
    }

    /// `None` if there is no place before `until`, or too many wait already.
    pub async fn enter(&self, until: Instant) -> Option<Permit> {
        if let Ok(permit) = self.places.clone().try_acquire_owned() {
            return Some(permit);
        }
        let _waiting = Waiting::new(&self.waiting)?;
        let place = self.places.clone().acquire_owned();
        tokio::time::timeout_at(until.into(), place)
            .await
            .ok()?
            .ok()
    }
}

/// Counts a waiting call, also when its client gives up.
struct Waiting<'a>(&'a AtomicUsize);

impl<'a> Waiting<'a> {
    fn new(count: &'a AtomicUsize) -> Option<Self> {
        let before = count.fetch_add(1, Ordering::Relaxed);
        let waiting = Self(count);
        (before < Gate::MOST_WAITING).then_some(waiting)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// By Tokio's clock, which some of these tests stop.
    fn later() -> Instant {
        tokio::time::Instant::now().into_std() + Duration::from_secs(5)
    }

    /// Lets every other task run until it waits.
    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn calls_go_to_the_best_runtime() {
        let queue = Arc::new(Queue::new(10));
        let mut runtimes = Vec::new();
        for kept in [None, Some(1), Some(2), None, Some(1)] {
            let queue = queue.clone();
            runtimes.push(tokio::spawn(async move { queue.pull(kept, later()).await }));
            settle().await;
        }
        for (job, wanted) in [
            ("latest kept", Some(1)),
            ("oldest fresh", None),
            ("other kept", Some(1)),
            ("no other fresh", Some(3)),
            ("the last one", None),
            ("too late", None),
        ] {
            drop(queue.push(job, wanted).unwrap());
        }
        let mut got = Vec::new();
        for runtime in runtimes {
            got.push(runtime.await.unwrap().unwrap());
        }
        let expected = [
            "oldest fresh",
            "other kept",
            "the last one",
            "no other fresh",
            "latest kept",
        ];
        assert_eq!(got, expected);
        // The sixth gave up its place.
        assert!(queue.state().waiting.is_empty());
    }

    #[tokio::test]
    async fn calls_wait_in_order_and_can_leave() {
        let queue = Queue::new(3);
        let _a = queue.push("a", None).unwrap();
        let b = queue.push("b", None).unwrap();
        let _c = queue.push("c", None).unwrap();
        assert!(queue.push("d", None).is_none());
        drop(b);
        assert_eq!(queue.pull(None, later()).await, Some("a"));
        assert_eq!(queue.pull(Some(1), later()).await, Some("c"));
    }

    #[tokio::test(start_paused = true)]
    async fn runtimes_that_are_gone_get_nothing() {
        let queue = Arc::new(Queue::new(1));
        assert_eq!(queue.pull(None, later()).await, None);
        let listening = queue.clone();
        let gone = tokio::spawn(async move { listening.pull(None, later()).await });
        settle().await;
        assert_eq!(queue.state().idle.len(), 1);
        gone.abort();
        settle().await;
        assert!(queue.state().idle.is_empty());
        let _place = queue.push("a", None).unwrap();
        assert_eq!(queue.pull(None, later()).await, Some("a"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_gate_stays_closed_until_the_work_ends() {
        let gate = Arc::new(Gate::new(1));
        let permit = gate.enter(later()).await.unwrap();
        assert!(gate.enter(later()).await.is_none());
        let waiting: Vec<_> = (0..Gate::MOST_WAITING)
            .map(|_| {
                let gate = gate.clone();
                tokio::spawn(async move { gate.enter(later()).await.is_some() })
            })
            .collect();
        settle().await;
        let start = tokio::time::Instant::now();
        assert!(gate.enter(later()).await.is_none());
        assert_eq!(start.elapsed(), Duration::ZERO, "refused without waiting");
        drop(permit);
        for waiting in waiting {
            assert!(waiting.await.unwrap());
        }
        assert_eq!(gate.waiting.load(Ordering::Relaxed), 0);
    }
}
