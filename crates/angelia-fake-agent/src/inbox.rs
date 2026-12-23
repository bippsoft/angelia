//! Input from the driver and output to it.
//!
//! Each input source has a thread that sends its events into one channel.
//! A step waits on the sources it cares about, and events from the other
//! sources stay queued in arrival order until a later step asks for them.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Instant;

use serde_json::Value;

use crate::Failure;

pub enum Event {
    /// One line from stdin, without its line ending.
    Line(String),
    /// stdin reached end of file.
    Eof,
    /// One JSON message from the MCP permission server.
    Mcp(Value),
    /// The MCP permission server closed its stdout.
    McpClosed,
    /// SIGINT arrived.
    Interrupt,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Stdin,
    Mcp,
    Signal,
}

impl Event {
    fn source(&self) -> Source {
        match self {
            Event::Line(_) | Event::Eof => Source::Stdin,
            Event::Mcp(_) | Event::McpClosed => Source::Mcp,
            Event::Interrupt => Source::Signal,
        }
    }
}

pub struct Inbox {
    tx: Sender<Event>,
    rx: Receiver<Event>,
    queued: VecDeque<Event>,
}

impl Inbox {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            queued: VecDeque::new(),
        }
    }

    pub fn sender(&self) -> Sender<Event> {
        self.tx.clone()
    }

    pub fn spawn_stdin(&self) {
        spawn_lines(std::io::stdin(), self.sender(), Event::Line, || Event::Eof);
    }

    /// The next event from one of `sources`, or `None` once `deadline` has
    /// passed. Without a deadline it waits as long as it takes.
    pub fn next(&mut self, sources: &[Source], deadline: Option<Instant>) -> Option<Event> {
        if let Some(at) = self
            .queued
            .iter()
            .position(|event| sources.contains(&event.source()))
        {
            return self.queued.remove(at);
        }
        loop {
            let event = match deadline {
                None => self.rx.recv().ok()?,
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    match self.rx.recv_timeout(left) {
                        Ok(event) => event,
                        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                            return None;
                        }
                    }
                }
            };
            if sources.contains(&event.source()) {
                return Some(event);
            }
            self.queued.push_back(event);
        }
    }
}

/// Reads `input` line by line on its own thread. Blank lines are skipped and
/// invalid UTF-8 is replaced, so a malformed line still reaches the parser.
pub fn spawn_lines<R, L, E>(input: R, tx: Sender<Event>, line: L, end: E)
where
    R: Read + Send + 'static,
    L: Fn(String) -> Event + Send + 'static,
    E: FnOnce() -> Event + Send + 'static,
{
    std::thread::spawn(move || {
        let mut reader = BufReader::new(input);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&buf);
                    let text = text.trim_end_matches(['\n', '\r']);
                    if text.trim().is_empty() {
                        continue;
                    }
                    if tx.send(line(text.to_owned())).is_err() {
                        return;
                    }
                }
            }
        }
        let _ = tx.send(end());
    });
}

/// stdout, written one JSON line at a time and flushed after each.
pub struct Output;

impl Output {
    pub fn new() -> Self {
        Self
    }

    pub fn line(&self, value: &Value) -> Result<(), Failure> {
        let mut out = std::io::stdout().lock();
        serde_json::to_writer(&mut out, value)
            .map_err(std::io::Error::from)
            .and_then(|()| out.write_all(b"\n"))
            .and_then(|()| out.flush())
            .map_err(|err| Failure::Mismatch(format!("cannot write to stdout: {err}")))
    }
}
