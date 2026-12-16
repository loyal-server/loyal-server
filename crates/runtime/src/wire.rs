//! Messages between the server and its workers: a length, then JSON.
//!
//! The server must treat everything it reads here as hostile. A worker that does
//! not follow the protocol gets killed.

use std::io::{self, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The longest JSON text an endpoint may return.
pub const MAX_OUTPUT: usize = 8 * 1024 * 1024;
/// Also holds logs and errors, which have limits of their own.
const MAX_FRAME: usize = MAX_OUTPUT + 4 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub struct Call {
    /// Its place in the list of endpoints.
    pub endpoint: u32,
    pub input: Box<RawValue>,
}

#[derive(Serialize, Deserialize)]
pub enum FromWorker {
    /// The app is loaded and the runtime waits for a call.
    Ready,
    Reply(Reply),
}

#[derive(Serialize, Deserialize)]
pub struct Reply {
    pub outcome: Outcome,
    pub logs: Vec<String>,
    pub logs_dropped: u64,
}

#[derive(Serialize, Deserialize)]
pub enum Outcome {
    Done(Box<RawValue>),
    Failed(String),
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

fn length(header: [u8; 4]) -> io::Result<usize> {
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

/// For workers, whose threads have nothing else to do meanwhile.
pub fn send_now(stream: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    stream.write_all(&encode(message)?)
}

pub fn receive_now<T: DeserializeOwned>(stream: &mut impl Read) -> io::Result<T> {
    let mut header = [0; 4];
    stream.read_exact(&mut header)?;
    let mut text = vec![0; length(header)?];
    stream.read_exact(&mut text)?;
    Ok(serde_json::from_slice(&text)?)
}
