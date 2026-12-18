//! Accepts connections, and ends those that only take up space: clients that
//! send too slowly, stop reading, or stay without asking for anything.

use std::io;
use std::net::IpAddr;
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::Request;
use axum::http::Response;
use hyper::body::{Frame, Incoming, SizeHint};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::time::{Instant, sleep_until, timeout};

use crate::log::{log_error, log_warn};

/// How long unfinished requests get when the server stops.
const STOP_TIME: Duration = Duration::from_secs(10);
/// How long to go on reading a request that is already answered.
const LEFTOVER_TIME: Duration = Duration::from_secs(10);
/// All header lines together.
const MAX_HEAD: usize = 32 * 1024;

#[derive(Clone, Copy)]
pub struct Limits {
    /// For the first line and headers of a request.
    pub head: Duration,
    /// Without a request, after an earlier one. Longer than usual proxies keep
    /// connections, since one that we close just as they use it loses a request.
    pub idle: Duration,
    /// For a client that does not take what we send.
    pub stalled: Duration,
    /// Connections at the same time.
    pub most: usize,
}

impl Limits {
    /// Allows itself as many open files as it needs, or uses what it gets.
    pub fn for_this_system() -> Self {
        const MOST: usize = 10_000;
        /// Programs often start with few, though the system allows many more.
        const FILES: u64 = 32 * 1024;
        use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
        let Rlimit { current, maximum } = getrlimit(Resource::Nofile);
        if current.is_some_and(|current| current < FILES) {
            let wanted = Rlimit {
                current: Some(maximum.map_or(FILES, |maximum| maximum.min(FILES))),
                maximum,
            };
            let _ = setrlimit(Resource::Nofile, wanted);
        }
        let files = getrlimit(Resource::Nofile).current;
        // Workers and their requests to other servers need files too.
        let most = files.map_or(MOST, |files| (files as usize / 2).clamp(1, MOST));
        Self {
            head: Duration::from_secs(10),
            idle: Duration::from_secs(150),
            stalled: Duration::from_secs(30),
            most,
        }
    }
}

/// What a connection waits for.
enum Waiting {
    /// A request, or the rest of its head.
    Head { since: Instant },
    /// The next request, of which nothing has arrived.
    Idle { since: Instant },
    /// Us. Reading the body and running endpoints have limits of their own.
    Answer,
}

struct Clock {
    limits: Limits,
    waiting: Waiting,
    /// Since when the client has taken nothing, though there is something.
    stalled: Option<Instant>,
    /// The last request was answered before all of it had arrived.
    has_leftover: bool,
}

type SharedClock = Arc<Mutex<Clock>>;

fn set(clock: &SharedClock, waiting: Waiting) {
    clock.lock().expect("no thread panics with it").waiting = waiting;
}

impl Clock {
    /// When to give up.
    fn end(&self) -> Option<Instant> {
        let waiting = match self.waiting {
            Waiting::Head { since } => Some(since + self.limits.head),
            Waiting::Idle { since } => Some(since + self.limits.idle),
            Waiting::Answer => None,
        };
        let stalled = self.stalled.map(|since| since + self.limits.stalled);
        waiting.into_iter().chain(stalled).min()
    }
}

/// Notes when something moves.
struct Watched {
    stream: TcpStream,
    clock: SharedClock,
}

impl Watched {
    fn wrote(&self, result: &Poll<io::Result<usize>>) {
        let mut clock = self.clock.lock().expect("no thread panics with it");
        match result {
            Poll::Pending => drop(clock.stalled.get_or_insert_with(Instant::now)),
            Poll::Ready(_) => clock.stalled = None,
        }
    }
}

impl AsyncRead for Watched {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buffer.filled().len();
        let result = ready!(Pin::new(&mut self.stream).poll_read(context, buffer));
        if buffer.filled().len() > before {
            let mut clock = self.clock.lock().expect("no thread panics with it");
            if matches!(clock.waiting, Waiting::Idle { .. }) {
                let since = Instant::now();
                clock.waiting = Waiting::Head { since };
            }
        }
        Poll::Ready(result)
    }
}

