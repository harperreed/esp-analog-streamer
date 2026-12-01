// ABOUTME: Drives the Improv transport over in-memory ports and real pseudo-terminals: fragments, log noise,
// ABOUTME: line-ending bytes, one write per reply and a client that leaves mid-frame. A model of the reference client reads the replies.

use std::collections::VecDeque;
use std::io::{self, Read, Write};

use esp_shazam_core::improv::{
    encode, Command, DecodeError, ErrorCode, Response, Rpc, State, FRAME_IDLE_MS,
};
use esp_shazam_core::improv_transport::{wire, Transport, MAX_BYTES_PER_POLL};
use esp_shazam_core::provisioning::Event;

/// `IMPROV`, version 1, type, length, data and the 8-bit sum of everything before the checksum.
fn frame(packet_type: u8, data: &[u8]) -> Vec<u8> {
    let mut bytes = b"IMPROV".to_vec();
    bytes.push(1);
    bytes.push(packet_type);
    bytes.push(u8::try_from(data.len()).unwrap());
    bytes.extend_from_slice(data);
    let sum = bytes.iter().fold(0u8, |sum, &byte| sum.wrapping_add(byte));
    bytes.push(sum);
    bytes
}

fn rpc(command: u8, data: &[u8]) -> Vec<u8> {
    let mut payload = vec![command, u8::try_from(data.len()).unwrap()];
    payload.extend_from_slice(data);
    frame(0x03, &payload)
}

fn wifi_frame(ssid: &[u8], password: &[u8]) -> Vec<u8> {
    let mut data = vec![u8::try_from(ssid.len()).unwrap()];
    data.extend_from_slice(ssid);
    data.push(u8::try_from(password.len()).unwrap());
    data.extend_from_slice(password);
    rpc(0x01, &data)
}

fn wifi_event(ssid: &[u8], password: &[u8]) -> Event {
    Event::Command(Command::WifiSettings {
        ssid: ssid.to_vec(),
        password: password.to_vec(),
    })
}

/// The reader of the reference client (improv-wifi/sdk-serial-js, `ImprovSerial._processInput`),
/// statement for statement. A frame counts only when it starts a line; anything else is dropped
/// up to the next newline.
#[derive(Default)]
struct ReferenceClient {
    line: Vec<u8>,
    is_improv: Option<bool>,
    improv_length: usize,
    packets: Vec<Vec<u8>>,
}

impl ReferenceClient {
    fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.is_improv == Some(false) {
                if byte == 10 {
                    self.is_improv = None;
                }
                continue;
            }
            if self.is_improv == Some(true) {
                self.line.push(byte);
                if self.line.len() == self.improv_length {
                    self.packets.push(std::mem::take(&mut self.line));
                    self.is_improv = None;
                }
                continue;
            }
            if byte == 10 {
                self.line.clear();
                continue;
            }
            self.line.push(byte);
            if self.line.len() != 9 {
                continue;
            }
            let improv = &self.line[..6] == b"IMPROV";
            self.is_improv = Some(improv);
            if !improv {
                self.line.clear();
                continue;
            }
            self.improv_length = 9 + usize::from(self.line[8]) + 1;
        }
    }
}

/// An in-memory port: reads hand out queued chunks one at a time, writes are recorded per call.
#[derive(Default)]
struct ScriptedPort {
    incoming: VecDeque<io::Result<Vec<u8>>>,
    writes: Vec<Vec<u8>>,
    flushes: usize,
}

impl Read for ScriptedPort {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self.incoming.pop_front() {
            None => Err(io::ErrorKind::WouldBlock.into()),
            Some(Err(error)) => Err(error),
            Some(Ok(mut chunk)) => {
                let taken = chunk.len().min(buffer.len());
                buffer[..taken].copy_from_slice(&chunk[..taken]);
                if taken < chunk.len() {
                    self.incoming.push_front(Ok(chunk.split_off(taken)));
                }
                Ok(taken)
            }
        }
    }
}

impl Write for ScriptedPort {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.writes.push(bytes.to_vec());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushes += 1;
        Ok(())
    }
}

fn scripted(chunks: &[&[u8]]) -> Transport<ScriptedPort> {
    let mut port = ScriptedPort::default();
    port.incoming
        .extend(chunks.iter().map(|chunk| Ok(chunk.to_vec())));
    Transport::new(port)
}

fn poll(transport: &mut Transport<impl Read + Write>, now_ms: u64) -> Vec<Event> {
    let mut events = Vec::new();
    transport.poll(now_ms, &mut events).unwrap();
    events
}

