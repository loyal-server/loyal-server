//! Jobs that wait for a connection. Users take turns, so that one with many jobs
//! only holds up itself.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

struct State<T> {
    /// The jobs of each user.
    jobs: Vec<VecDeque<T>>,
    /// Users with jobs, in the order of their turns.
    turns: VecDeque<usize>,
    is_closed: bool,
}

impl<T> State<T> {
    fn take(&mut self) -> Option<T> {
        let user = self.turns.pop_front()?;
        let job = self.jobs[user].pop_front();
        if !self.jobs[user].is_empty() {
            self.turns.push_back(user);
        }
        job
    }
}

pub struct Queue<T> {
    state: Mutex<State<T>>,
    changed: Condvar,
}

impl<T> Queue<T> {
    pub fn new(users: usize) -> Self {
        Self {
            state: Mutex::new(State {
                jobs: (0..users).map(|_| VecDeque::new()).collect(),
                turns: VecDeque::new(),
                is_closed: false,
            }),
            changed: Condvar::new(),
        }
    }

    pub fn push(&self, user: usize, job: T) {
        let mut state = self.state.lock().unwrap();
        if state.jobs[user].is_empty() {
            state.turns.push_back(user);
        }
        state.jobs[user].push_back(job);
        drop(state);
        self.changed.notify_one();
    }

    /// Waits for a job. `None` if there will be no more.
    pub fn next(&self) -> Option<T> {
        let state = self.state.lock().unwrap();
        let is_idle = |state: &mut State<T>| state.turns.is_empty() && !state.is_closed;
        let mut state = self.changed.wait_while(state, is_idle).unwrap();
        state.take()
    }

    /// Never waits. Leaves the next job where it is if it does not fit.
    pub fn next_if(&self, fits: impl Fn(&T) -> bool) -> Option<T> {
        let mut state = self.state.lock().unwrap();
        let user = *state.turns.front()?;
        state.jobs[user].front().filter(|job| fits(job))?;
        state.take()
    }

    pub fn close(&self) {
        self.state.lock().unwrap().is_closed = true;
        self.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_take_turns() {
        let queue = Queue::new(3);
        for (user, job) in [
            (0, "a1"),
            (0, "a2"),
            (0, "a3"),
            (2, "c1"),
            (1, "b1"),
            (1, "b2"),
        ] {
            queue.push(user, job);
        }
        assert_eq!(queue.next(), Some("a1"));
        assert_eq!(queue.next_if(|job| *job != "c1"), None);
        assert_eq!(queue.next_if(|job| *job == "c1"), Some("c1"));
        queue.close();
        let rest: Vec<_> = std::iter::from_fn(|| queue.next()).collect();
        assert_eq!(rest, ["b1", "a2", "b2", "a3"]);
    }
}