impl AsyncWrite for Watched {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.stream).poll_write(context, bytes);
        self.wrote(&result);
        result
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.stream).poll_write_vectored(context, bytes);
        self.wrote(&result);
        result
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}

/// A request's body.
struct Input {
    body: Incoming,
    is_complete: bool,
    clock: SharedClock,
}

impl Drop for Input {
    fn drop(&mut self) {
        let has_leftover = !self.is_complete && !self.body.is_end_stream();
        let mut clock = self.clock.lock().expect("no thread panics with it");
        clock.has_leftover = has_leftover;
    }
}

impl HttpBody for Input {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        let frame = ready!(Pin::new(&mut self.body).poll_frame(context));
        self.is_complete = !matches!(frame, Some(Ok(_)));
        Poll::Ready(frame)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// An answer's content. The connection is idle once this is dropped.
struct Content {
    body: Body,
    clock: SharedClock,
}

impl Drop for Content {
    fn drop(&mut self) {
        let since = Instant::now();
        set(&self.clock, Waiting::Idle { since });
    }
}

impl HttpBody for Content {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.body).poll_frame(context)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// Until `stopping` is true and all requests are answered.
pub async fn serve<A>(
    listener: TcpListener,
    limits: Limits,
    mut stopping: watch::Receiver<bool>,
    answer: impl Fn(Request, IpAddr) -> A + Clone + Send + Sync + 'static,
) where
    A: Future<Output = Response<Body>> + Send + 'static,
{
    let places = Arc::new(Semaphore::new(limits.most));
    let mut warned: Option<Instant> = None;
    loop {
        let accepting = async {
            if places.available_permits() == 0
                && warned.is_none_or(|at| at.elapsed() > Duration::from_secs(60))
            {
                warned = Some(Instant::now());
                log_warn!(
                    "all {} connections are in use, so new ones have to wait",
                    limits.most
                );
            }
            // The system holds new ones back meanwhile.
            let place = places.clone().acquire_owned().await;
            (place.expect("is never closed"), listener.accept().await)
        };
        let (place, accepted) = tokio::select! {
            accepted = accepting => accepted,
            _ = stopping.wait_for(|stop| *stop) => break,
        };
        match accepted {
            Ok((stream, peer)) => {
                let (stopping, answer) = (stopping.clone(), answer.clone());
                let answer = move |request| answer(request, peer.ip());
                tokio::spawn(async move {
                    talk(stream, limits, stopping, answer).await;
                    drop(place);
                });
            }
            Err(error) => {
                let is_theirs = matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionRefused
                );
                if !is_theirs {
                    // Most likely too many open files. Some close soon.
                    log_error!("cannot accept a connection: {error}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }
    drop(listener);
    // All places are free once every connection has ended.
    let ended = places.acquire_many(limits.most as u32);
    let _ = timeout(STOP_TIME, ended).await;
}

async fn talk<A>(
    stream: TcpStream,
    limits: Limits,
    mut stopping: watch::Receiver<bool>,
    answer: impl Fn(Request) -> A,
) where
    A: Future<Output = Response<Body>>,
{
    // Answers are sent in one piece, so waiting for more gains nothing.
    let _ = stream.set_nodelay(true);
    let since = Instant::now();
    let clock = Arc::new(Mutex::new(Clock {
        limits,
        waiting: Waiting::Head { since },
        stalled: None,
        has_leftover: false,
    }));
    let service = service_fn(|request: hyper::Request<Incoming>| {
        set(&clock, Waiting::Answer);
        let answered = answer(request.map(|body| {
            let clock = clock.clone();
            Body::new(Input {
                body,
                is_complete: false,
                clock,
            })
        }));
        let clock = clock.clone();
        Box::pin(async move {
            let response = answered.await;
            Ok::<_, std::convert::Infallible>(response.map(|body| Content { body, clock }))
        })
    });
    let stream = TokioIo::new(Watched {
        stream,
        clock: clock.clone(),
    });
    let mut connection = hyper::server::conn::http1::Builder::new()
        // We keep the time ourselves: this one would also end idle connections.
        .header_read_timeout(None)
        .max_header_size(MAX_HEAD)
        // For each connection, and 400 KB if we do not say.
        .max_buf_size(2 * MAX_HEAD)
        .serve_connection(stream, service);
    let mut alarm = pin!(sleep_until(since + limits.head));
    let mut stop = pin!(stopping.wait_for(|stop| *stop));
    let mut is_stopping = false;
    let is_done = std::future::poll_fn(|context| {
        if !is_stopping && stop.as_mut().poll(context).is_ready() {
            is_stopping = true;
            Pin::new(&mut connection).graceful_shutdown();
        }
        // Errors are the client's doing, such as leaving early.
        if let Poll::Ready(result) = connection.poll_without_shutdown(context) {
            return Poll::Ready(result.is_ok());
        }
        // Everything that moves the end happens in the line above.
        let end = clock.lock().expect("no thread panics with it").end();
        let Some(end) = end else {
            return Poll::Pending;
        };
        if alarm.deadline() != end {
            alarm.as_mut().reset(end);
        }
        alarm.as_mut().poll(context).map(|()| false)
    })
    .await;
    if !is_done {
        return;
    }
    let mut stream = connection.into_parts().io.into_inner().stream;
    let _ = stream.shutdown().await;
    // Systems throw away an answer that the client has not read yet when we close
    // while it still sends.
    let has_leftover = clock.lock().expect("no thread panics with it").has_leftover;
    if has_leftover {
        let mut nowhere = tokio::io::sink();
        let reading = tokio::io::copy(&mut stream, &mut nowhere);
        let _ = timeout(LEFTOVER_TIME, reading).await;
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncReadExt;

    use super::*;

    const LIMITS: Limits = Limits {
        head: Duration::from_millis(300),
        idle: Duration::from_millis(900),
        stalled: Duration::from_millis(500),
        most: 3,
    };
    const GET: &[u8] = b"GET / HTTP/1.1\r\nhost: a\r\n\r\n";

    struct Running {
        address: std::net::SocketAddr,
        stop: watch::Sender<bool>,
        ended: tokio::task::JoinHandle<()>,
    }

    /// `/large` is more than systems keep for a client, and `/slow` takes longer
    /// than any limit.
    async fn start() -> Running {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopping) = watch::channel(false);
        let answer = |request: Request, _| async move {
            match request.uri().path() {
                "/large" => Response::new(Body::from(vec![b'a'; 64 << 20])),
                "/slow" => {
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    Response::new(Body::from("slow"))
                }
                _ => Response::new(Body::from("ok")),
            }
        };
        let ended = tokio::spawn(serve(listener, LIMITS, stopping, answer));
        Running {
            address,
            stop,
            ended,
        }
    }

    impl Running {
        async fn connect(&self) -> TcpStream {
            TcpStream::connect(self.address).await.unwrap()
        }
    }

    /// Waits for an answer that ends with `end`.
    async fn read(stream: &mut TcpStream, end: &str) -> String {
        let mut text = String::new();
        while !text.ends_with(end) {
            let mut part = [0; 1024];
            let length = timeout(Duration::from_secs(5), stream.read(&mut part)).await;
            let length = length.expect("an answer").unwrap_or(0);
            assert!(length > 0, "closed after {text:?}");
            text += std::str::from_utf8(&part[..length]).unwrap();
        }
        text
    }

    /// How long it takes until the server closes the connection.
    async fn closes(stream: &mut TcpStream) -> Duration {
        let start = Instant::now();
        let mut rest = Vec::new();
        let closed = timeout(Duration::from_secs(5), stream.read_to_end(&mut rest)).await;
        let _ = closed.expect("the connection is closed");
        start.elapsed()
    }

    #[track_caller]
    fn about(time: Duration, expected: u64) {
        let expected = Duration::from_millis(expected);
        let is_about = time + Duration::from_millis(60) > expected && time < expected * 3;
        assert!(is_about, "{time:?} instead of {expected:?}");
    }

    #[tokio::test]
    async fn requests_must_arrive_in_time() {
        let server = start().await;
        let mut silent = server.connect().await;
        about(closes(&mut silent).await, 300);
        // Sending a little now and then does not help.
        let mut slow = server.connect().await;
        let start = Instant::now();
        for byte in GET.iter().cycle().take(60) {
            if slow.write_all(&[*byte]).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if start.elapsed() > Duration::from_millis(900) {
                break;
            }
        }
        about(closes(&mut slow).await + Duration::from_millis(300), 300);
        // The same after an earlier request.
        let mut second = server.connect().await;
        second.write_all(GET).await.unwrap();
        read(&mut second, "ok").await;
        second.write_all(b"GET").await.unwrap();
        about(closes(&mut second).await, 300);
    }

    #[tokio::test]
    async fn idle_connections_stay_a_while() {
        let server = start().await;
        let mut stream = server.connect().await;
        for _ in 0..3 {
            stream.write_all(GET).await.unwrap();
            read(&mut stream, "ok").await;
            // Longer than a head may take.
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        stream.write_all(GET).await.unwrap();
        read(&mut stream, "ok").await;
        about(closes(&mut stream).await, 900);
        // Waiting for our answer is not the client's fault.
        let mut stream = server.connect().await;
        let request = b"GET /slow HTTP/1.1\r\nhost: a\r\n\r\n";
        stream.write_all(request).await.unwrap();
        read(&mut stream, "slow").await;
    }

    #[tokio::test]
    async fn clients_must_take_their_answer() {
        let server = start().await;
        let request = b"GET /large HTTP/1.1\r\nhost: a\r\n\r\n";
        let mut stuck = server.connect().await;
        stuck.write_all(request).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        // What the system had kept for us still arrives, but not the rest.
        let mut received = Vec::new();
        let _ = stuck.read_to_end(&mut received).await;
        assert!(received.len() < 64 << 20, "{}", received.len());
        // One that is only slow gets everything.
        let mut slow = server.connect().await;
        slow.write_all(request).await.unwrap();
        let (mut part, mut received) = (vec![0; 8 << 20], 0);
        while received < 64 << 20 {
            let length = slow.read(&mut part).await.unwrap();
            assert!(length > 0, "cut off after {received}");
            received += length;
            if received % 7 == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }

    #[tokio::test]
    async fn new_connections_wait_for_a_place() {
        let server = start().await;
        let mut full = Vec::new();
        for _ in 0..LIMITS.most {
            let mut stream = server.connect().await;
            stream.write_all(GET).await.unwrap();
            read(&mut stream, "ok").await;
            full.push(stream);
        }
        let mut next = server.connect().await;
        next.write_all(GET).await.unwrap();
        let mut byte = [0];
        let early = timeout(Duration::from_millis(200), next.read(&mut byte)).await;
        assert!(early.is_err(), "answered while full");
        full.pop();
        read(&mut next, "ok").await;
    }

    #[tokio::test]
    async fn stopping_finishes_requests() {
        let server = start().await;
        let mut idle = server.connect().await;
        idle.write_all(GET).await.unwrap();
        read(&mut idle, "ok").await;
        let mut busy = server.connect().await;
        let request = b"GET /slow HTTP/1.1\r\nhost: a\r\n\r\n";
        busy.write_all(request).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        server.stop.send(true).unwrap();
        assert!(closes(&mut idle).await < Duration::from_millis(500));
        read(&mut busy, "slow").await;
        timeout(Duration::from_secs(2), server.ended)
            .await
            .unwrap()
            .unwrap();
        assert!(TcpStream::connect(server.address).await.is_err());
    }

    #[tokio::test]
    async fn large_heads_are_refused() {
        let server = start().await;
        let mut stream = server.connect().await;
        let request = format!(
            "GET / HTTP/1.1\r\nhost: a\r\nb: {}\r\n\r\n",
            "a".repeat(MAX_HEAD)
        );
        let _ = stream.write_all(request.as_bytes()).await;
        let mut start = [0; 12];
        stream.read_exact(&mut start).await.unwrap();
        assert_eq!(&start, b"HTTP/1.1 431");
    }
}