fn responses() -> Vec<Response> {
    vec![
        Response::CurrentState(State::Ready),
        Response::ErrorState(ErrorCode::UnableToConnect),
        Response::RpcResult {
            command: Rpc::WifiSettings,
            strings: vec!["http://192.168.23.154".into()],
        },
        // The inner length is 10, the byte the client treats as a line ending between frames.
        Response::RpcResult {
            command: Rpc::Scan,
            strings: vec!["net".into(), "-9".into(), "NO".into()],
        },
        Response::RpcResult {
            command: Rpc::Scan,
            strings: vec!["tab\tcr\rlf\n".into(), "-61".into(), "YES".into()],
        },
        Response::RpcResult {
            command: Rpc::Scan,
            strings: vec![],
        },
    ]
}

#[test]
fn a_reply_is_one_write_of_a_newline_the_frame_and_a_newline() {
    for response in responses() {
        let mut transport = Transport::new(ScriptedPort::default());
        transport.send(&response).unwrap();
        let port = transport.into_port();
        let frame = encode(&response).unwrap();
        let mut expected = vec![b'\n'];
        expected.extend_from_slice(&frame);
        expected.push(b'\n');
        // One write call: the port's lock then covers the whole frame.
        assert_eq!(port.writes, [expected.clone()]);
        assert_eq!(port.flushes, 1);
        assert_eq!(wire(&frame), expected);
    }
}

#[test]
fn the_reference_client_reads_every_reply_between_log_lines() {
    let mut on_the_wire = Vec::new();
    on_the_wire
        .extend_from_slice(b"I (312) esp_shazam_firmware: setup: waiting for Wi-Fi settings\n");
    let mut expected = Vec::new();
    for (index, response) in responses().into_iter().enumerate() {
        let mut transport = Transport::new(ScriptedPort::default());
        transport.send(&response).unwrap();
        on_the_wire.extend(transport.into_port().writes.concat());
        // Log lines with either line ending, and one that mentions the protocol's own header.
        on_the_wire.extend_from_slice(
            format!("W ({index}) wifi: IMPROV is not a frame here\r\nI ({index}) boot: ok\n")
                .as_bytes(),
        );
        expected.push(encode(&response).unwrap());
    }
    for chunk_size in [1, 2, 7, 64, on_the_wire.len()] {
        let mut client = ReferenceClient::default();
        for chunk in on_the_wire.chunks(chunk_size) {
            client.feed(chunk);
        }
        assert_eq!(client.packets, expected, "chunks of {chunk_size}");
    }
}

#[test]
fn a_reply_after_an_unfinished_log_line_still_starts_a_line() {
    // A writer outside the stdout lock (the ROM's printf) can leave a line without its ending.
    let response = Response::CurrentState(State::Provisioned);
    let mut transport = Transport::new(ScriptedPort::default());
    transport.send(&response).unwrap();
    let mut on_the_wire = b"E (99) partial line without an end".to_vec();
    on_the_wire.extend(transport.into_port().writes.concat());
    let mut client = ReferenceClient::default();
    client.feed(&on_the_wire);
    assert_eq!(client.packets, [encode(&response).unwrap()]);
    // Without the leading newline the client would have dropped the frame with the line.
    let mut bare = b"E (99) partial line without an end".to_vec();
    bare.extend(encode(&response).unwrap());
    bare.push(b'\n');
    let mut client = ReferenceClient::default();
    client.feed(&bare);
    assert_eq!(client.packets, Vec::<Vec<u8>>::new());
}

#[test]
fn commands_arrive_whole_however_the_bytes_are_split() {
    let ssid = b"caf\xc3\xa9 \n";
    let password = b"tab\tcr\rlf\n\x03\x04\x11\x13\x7f";
    let mut stream = b"garbage before\r\n".to_vec();
    stream.extend(wifi_frame(ssid, password));
    stream.push(b'\n');
    stream.extend(rpc(0x02, &[]));
    stream.push(b'\n');
    for chunk_size in [1, 3, 64, stream.len()] {
        let chunks: Vec<&[u8]> = stream.chunks(chunk_size).collect();
        let mut transport = scripted(&chunks);
        let mut events = Vec::new();
        for now_ms in 0..stream.len() as u64 + 2 {
            events.extend(poll(&mut transport, now_ms));
        }
        assert_eq!(
            events,
            [
                wifi_event(ssid, password),
                Event::Command(Command::RequestCurrentState)
            ],
            "chunks of {chunk_size}"
        );
    }
}

