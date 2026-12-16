//! One thread that owns one runtime at a time and works through calls. Shared
//! by both layouts, so only the way calls and queries travel differs.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll};

use spike_engine::HostDb;
use spike_limits::{Failure, Limited, Limits};
use tokio::sync::oneshot;

use crate::server::{Job, Outcome};
use crate::wire::{Kind, Wire};
use crate::{Options, db};

/// Where a database answer goes.
type Answer = oneshot::Sender<Result<String, String>>;

const APP: &str = include_str!("../app/app.js");

pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::task::LocalSet::new().block_on(&event_loop(), future)
}

pub fn event_loop() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

async fn load(snapshot: &'static [u8], db: &HostDb) -> Limited {
    let loaded = Limited::load_with(APP, Some(snapshot), Limits::default(), Some(db.clone())).await;
    loaded.unwrap_or_else(|failure| panic!("app does not load: {failure:?}"))
}

/// `ready` runs once, when the first runtime has loaded.
async fn run<J: 'static>(
    options: &Options,
    snapshot: &'static [u8],
    db: HostDb,
    calls: async_channel::Receiver<(J, String)>,
    mut done: impl FnMut(J, Result<String, Failure>),
    ready: impl FnOnce(),
) {
    let mut runtime = load(snapshot, &db).await;
    ready();
    if options.overlap > 1 {
        loop {
            {
                let mut next = pin!(calls.clone());
                let next = |cx: &mut Context| -> Poll<Option<(J, String)>> {
                    futures_next(next.as_mut(), cx)
                };
                runtime.serve(options.overlap, next, &mut done).await;
            }
            if calls.is_closed() && calls.is_empty() {
                return;
            }
            drop(runtime);
            runtime = load(snapshot, &db).await;
        }
    }
    while let Ok((job, input)) = calls.recv().await {
        let result = runtime.call_text(&input).await;
        let broken = matches!(result, Err(Failure::Time | Failure::Memory));
        done(job, result);
        // Replaced after answering, so the caller does not wait for it.
        if options.fresh || broken {
            drop(runtime);
            runtime = load(snapshot, &db).await;
        }
    }
}

fn futures_next<T>(
    channel: std::pin::Pin<&mut async_channel::Receiver<T>>,
    cx: &mut Context,
) -> Poll<Option<T>> {
    use futures_core::Stream;
    channel.poll_next(cx)
}

/// Together: calls and queries stay in this process.
pub fn run_in_thread(
    options: Options,
    snapshot: &'static [u8],
    jobs: async_channel::Receiver<Job>,
) {
    let query: HostDb = Rc::new(|request| Box::pin(async move { db::run(&request) }));
    block_on(async {
        let (send, calls) = async_channel::bounded(1);
        tokio::task::spawn_local(async move {
            while let Ok(Job { input, reply }) = jobs.recv().await {
                if send.send((reply, input)).await.is_err() {
                    return;
                }
            }
        });
        let done = |reply: oneshot::Sender<Outcome>, result: Result<String, Failure>| {
            let _ = reply.send(Outcome::from(result));
        };
        run(&options, snapshot, query, calls, done, || {}).await;
    });
}

#[cfg(all(feature = "probe", target_os = "linux"))]
fn run_probe(request: &str) -> Option<String> {
    let request: serde_json::Value = serde_json::from_str(request).ok()?;
    if request["sql"] != "probe" {
        return None;
    }
    let results = spike_sandbox::probe::run(request["params"][0].as_str()?);
    Some(serde_json::to_string(&results).unwrap())
}

/// Apart: this process holds nothing but one socket per runtime.
pub fn run_on_socket(options: Options, snapshot: &'static [u8], stream: UnixStream) {
    block_on(async {
        let wire = Rc::new(Wire::new(stream).unwrap());
        let waiting: Rc<RefCell<HashMap<u64, Answer>>> = Rc::default();
        let query: HostDb = {
            let (wire, waiting, next) = (wire.clone(), waiting.clone(), Cell::new(0));
            Rc::new(move |request| {
                #[cfg(all(feature = "probe", target_os = "linux"))]
                if let Some(answer) = run_probe(&request) {
                    return Box::pin(async move { Ok(answer) });
                }
                let id = next.replace(next.get() + 1);
                let (send, answer) = oneshot::channel();
                waiting.borrow_mut().insert(id, send);
                let sent = wire.send(Kind::Query, id, &request);
                Box::pin(async move {
                    sent.map_err(|error| error.to_string())?;
                    answer.await.map_err(|error| error.to_string())?
                })
            })
        };
        let (send, calls) = async_channel::unbounded();
        let reader = {
            let wire = wire.clone();
            tokio::task::spawn_local(async move {
                while let Ok(frame) = wire.recv().await {
                    let answer = match frame.kind {
                        Kind::Call => {
                            let _ = send.try_send((frame.id, frame.text));
                            continue;
                        }
                        Kind::Rows => Ok(frame.text),
                        _ => Err(frame.text),
                    };
                    if let Some(asked) = waiting.borrow_mut().remove(&frame.id) {
                        let _ = asked.send(answer);
                    }
                }
                // The server is gone. There is nothing left to do.
                std::process::exit(0);
            })
        };
        let done = |id, result: Result<String, Failure>| {
            let _ = match Outcome::from(result) {
                Outcome::Done(text) => wire.send(Kind::Done, id, &text),
                Outcome::Failed(text) => wire.send(Kind::Failed, id, &text),
            };
        };
        let ready = || wire.send(Kind::Ready, 0, "").unwrap();
        run(&options, snapshot, query, calls, done, ready).await;
        reader.abort();
    });
}
