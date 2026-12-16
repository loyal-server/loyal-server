//! Lets the running test answer what the app fetches, so that tests never reach
//! other servers.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};

use runtime::{FetchAnswer, FetchQuestion, Outside};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};

#[derive(Serialize)]
pub struct Asked {
    id: u64,
    question: FetchQuestion,
}

/// What a test sends to answer one.
#[derive(Deserialize)]
pub struct Answered {
    id: u64,
    answer: Option<FetchAnswer>,
    /// Used if there is no answer.
    #[serde(default)]
    error: String,
}

type Reply = oneshot::Sender<Result<FetchAnswer, String>>;

#[derive(Default)]
struct State {
    /// `None` until the test says that it answers.
    queue: Option<mpsc::UnboundedSender<Asked>>,
    asked: Option<Arc<AsyncMutex<mpsc::UnboundedReceiver<Asked>>>>,
    waiting: HashMap<u64, Reply>,
    /// Counts through all tests, so that a late answer fits nothing.
    last: u64,
}

#[derive(Clone, Default)]
pub struct Fetches(Arc<Mutex<State>>);

impl Fetches {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().expect("no thread panics with it")
    }

    /// Before each test, which must not get the requests of the one before.
    pub fn reset(&self) {
        let mut state = self.state();
        *state = State {
            last: state.last,
            ..State::default()
        };
    }

    pub fn outside(&self) -> Outside {
        let fetches = self.clone();
        Outside::Test(Box::new(move |question| Box::pin(fetches.ask(question))))
    }

    fn ask(
        &self,
        question: FetchQuestion,
    ) -> impl Future<Output = Result<FetchAnswer, String>> + Send + use<> {
        let mut state = self.state();
        let (reply, answer) = oneshot::channel();
        state.last += 1;
        let id = state.last;
        let sent = state
            .queue
            .as_ref()
            .is_some_and(|queue| queue.send(Asked { id, question }).is_ok());
        if sent {
            state.waiting.insert(id, reply);
        }
        drop(state);
        async move {
            match sent {
                true => answer.await.unwrap_or(Err("the test has ended".into())),
                false => Err("tests reach no other servers. Answer with app.onFetch".into()),
            }
        }
    }

    /// Notes at once that the test answers, and then waits for a request.
    pub fn next(&self) -> Pin<Box<dyn Future<Output = Option<Asked>> + Send>> {
        let mut state = self.state();
        let asked = match &state.asked {
            Some(asked) => asked.clone(),
            None => {
                let (send, asked) = mpsc::unbounded_channel();
                let asked = Arc::new(AsyncMutex::new(asked));
                state.queue = Some(send);
                state.asked = Some(asked.clone());
                asked
            }
        };
        Box::pin(async move { asked.lock().await.recv().await })
    }

    pub fn answer(&self, answered: Answered) {
        if let Some(reply) = self.state().waiting.remove(&answered.id) {
            let _ = reply.send(answered.answer.ok_or(answered.error));
        }
    }
}
