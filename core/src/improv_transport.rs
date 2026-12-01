// ABOUTME: Carries Improv Serial frames over a byte port shared with log output: bounded non-blocking reads
// ABOUTME: into the decoder, and each reply as one write that starts and ends a line. No device types.

//! The port is the board's console: commands arrive between and around whatever the computer
//! sends, and replies leave among the firmware's own log lines.
//!
//! The reference client (improv-wifi/sdk-serial-js, `ImprovSerial._processInput`) accepts a
//! frame only at the start of a line and then counts bytes by the frame's length field. So a
//! reply goes out as a newline, the frame and a newline, in a single `write` call. The port's
//! `write` must put that buffer on the wire without interleaving other output; the firmware's
//! console port does so under the locks its log output takes.

use std::io::{self, Read, Write};

use crate::improv::{self, Decoder, Response};
use crate::provisioning::Event;

/// One poll reads at most about this many bytes, so a sender that never stops cannot hold the
/// caller. The rest waits in the port for the next poll.
pub const MAX_BYTES_PER_POLL: usize = 1024;

const READ_CHUNK_BYTES: usize = 64;

/// The bytes to write for one frame: a newline, the frame, a newline. The leading newline ends
/// any line that a writer outside the port's lock left unfinished.
pub fn wire(frame: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(frame.len() + 2);
    bytes.push(b'\n');
    bytes.extend_from_slice(frame);
    bytes.push(b'\n');
    bytes
}

/// The Improv side of a serial port. `P` reads without waiting: it reports "nothing yet" as
/// `WouldBlock` or as a read of zero bytes.
pub struct Transport<P> {
    port: P,
    decoder: Decoder,
    /// When the last byte arrived, while a pause could still abandon a frame.
    last_byte_ms: Option<u64>,
}

impl<P: Read + Write> Transport<P> {
    pub fn new(port: P) -> Self {
        Self {
            port,
            decoder: Decoder::new(),
            last_byte_ms: None,
        }
    }

    pub fn port_mut(&mut self) -> &mut P {
        &mut self.port
    }

    pub fn into_port(self) -> P {
        self.port
    }

    /// Takes the bytes the port holds and appends one event for each frame they complete.
    /// `now_ms` is any monotonic clock; a frame that stops arriving for
    /// [`improv::FRAME_IDLE_MS`] is abandoned. A read error is returned after the bytes read
    /// before it were used; the next poll carries on.
    pub fn poll(&mut self, now_ms: u64, events: &mut Vec<Event>) -> io::Result<()> {
        let mut chunk = [0; READ_CHUNK_BYTES];
        let mut taken = 0;
        let mut outcome = Ok(());
        while taken < MAX_BYTES_PER_POLL {
            match self.port.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => {
                    taken += count;
                    for &byte in &chunk[..count] {
                        match self.decoder.push(byte) {
                            Some(Ok(command)) => events.push(Event::Command(command)),
                            Some(Err(error)) => events.push(Event::DecodeFailed(error)),
                            None => {}
                        }
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    break
                }
                Err(error) => {
                    outcome = Err(error);
                    break;
                }
            }
        }
        // The chunk may hold part of a password.
        chunk.fill(0);
        if taken > 0 {
            self.last_byte_ms = Some(now_ms);
        } else if let Some(last) = self.last_byte_ms {
            if self.decoder.idle(now_ms.saturating_sub(last)) {
                self.last_byte_ms = None;
            }
        }
        outcome
    }

    /// Writes one reply as a single `write_all` of [`wire`]'s bytes, then flushes.
    pub fn send(&mut self, response: &Response) -> io::Result<()> {
        let frame = improv::encode(response)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        self.port.write_all(&wire(&frame))?;
        self.port.flush()
    }
}
