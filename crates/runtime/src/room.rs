//! Memory that many calls share, so that large data in all of them at once
//! cannot use up the server's.

use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// The part that one user of it holds. Given back when dropped.
pub struct Room {
    all: Arc<Semaphore>,
    pub held: Option<OwnedSemaphorePermit>,
}

impl Room {
    /// `all` has one permit for each byte.
    pub fn new(all: &Arc<Semaphore>) -> Self {
        Self {
            all: all.clone(),
            held: None,
        }
    }

    /// Whether there was enough left. Never waits, since users that each wait for
    /// the others would stay forever.
    #[must_use]
    pub fn take(&mut self, bytes: usize) -> bool {
        let Ok(more) = (self.all.clone()).try_acquire_many_owned(bytes as u32) else {
            return false;
        };
        match &mut self.held {
            Some(held) => held.merge(more),
            None => self.held = Some(more),
        }
        true
    }
}
