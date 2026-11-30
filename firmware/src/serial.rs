// ABOUTME: The console UART as a binary port for Improv Serial: non-blocking reads of stdin and whole-frame
// ABOUTME: writes under the stdout lock that log lines take. Uses the console's own VFS path; installs no UART driver.

//! The console is UART0 through ESP-IDF's VFS (`components/esp_driver_uart/src/uart_vfs.c`,
//! v5.5.5), with no UART driver installed: reads take bytes from the hardware receive FIFO and
//! writes busy-wait on the transmit FIFO. This module adds nothing to that path. It changes two
//! of its settings and takes the locks that are already there.
//!
//! **Binary-safe.** The VFS translates line endings by default: `\n` leaves as `\r\n`
//! (`uart_write`, lines 239-244) and a received `\r` arrives as `\n` (`uart_read`, 303-327).
//! Either would corrupt a frame, whose length, checksum and data bytes take every value.
//! `Console::open` sets both directions to `ESP_LINE_ENDINGS_LF`, which is "no modification".
//! Log lines therefore end in `\n` alone from that point on.
//!
//! **A frame is never split by log output.** Two locks give that:
//!
//! - Log lines hold stdout's stream lock from their first byte to their last. The Rust logger
//!   takes it for a whole line (esp-idf-svc 0.53.0 `src/log.rs` 23-51, 369-391) and ESP-IDF's
//!   C logging prints a line with one `vprintf`, which locks the stream for the call
//!   (`components/log/src/log.c` 38-43, `os/log_write.c` 17). `Console::write` takes the same
//!   lock, so it never runs inside a log line and no log line starts inside it.
//! - Under that lock the frame goes out as one `write(1, ...)` call. `uart_write` holds the
//!   UART's `write_lock` from its first byte to its last (lines 236-247), which also keeps out
//!   writers that bypass the stream, such as Rust's `println!` and panic output.
//!
//! What neither lock covers: `esp_rom_printf`, which the panic handler, early start-up and
//! interrupt-context logging use. It writes to the FIFO directly. A frame it lands in fails
//! its checksum at the client, which asks again.
//!
//! **Reads.** `Console::open` makes the console non-blocking (`uart_fcntl`, line 370): a read
//! returns what the FIFO holds or `EWOULDBLOCK` (`uart_read`, 282-342). The FIFO holds 128
//! bytes and nothing empties it between reads, so the owner polls every few milliseconds. The
//! longest valid frame the firmware accepts, Wi-Fi settings with a 32-byte name and a 64-byte
//! password, is 111 bytes with its line ending and fits.

use std::io;

use anyhow::{bail, Result};
use esp_idf_svc::sys;

const CONSOLE_UART: i32 = sys::CONFIG_ESP_CONSOLE_UART_NUM as i32;
const STDIN: i32 = sys::STDIN_FILENO as i32;
const STDOUT: i32 = sys::STDOUT_FILENO as i32;

/// The console as `core::improv_transport`'s port. Create one, on the thread that will use it.
pub struct Console {
    /// The C `stdout` stream that log lines lock.
    stdout: *mut sys::FILE,
}

impl Console {
    pub fn open() -> Result<Self> {
        // SAFETY: plain calls with the console's UART number and IDF's enum value. They set a
        // field of the VFS context that reads and writes consult for each byte.
        let binary = unsafe {
            sys::uart_vfs_dev_port_set_rx_line_endings(
                CONSOLE_UART,
                sys::esp_line_endings_t_ESP_LINE_ENDINGS_LF,
            ) == 0
                && sys::uart_vfs_dev_port_set_tx_line_endings(
                    CONSOLE_UART,
                    sys::esp_line_endings_t_ESP_LINE_ENDINGS_LF,
                ) == 0
        };
        if !binary {
            bail!(
                "console line endings not set: {}",
                io::Error::last_os_error()
            );
        }
        // SAFETY: descriptor 0 is the console; F_SETFL takes one integer argument.
        if unsafe { sys::fcntl(STDIN, sys::F_SETFL as i32, sys::O_NONBLOCK as i32) } != 0 {
            bail!(
                "console not made non-blocking: {}",
                io::Error::last_os_error()
            );
        }
        // SAFETY: newlib gives every task a reentrancy structure whose stdout is the one global
        // console stream; esp-idf-svc's logger reads it the same way.
        let stdout = unsafe { (*sys::__getreent())._stdout };
        if stdout.is_null() {
            bail!("the console has no stdout stream");
        }
        Ok(Self { stdout })
    }
}

/// Holds stdout's stream lock, as esp-idf-svc's logger does around each log line.
struct StreamLock(*mut sys::FILE);

impl StreamLock {
    /// SAFETY: `stream` must be the live stdout stream.
    unsafe fn acquire(stream: *mut sys::FILE) -> Self {
        // newlib's _flockfile: streams flagged __SNLK or __SSTR have no lock.
        if Self::has_lock(stream) {
            sys::_lock_acquire_recursive(&mut (*stream)._lock);
        }
        Self(stream)
    }

    unsafe fn has_lock(stream: *mut sys::FILE) -> bool {
        ((*stream)._flags2 & sys::__SNLK as i32) == 0
            && ((*stream)._flags & sys::__SSTR as i16) == 0
    }
}

impl Drop for StreamLock {
    fn drop(&mut self) {
        // SAFETY: `acquire` took this lock on this thread.
        unsafe {
            if Self::has_lock(self.0) {
                sys::_lock_release_recursive(&mut (*self.0)._lock);
            }
        }
    }
}

impl io::Read for Console {
    /// Never waits: `WouldBlock` when the receive FIFO is empty.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // SAFETY: the buffer is writable for its length.
        let count = unsafe { sys::read(STDIN, buffer.as_mut_ptr().cast(), buffer.len()) };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(count as usize)
    }
}

impl io::Write for Console {
    /// Puts all of `bytes` on the wire as one unit; see the module documentation. It busy-waits
    /// on the transmit FIFO, about 87 microseconds a byte at 115200 baud.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // SAFETY: `self.stdout` is the live stdout stream.
        let _line = unsafe { StreamLock::acquire(self.stdout) };
        // SAFETY: the stream is locked by this thread; the buffer is readable for its length.
        let count = unsafe {
            // Anything the stream still buffers belongs before the frame.
            sys::fflush(self.stdout);
            sys::write(STDOUT, bytes.as_ptr().cast(), bytes.len())
        };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(count as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