#[test]
fn a_damaged_frame_is_reported_and_the_next_one_still_arrives() {
    let mut damaged = rpc(0x02, &[]);
    *damaged.last_mut().unwrap() ^= 0xFF;
    let good = rpc(0x03, &[]);
    let mut transport = scripted(&[&damaged, b"\n", &good, b"\n"]);
    assert_eq!(
        poll(&mut transport, 0),
        [
            Event::DecodeFailed(DecodeError::BadChecksum),
            Event::Command(Command::RequestDeviceInfo)
        ]
    );
}

#[test]
fn one_poll_takes_a_bounded_number_of_bytes() {
    // A stuck sender must not hold the caller: the rest waits for the next poll.
    let noise = vec![b'x'; 3 * MAX_BYTES_PER_POLL];
    let good = rpc(0x02, &[]);
    let mut transport = scripted(&[&noise, &good]);
    let mut polls = 0;
    let mut events = Vec::new();
    while events.is_empty() {
        events = poll(&mut transport, polls);
        polls += 1;
        assert!(polls <= 8, "the frame after the noise never arrived");
    }
    assert!(polls >= 3, "one poll read more than its bound");
    assert_eq!(events, [Event::Command(Command::RequestCurrentState)]);
}

#[test]
fn a_frame_cut_short_is_abandoned_after_a_second_of_silence() {
    let whole = rpc(0x02, &[]);
    // Cut inside the payload, where every following byte counts as data.
    let cut = wifi_frame(b"HomeNetwork", b"password");
    let half = &cut[..20];
    assert!(half.len() + whole.len() < cut.len());
    // Without the pause the cut frame swallows the next one.
    let mut transport = scripted(&[half]);
    assert_eq!(poll(&mut transport, 1_000), []);
    assert_eq!(poll(&mut transport, 1_000 + FRAME_IDLE_MS - 1), []);
    transport.port_mut().incoming.push_back(Ok(whole.clone()));
    assert_eq!(poll(&mut transport, 1_000 + FRAME_IDLE_MS - 1), []);

    let mut transport = scripted(&[half]);
    assert_eq!(poll(&mut transport, 1_000), []);
    assert_eq!(poll(&mut transport, 1_000 + FRAME_IDLE_MS), []);
    transport.port_mut().incoming.push_back(Ok(whole));
    assert_eq!(
        poll(&mut transport, 1_001 + FRAME_IDLE_MS),
        [Event::Command(Command::RequestCurrentState)]
    );
}

#[test]
fn a_read_error_is_returned_after_the_bytes_before_it_are_used() {
    let mut port = ScriptedPort::default();
    port.incoming.push_back(Ok(rpc(0x02, &[])));
    port.incoming
        .push_back(Err(io::Error::other("the port went away")));
    port.incoming.push_back(Ok(rpc(0x03, &[])));
    let mut transport = Transport::new(port);
    let mut events = Vec::new();
    let error = transport.poll(0, &mut events).unwrap_err();
    assert_eq!(error.to_string(), "the port went away");
    assert_eq!(events, [Event::Command(Command::RequestCurrentState)]);
    // The transport keeps working when the port does.
    assert_eq!(
        poll(&mut transport, 1),
        [Event::Command(Command::RequestDeviceInfo)]
    );
}

#[cfg(unix)]
mod pseudo_terminal {
    use super::*;
    use std::ffi::CStr;
    use std::fs::{File, OpenOptions};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::time::{Duration, Instant};

    /// A pseudo-terminal in raw mode: `device` is the board's side, `client` the computer's.
    struct Pty {
        device: File,
        client: File,
        client_path: String,
    }

