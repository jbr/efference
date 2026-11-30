//! The cursor position as the controlling terminal reports it, for a prompt
//! whose output is not stdout (docs/operating.md).
//!
//! crossterm's own query writes its request to stdout, so a process whose
//! stdout is a pipe (`op run` pipes it to mask secrets) would send the request
//! into the pipe and wait for an answer that never comes. [`query`] writes the
//! request to the writer the prompt draws on and reads the reply from
//! `/dev/tty`, one byte at a time and no further than the reply's end, so what
//! was typed after it stays queued for the event reader. Bytes typed *before*
//! the reply arrives are read and dropped. The terminal must be in raw mode:
//! in cooked mode the reply is echoed and held until a newline.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

#[cfg(test)]
mod test;

/// How long a terminal gets to answer before the query fails.
const REPLY_TIMEOUT: Duration = Duration::from_millis(2000);

/// Device Status Report, cursor position: the terminal replies `ESC [ row ; col R`.
const REQUEST: &[u8] = b"\x1b[6n";

/// Ask the terminal where its cursor is and read the answer from `/dev/tty`.
/// The result is zero-based `(column, row)`, as crossterm reports it.
pub fn query(out: &mut impl Write) -> io::Result<(u16, u16)> {
    let mut tty = File::open("/dev/tty")?;
    out.write_all(REQUEST)?;
    out.flush()?;
    let deadline = Instant::now() + REPLY_TIMEOUT;
    let mut sequence: Vec<u8> = Vec::new();
    loop {
        let wait = deadline.saturating_duration_since(Instant::now());
        if wait.is_zero() || !readable(&tty, wait) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the terminal did not report its cursor position",
            ));
        }
        let mut byte = [0u8; 1];
        if tty.read(&mut byte)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        match byte[0] {
            0x1b => {
                sequence.clear();
                sequence.push(0x1b);
            }
            // A final byte ends a control sequence; one that is not the cursor
            // report (a key typed meanwhile) is dropped and the wait goes on.
            0x40..=0x7e if sequence.len() > 1 => {
                sequence.push(byte[0]);
                if let Some(position) = parse(&sequence) {
                    return Ok(position);
                }
                sequence.clear();
            }
            other if !sequence.is_empty() => sequence.push(other),
            _ => {}
        }
    }
}

/// `ESC [ row ; col R`, one-based on the wire, as a zero-based `(column, row)`.
fn parse(sequence: &[u8]) -> Option<(u16, u16)> {
    let body = sequence.strip_prefix(b"\x1b[")?.strip_suffix(b"R")?;
    let body = std::str::from_utf8(body).ok()?;
    let (row, column) = body.split_once(';')?;
    let row: u16 = row.parse().ok()?;
    let column: u16 = column.parse().ok()?;
    Some((column.saturating_sub(1), row.saturating_sub(1)))
}

/// Whether `tty` has input within `wait`.
fn readable(tty: &File, wait: Duration) -> bool {
    let mut poll = libc::pollfd {
        fd: tty.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let millis = i32::try_from(wait.as_millis()).unwrap_or(i32::MAX);
    // SAFETY: `poll` points at one initialised `pollfd` for the duration of the
    // call, and the descriptor is open because `tty` is borrowed.
    #[allow(unsafe_code)]
    let ready = unsafe { libc::poll(&raw mut poll, 1, millis) };
    ready > 0
}
