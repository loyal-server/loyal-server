//! Messages between the server and a runtime: length, kind, id, then text.

use std::cell::RefCell;
use std::io;

use bytes::{Buf, BufMut, BytesMut};
use tokio::net::UnixStream;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Worker to server: loaded and waiting for work.
    Ready,
    /// Server to worker: one endpoint call.
    Call,
    /// Worker to server: the call's result, or why it failed.
    Done,
    Failed,
    /// Worker to server: a database request. Answered by the next two.
    Query,
    Rows,
    QueryFailed,
}

const KINDS: [Kind; 7] = [
    Kind::Ready,
    Kind::Call,
    Kind::Done,
    Kind::Failed,
    Kind::Query,
    Kind::Rows,
    Kind::QueryFailed,
];
const HEADER: usize = 13;
/// A worker is not trusted, so it cannot make the server buffer without end.
const MAX_FRAME: usize = 8 * 1024 * 1024;

pub struct Frame {
    pub kind: Kind,
    pub id: u64,
    pub text: String,
}

pub struct Wire {
    stream: UnixStream,
    input: RefCell<BytesMut>,
    output: RefCell<BytesMut>,
}

impl Wire {
    pub fn new(stream: std::os::unix::net::UnixStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        let stream = UnixStream::from_std(stream)?;
        Ok(Self {
            stream,
            input: RefCell::default(),
            output: RefCell::default(),
        })
    }

    /// Queues a frame and sends what fits now. `recv` sends any remainder.
    pub fn send(&self, kind: Kind, id: u64, text: &str) -> io::Result<()> {
        {
            let mut output = self.output.borrow_mut();
            output.put_u32((text.len() + HEADER - 4) as u32);
            output.put_u8(kind as u8);
            output.put_u64(id);
            output.put_slice(text.as_bytes());
        }
        self.flush()
    }

    fn flush(&self) -> io::Result<()> {
        let mut output = self.output.borrow_mut();
        while !output.is_empty() {
            match self.stream.try_write(&output) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(sent) => output.advance(sent),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Safe to cancel: partial frames stay buffered.
    pub async fn recv(&self) -> io::Result<Frame> {
        loop {
            if let Some(frame) = self.parse()? {
                return Ok(frame);
            }
            let waiting = !self.output.borrow().is_empty();
            let interest = if waiting {
                tokio::io::Interest::READABLE | tokio::io::Interest::WRITABLE
            } else {
                tokio::io::Interest::READABLE
            };
            let ready = self.stream.ready(interest).await?;
            if ready.is_writable() {
                self.flush()?;
            }
            if ready.is_readable() {
                let mut input = self.input.borrow_mut();
                input.reserve(16 * 1024);
                match self.stream.try_read_buf(&mut *input) {
                    Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }

    fn parse(&self) -> io::Result<Option<Frame>> {
        let mut input = self.input.borrow_mut();
        if input.len() < 4 {
            return Ok(None);
        }
        let length = u32::from_be_bytes(input[..4].try_into().unwrap()) as usize;
        if !(HEADER - 4..=MAX_FRAME).contains(&length) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if input.len() < 4 + length {
            return Ok(None);
        }
        let mut frame = input.split_to(4 + length);
        frame.advance(4);
        let kind = *KINDS
            .get(frame.get_u8() as usize)
            .ok_or(io::ErrorKind::InvalidData)?;
        let id = frame.get_u64();
        let text = String::from_utf8(frame.to_vec()).map_err(|_| io::ErrorKind::InvalidData)?;
        Ok(Some(Frame { kind, id, text }))
    }
}