    fn open_pty() -> Pty {
        let (mut device, mut client) = (0, 0);
        let mut name = [0 as libc::c_char; 128];
        // SAFETY: both out-pointers are valid for the call; the name buffer is larger than any
        // pseudo-terminal path and the optional settings are null.
        let opened = unsafe {
            libc::openpty(
                &mut device,
                &mut client,
                name.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(opened, 0, "openpty: {}", io::Error::last_os_error());
        // SAFETY: openpty returned two descriptors that nothing else owns.
        let (device, client) = unsafe { (File::from_raw_fd(device), File::from_raw_fd(client)) };
        // SAFETY: openpty wrote a NUL-terminated path into the buffer.
        let client_path = unsafe { CStr::from_ptr(name.as_ptr()) }
            .to_str()
            .unwrap()
            .to_owned();
        make_raw(&client);
        non_blocking(&device);
        Pty {
            device,
            client,
            client_path,
        }
    }

    /// No echo, no signals, no flow control and no line-ending translation: a serial wire.
    fn make_raw(terminal: &File) {
        // SAFETY: termios is plain data and the descriptor is an open terminal.
        unsafe {
            let mut settings: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(terminal.as_raw_fd(), &mut settings), 0);
            libc::cfmakeraw(&mut settings);
            assert_eq!(
                libc::tcsetattr(terminal.as_raw_fd(), libc::TCSANOW, &settings),
                0
            );
        }
    }

    fn non_blocking(file: &File) {
        // SAFETY: plain fcntl calls on an open descriptor.
        unsafe {
            let flags = libc::fcntl(file.as_raw_fd(), libc::F_GETFL);
            assert_eq!(
                libc::fcntl(file.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK),
                0
            );
        }
    }

    /// Polls with a simulated clock until `wanted` events arrived or two real seconds passed.
    fn poll_until(transport: &mut Transport<File>, now_ms: u64, wanted: usize) -> Vec<Event> {
        let mut events = Vec::new();
        let give_up = Instant::now() + Duration::from_secs(2);
        while events.len() < wanted && Instant::now() < give_up {
            transport.poll(now_ms, &mut events).unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        events
    }

    /// Reads the client's side until `wanted` bytes arrived or two real seconds passed.
    fn read_client(client: &mut File, wanted: usize) -> Vec<u8> {
        non_blocking(client);
        let mut received = Vec::new();
        let mut chunk = [0; 256];
        let give_up = Instant::now() + Duration::from_secs(2);
        while received.len() < wanted && Instant::now() < give_up {
            match client.read(&mut chunk) {
                Ok(count) => received.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(error) => panic!("client read: {error}"),
            }
        }
        received
    }

    #[test]
    fn binary_commands_cross_a_terminal_one_byte_at_a_time() {
        let Pty {
            device, mut client, ..
        } = open_pty();
        let mut transport = Transport::new(device);
        // Every byte a cooked terminal would act on: line endings, interrupt, end of file,
        // flow control, erase and NUL-adjacent control codes.
        let ssid = b"caf\xc3\xa9 \n\r";
        let password = b"\x03\x04\x11\x13\x15\x16\x17\x1a\x1c\x7f\n\r\t";
        let mut stream = b"I (10) log before\r\n".to_vec();
        stream.extend(wifi_frame(ssid, password));
        stream.push(b'\n');
        let mut events = Vec::new();
        for byte in stream {
            client.write_all(&[byte]).unwrap();
            transport.poll(0, &mut events).unwrap();
        }
        assert_eq!(events, [wifi_event(ssid, password)]);
    }

    #[test]
    fn replies_mixed_with_log_lines_reach_the_reference_client_intact() {
        let Pty {
            device, mut client, ..
        } = open_pty();
        // The firmware's log lines leave through the same descriptor as the replies.
        let mut log = device.try_clone().unwrap();
        let mut transport = Transport::new(device);
        let mut expected = Vec::new();
        let mut sent = 0;
        for (index, response) in responses().into_iter().enumerate() {
            let line = format!("I ({index}) esp_shazam_firmware::net: wifi: IMPROV noise\r\n");
            log.write_all(line.as_bytes()).unwrap();
            transport.send(&response).unwrap();
            let frame = encode(&response).unwrap();
            sent += line.len() + frame.len() + 2;
            expected.push(frame);
        }
        let mut reader = ReferenceClient::default();
        reader.feed(&read_client(&mut client, sent));
        assert_eq!(reader.packets, expected);
    }

    #[test]
    fn a_client_that_leaves_mid_frame_does_not_block_the_next_client() {
        let Pty {
            device,
            mut client,
            client_path,
        } = open_pty();
        let mut transport = Transport::new(device);
        let whole = wifi_frame(b"HomeNetwork", b"hunter2-very-secret");
        client.write_all(&whole[..whole.len() / 2]).unwrap();
        assert_eq!(poll(&mut transport, 5_000), []);
        // The page is closed: the port goes away with half a frame sent.
        drop(client);
        let mut ignored = Vec::new();
        // With nobody on the other end the read fails; the board carries on.
        let _ = transport.poll(5_500, &mut ignored);
        assert_eq!(ignored, []);

        let mut next = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&client_path)
            .unwrap();
        make_raw(&next);
        // A second of silence has passed by the board's clock when the new client asks.
        let _ = transport.poll(5_000 + FRAME_IDLE_MS, &mut ignored);
        assert_eq!(ignored, []);
        next.write_all(&rpc(0x02, &[])).unwrap();
        next.write_all(b"\n").unwrap();
        assert_eq!(
            poll_until(&mut transport, 6_100, 1),
            [Event::Command(Command::RequestCurrentState)]
        );
        transport
            .send(&Response::CurrentState(State::Ready))
            .unwrap();
        let reply = wire(&encode(&Response::CurrentState(State::Ready)).unwrap());
        assert_eq!(read_client(&mut next, reply.len()), reply);
    }
}
