//! Messages between the server and its workers: a length, then JSON.
//!
//! The server must treat everything it reads here as hostile. A worker that does
//! not follow the protocol gets killed.

use std::io::{self, Write};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

/// The longest JSON text an endpoint may return.
pub const MAX_OUTPUT: usize = 8 * 1024 * 1024;
/// Also holds logs and errors, which have limits of their own.
const MAX_FRAME: usize = MAX_OUTPUT + 4 * 1024 * 1024;
/// The longest JSON text that a request of a handler may get. Leaves space for
/// what else is in the message.
pub const MAX_ANSWER: usize = MAX_FRAME - 1024;

#[derive(Serialize, Deserialize)]
pub enum ToWorker {
    Call(Call),
    /// To the request with this number.
    Answer(u32, Box<RawValue>),
    /// Make a fresh runtime for the next call, and say when it is ready.
    Prepare,
}

#[derive(Serialize, Deserialize)]
pub struct Call {
    /// Its place in the list of endpoints.
    pub endpoint: u32,
    pub input: Box<RawValue>,
    pub time: Duration,
    /// Bytes of heap, and as many again for `ArrayBuffer`s.
    pub memory: usize,
    /// Whether the next call of this endpoint may get the same runtime.
    pub reuse: bool,
    pub requests: Requests,
    /// An object with what the handler gets as `env`, `settings`, `features`
    /// and `user`.
    pub values: Box<RawValue>,
}

/// What a handler may ask the server for. This only decides which functions it
/// gets. What it asks for is checked by the server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Requests {
    pub fetch: bool,
    pub db: bool,
    /// Anything, for tests.
    pub any: bool,
}

impl Requests {
    pub fn is_none(self) -> bool {
        self == Self::default()
    }
}

#[derive(Serialize, Deserialize)]
pub enum FromWorker {
    /// A fresh runtime waits for a call.
    Ready,
    /// With a number that its answer must have.
    Request(u32, Box<RawValue>),
    Reply(Reply),
}

#[derive(Serialize, Deserialize)]
pub struct Reply {
    pub outcome: Outcome,
    /// Each with its level, as `log::Level::from_number` reads it.
    pub logs: Vec<(u32, String)>,
    pub logs_dropped: u64,
    /// What `track` was given, unchecked.
    #[serde(default)]
    pub tracked: Vec<String>,
    /// Bytes of the heap in use when the call ended.
    pub memory: u64,
    /// Whether the runtime now waits for another call of the same endpoint.
    pub kept: bool,
}

#[derive(Serialize, Deserialize)]
pub enum Outcome {
    Done(Box<RawValue>),
    Failed(String),
    /// One of the endpoint's errors, by its code.
    Declared(String),
    Time,
    Memory,
}

/// What the loading process sends first. The snapshot follows if it went well.
pub type LoadResult = Result<String, String>;

fn encode(message: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut frame = vec![0; 4];
    serde_json::to_writer(&mut frame, message)?;
    let length = (frame.len() - 4) as u32;
    frame[..4].copy_from_slice(&length.to_be_bytes());
    Ok(frame)
}

pub(crate) fn length(header: [u8; 4]) -> io::Result<usize> {
    let length = u32::from_be_bytes(header) as usize;
    if length > MAX_FRAME {
        return Err(io::Error::other("message too long"));
    }
    Ok(length)
}

pub async fn send(
    stream: &mut (impl AsyncWriteExt + Unpin),
    message: &impl Serialize,
) -> io::Result<()> {
    stream.write_all(&encode(message)?).await
}

pub async fn receive<T: DeserializeOwned>(
    stream: &mut (impl AsyncReadExt + Unpin),
) -> io::Result<T> {
    let mut header = [0; 4];
    stream.read_exact(&mut header).await?;
    let mut text = vec![0; length(header)?];
    stream.read_exact(&mut text).await?;
    Ok(serde_json::from_slice(&text)?)
}

/// For processes that have nothing else to do meanwhile.
pub fn send_now(stream: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    stream.write_all(&encode(message)?)
}

/// A connection on which messages can arrive at any time. Waiting for the next
/// one can be given up and started again without losing part of it.
pub struct Connection {
    stream: UnixStream,
    received: Vec<u8>,
}

impl Connection {
    pub fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            received: Vec::new(),
        }
    }

    pub async fn send(&mut self, message: &impl Serialize) -> io::Result<()> {
        send(&mut self.stream, message).await
    }

    pub async fn receive<T: DeserializeOwned>(&mut self) -> io::Result<T> {
        loop {
            if let Some((header, rest)) = self.received.split_first_chunk() {
                let length = length(*header)?;
                if let Some(text) = rest.get(..length) {
                    let message = serde_json::from_slice(text)?;
                    self.received.drain(..4 + length);
                    // Do not hold on to the memory of one large message.
                    self.received.shrink_to(64 * 1024);
                    return Ok(message);
                }
            }
            if self.stream.read_buf(&mut self.received).await? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    }
}
