// ABOUTME: Pins the Improv Serial v1 framing: exact bytes, checksums, fragmentation, noise and recovery.
// ABOUTME: Builds every frame with its own helper, so the decoder and encoder are not checked against themselves.

use esp_shazam_core::improv::{
    encode, Command, DecodeError, Decoder, EncodeError, ErrorCode, Response, Rpc, State,
    FRAME_IDLE_MS, MAX_PAYLOAD_BYTES,
};
use proptest::prelude::*;

const TYPE_CURRENT_STATE: u8 = 0x01;
const TYPE_RPC_COMMAND: u8 = 0x03;
const TYPE_RPC_RESULT: u8 = 0x04;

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
    frame(TYPE_RPC_COMMAND, &payload)
}

fn wifi_data(ssid: &[u8], password: &[u8]) -> Vec<u8> {
    let mut data = vec![u8::try_from(ssid.len()).unwrap()];
    data.extend_from_slice(ssid);
    data.push(u8::try_from(password.len()).unwrap());
    data.extend_from_slice(password);
    data
}

fn wifi(ssid: &[u8], password: &[u8]) -> Command {
    Command::WifiSettings {
        ssid: ssid.to_vec(),
        password: password.to_vec(),
    }
}

fn push_all(decoder: &mut Decoder, bytes: &[u8]) -> Vec<Result<Command, DecodeError>> {
    bytes
        .iter()
        .filter_map(|&byte| decoder.push(byte))
        .collect()
}

fn decode_all(bytes: &[u8]) -> Vec<Result<Command, DecodeError>> {
    push_all(&mut Decoder::new(), bytes)
}

/// Every command the firmware supports, as (frame, expected command).
fn legal_packets() -> Vec<(Vec<u8>, Command)> {
    vec![
        (
            rpc(0x01, &wifi_data(b"MyWirelessAP", b"mysecurepassword")),
            wifi(b"MyWirelessAP", b"mysecurepassword"),
        ),
        (rpc(0x01, &wifi_data(b"open", b"")), wifi(b"open", b"")),
        (
            rpc(0x01, &wifi_data(&[b's'; 32], &[b'p'; 64])),
            wifi(&[b's'; 32], &[b'p'; 64]),
        ),
        (rpc(0x02, &[]), Command::RequestCurrentState),
        (rpc(0x03, &[]), Command::RequestDeviceInfo),
        (rpc(0x04, &[]), Command::RequestScan),
        (rpc(0x05, &[]), Command::Unknown(0x05)),
        (rpc(0x06, b"kitchen"), Command::Unknown(0x06)),
        (rpc(0x07, &[]), Command::Unknown(0x07)),
        (rpc(0xE0, &[]), Command::RequestUpdateSetting),
        (rpc(0xE1, &[0x00]), Command::SetUpdates { on: false }),
        (rpc(0xE1, &[0x01]), Command::SetUpdates { on: true }),
    ]
}

#[test]
fn request_current_state_matches_the_hand_computed_frame() {
    // I M P R O V sum to 0x1DD; plus 01 03 02 02 00 gives 0x1E5.
    let bytes = [
        0x49, 0x4D, 0x50, 0x52, 0x4F, 0x56, 0x01, 0x03, 0x02, 0x02, 0x00, 0xE5,
    ];
    assert_eq!(rpc(0x02, &[]), bytes);
    assert_eq!(decode_all(&bytes), [Ok(Command::RequestCurrentState)]);
}

#[test]
fn the_specification_wifi_example_decodes() {
    // The serial specification's example payload: 01 1E 0C {MyWirelessAP} 10 {mysecurepassword}.
    let mut payload = vec![0x01, 0x1E, 0x0C];
    payload.extend_from_slice(b"MyWirelessAP");
    payload.push(0x10);
    payload.extend_from_slice(b"mysecurepassword");
    assert_eq!(
        decode_all(&frame(TYPE_RPC_COMMAND, &payload)),
        [Ok(wifi(b"MyWirelessAP", b"mysecurepassword"))]
    );
}

#[test]
fn every_legal_packet_decodes_when_split_at_every_byte() {
    for (bytes, expected) in legal_packets() {
        for split in 0..=bytes.len() {
            let mut decoder = Decoder::new();
            let mut results = push_all(&mut decoder, &bytes[..split]);
            // A pause shorter than the limit keeps the partial frame.
            assert!(!decoder.idle(FRAME_IDLE_MS - 1));
            results.extend(push_all(&mut decoder, &bytes[split..]));
            assert_eq!(results, [Ok(expected.clone())], "split at {split}");
        }
    }
}

#[test]
fn the_client_newline_between_frames_is_ignored() {
    // The reference client writes 0x0A after each frame.
    let mut stream = Vec::new();
    for (bytes, _) in legal_packets() {
        stream.extend_from_slice(&bytes);
        stream.push(b'\n');
    }
    let expected: Vec<_> = legal_packets().into_iter().map(|(_, c)| Ok(c)).collect();
    assert_eq!(decode_all(&stream), expected);
}

#[test]
fn log_noise_around_frames_is_skipped_without_errors() {
    let noise: [&[u8]; 6] = [
        b"I (1234) wifi:connected with network\r\n",
        b"IMPRO",
        b"IIMPROIMPR\x00\xff",
        b"\r\n\r\n\x00\x00",
        b"IMPROV\x02 a later protocol version\n",
        b"E (9) IMPROVE the antenna\n",
    ];
    for prefix in noise {
        let mut stream = prefix.to_vec();
        stream.extend_from_slice(&rpc(0x03, &[]));
        stream.extend_from_slice(prefix);
        stream.extend_from_slice(&rpc(0x04, &[]));
        assert_eq!(
            decode_all(&stream),
            [Ok(Command::RequestDeviceInfo), Ok(Command::RequestScan)],
            "noise {prefix:?}"
        );
    }
}

#[test]
fn a_bad_checksum_is_reported_and_the_next_frame_decodes() {
    let mut bad = rpc(0x01, &wifi_data(b"network", b"password"));
    *bad.last_mut().unwrap() ^= 0x01;
    let mut stream = bad;
    stream.extend_from_slice(&rpc(0x02, &[]));
    assert_eq!(
        decode_all(&stream),
        [
            Err(DecodeError::BadChecksum),
            Ok(Command::RequestCurrentState)
        ]
    );
}

#[test]
fn malformed_rpc_payloads_are_invalid_and_the_next_frame_decodes() {
    let mut ssid_overruns = vec![0x01, 0x05, 0x09];
    ssid_overruns.extend_from_slice(b"abcd");
    let mut password_overruns = vec![0x01, 0x06, 0x02];
    password_overruns.extend_from_slice(b"ab\x09cd");
    let mut trailing = vec![0x01, 0x06];
    trailing.extend_from_slice(&wifi_data(b"ab", b"c"));
    trailing.push(0x00);
    let malformed: Vec<Vec<u8>> = vec![
        vec![],
        vec![0x02],
        // The inner length disagrees with the frame's length, in both directions.
        vec![0x02, 0x01],
        vec![0x02, 0x00, 0x00],
        // Requests that take no data.
        vec![0x02, 0x01, 0x00],
        vec![0x03, 0x01, 0x00],
        vec![0x04, 0x02, 0x00, 0x00],
        // Wi-Fi settings without both fields, or with bytes left over.
        vec![0x01, 0x00],
        vec![0x01, 0x01, 0x00],
        ssid_overruns,
        password_overruns,
        trailing,
    ];
    for payload in malformed {
        let mut stream = frame(TYPE_RPC_COMMAND, &payload);
        stream.extend_from_slice(&rpc(0x03, &[]));
        assert_eq!(
            decode_all(&stream),
            [Err(DecodeError::InvalidRpc), Ok(Command::RequestDeviceInfo)],
            "payload {payload:02x?}"
        );
    }
}

#[test]
fn the_update_commands_match_their_hand_computed_frames() {
    // I M P R O V sum to 0x1DD; plus 01 03 02 E0 00 gives 0x2C3.
    let read = [
        0x49, 0x4D, 0x50, 0x52, 0x4F, 0x56, 0x01, 0x03, 0x02, 0xE0, 0x00, 0xC3,
    ];
    assert_eq!(decode_all(&read), [Ok(Command::RequestUpdateSetting)]);
    // 0x1DD plus 01 03 03 E1 01 01 gives 0x2C7.
    let turn_on = [
        0x49, 0x4D, 0x50, 0x52, 0x4F, 0x56, 0x01, 0x03, 0x03, 0xE1, 0x01, 0x01, 0xC7,
    ];
    assert_eq!(decode_all(&turn_on), [Ok(Command::SetUpdates { on: true })]);
}

#[test]
fn update_commands_with_the_wrong_data_are_invalid() {
    let malformed: [Vec<u8>; 6] = [
        // The read takes no data.
        rpc(0xE0, &[0x00]),
        // The set takes exactly one byte, 0 or 1.
        rpc(0xE1, &[]),
        rpc(0xE1, &[0x02]),
        rpc(0xE1, &[0xFF]),
        rpc(0xE1, &[0x01, 0x00]),
        rpc(0xE1, b"on"),
    ];
    for bytes in malformed {
        assert_eq!(decode_all(&bytes), [Err(DecodeError::InvalidRpc)]);
    }
}

#[test]
fn update_results_encode_like_any_string_list_and_debug_hides_the_token() {
    let read = Response::RpcResult {
        command: Rpc::UpdateSetting,
        strings: vec!["undecided".into()],
    };
    let mut payload = vec![0xE0, 10, 9];
    payload.extend_from_slice(b"undecided");
    assert_eq!(encode(&read).unwrap(), frame(TYPE_RPC_RESULT, &payload));
    assert!(format!("{read:?}").contains("undecided"));

    let token = "00112233445566778899aabbccddeeff";
    let set = Response::RpcResult {
        command: Rpc::SetUpdates,
        strings: vec!["on".into(), token.into()],
    };
    let mut payload = vec![0xE1, 36, 2];
    payload.extend_from_slice(b"on");
    payload.push(32);
    payload.extend_from_slice(token.as_bytes());
    assert_eq!(encode(&set).unwrap(), frame(TYPE_RPC_RESULT, &payload));
    // This reply carries the token, so its Debug prints no string of it.
    let printed = format!("{set:?}");
    assert!(!printed.contains(token), "{printed}");
    assert!(printed.contains("<redacted>"));
}

#[test]
fn a_frame_at_the_one_byte_payload_limit_decodes() {
    assert_eq!(MAX_PAYLOAD_BYTES, 255);
    let data = [0xA5u8; 253];
    assert_eq!(decode_all(&rpc(0x7E, &data)), [Ok(Command::Unknown(0x7E))]);
    // The longest possible credentials field pair still arrives intact.
    let ssid = [0x00u8; 100];
    let password = [0x0Au8; 151];
    assert_eq!(
        decode_all(&rpc(0x01, &wifi_data(&ssid, &password))),
        [Ok(wifi(&ssid, &password))]
    );
}

#[test]
fn nul_and_line_ending_bytes_pass_through_unchanged() {
    let ssid = [0x00, 0x0A, 0x0D, b'I', 0x0D, 0x0A];
    let password = [0x0D, 0x0A, 0x00, 0x00, 0x0A, 0x0D, 0xFF];
    let bytes = rpc(0x01, &wifi_data(&ssid, &password));
    for split in 0..=bytes.len() {
        let mut decoder = Decoder::new();
        let mut results = push_all(&mut decoder, &bytes[..split]);
        results.extend(push_all(&mut decoder, &bytes[split..]));
        assert_eq!(results, [Ok(wifi(&ssid, &password))], "split at {split}");
    }
}

#[test]
fn other_versions_and_device_packet_types_are_dropped_silently() {
    let mut other_version = rpc(0x02, &[]);
    other_version[6] = 2;
    let mut stream = other_version;
    // A device-to-client packet must not be answered: an echoing line would loop.
    stream.extend_from_slice(&frame(TYPE_CURRENT_STATE, &[0x02]));
    stream.extend_from_slice(&frame(0x02, &[0x01]));
    stream.extend_from_slice(&frame(TYPE_RPC_RESULT, &[0x04, 0x00]));
    stream.extend_from_slice(&frame(0x7F, &[1, 2, 3]));
    stream.extend_from_slice(&rpc(0x04, &[]));
    assert_eq!(decode_all(&stream), [Ok(Command::RequestScan)]);
}

#[test]
fn one_second_of_silence_abandons_a_partial_frame() {
    let partial = rpc(0x01, &wifi_data(b"network", b"password"));
    for split in 1..partial.len() {
        let mut decoder = Decoder::new();
        assert_eq!(push_all(&mut decoder, &partial[..split]), []);
        assert!(decoder.idle(FRAME_IDLE_MS), "split at {split}");
        assert_eq!(
            push_all(&mut decoder, &rpc(0x02, &[])),
            [Ok(Command::RequestCurrentState)],
            "split at {split}"
        );
    }
}

#[test]
fn silence_between_frames_abandons_nothing() {
    let mut decoder = Decoder::new();
    assert!(!decoder.idle(FRAME_IDLE_MS));
    assert_eq!(
        push_all(&mut decoder, &rpc(0x02, &[])),
        [Ok(Command::RequestCurrentState)]
    );
    assert!(!decoder.idle(u64::MAX));
}

#[test]
fn a_partial_frame_swallows_the_next_one_only_until_it_completes() {
    // Without a pause the decoder cannot tell a truncated frame from a slow one.
    let whole = rpc(0x01, &wifi_data(b"network", b"password"));
    let mut stream = whole[..whole.len() - 4].to_vec();
    stream.extend_from_slice(&rpc(0x02, &[]));
    stream.extend_from_slice(&rpc(0x03, &[]));
    let results = decode_all(&stream);
    assert_eq!(results.last(), Some(&Ok(Command::RequestDeviceInfo)));
    assert!(results.len() <= 2);
}

#[test]
fn debug_output_of_wifi_settings_shows_no_credential_bytes() {
    let command = wifi(b"HomeNetwork", b"hunter2-secret");
    assert_eq!(
        format!("{command:?}"),
        "WifiSettings { ssid: <redacted>, password: <redacted> }"
    );
    assert_eq!(
        format!("{:?}", Command::RequestCurrentState),
        "RequestCurrentState"
    );
    assert_eq!(format!("{:?}", Command::Unknown(7)), "Unknown(7)");
}

#[test]
fn decode_errors_carry_no_frame_bytes() {
    assert_eq!(
        DecodeError::BadChecksum.to_string(),
        "Improv frame checksum mismatch"
    );
    assert_eq!(
        DecodeError::InvalidRpc.to_string(),
        "malformed Improv RPC payload"
    );
}

#[test]
fn state_and_error_packets_encode_to_hand_computed_bytes() {
    let cases: [(Response, [u8; 11]); 9] = [
        (
            Response::CurrentState(State::Stopped),
            *b"IMPROV\x01\x01\x01\x00\xE0",
        ),
        (
            Response::CurrentState(State::Ready),
            *b"IMPROV\x01\x01\x01\x02\xE2",
        ),
        (
            Response::CurrentState(State::Provisioning),
            *b"IMPROV\x01\x01\x01\x03\xE3",
        ),
        (
            Response::CurrentState(State::Provisioned),
            *b"IMPROV\x01\x01\x01\x04\xE4",
        ),
        (
            Response::ErrorState(ErrorCode::None),
            *b"IMPROV\x01\x02\x01\x00\xE1",
        ),
        (
            Response::ErrorState(ErrorCode::InvalidRpc),
            *b"IMPROV\x01\x02\x01\x01\xE2",
        ),
        (
            Response::ErrorState(ErrorCode::UnknownRpc),
            *b"IMPROV\x01\x02\x01\x02\xE3",
        ),
        (
            Response::ErrorState(ErrorCode::UnableToConnect),
            *b"IMPROV\x01\x02\x01\x03\xE4",
        ),
        (
            Response::ErrorState(ErrorCode::Unknown),
            *b"IMPROV\x01\x02\x01\xFF\xE0",
        ),
    ];
    for (response, bytes) in cases {
        assert_eq!(encode(&response).unwrap(), bytes, "{response:?}");
    }
}

#[test]
fn rpc_results_encode_as_length_prefixed_strings() {
    let empty = Response::RpcResult {
        command: Rpc::Scan,
        strings: vec![],
    };
    assert_eq!(encode(&empty).unwrap(), *b"IMPROV\x01\x04\x02\x04\x00\xE8");

    let url = Response::RpcResult {
        command: Rpc::WifiSettings,
        strings: vec!["http://192.168.1.10".into()],
    };
    let mut payload = vec![0x01, 20, 19];
    payload.extend_from_slice(b"http://192.168.1.10");
    assert_eq!(encode(&url).unwrap(), frame(TYPE_RPC_RESULT, &payload));

    let info = Response::RpcResult {
        command: Rpc::DeviceInfo,
        strings: vec!["esp-shazam".into(), "".into(), "ESP32".into(), "é".into()],
    };
    let mut payload = vec![0x03, 21, 10];
    payload.extend_from_slice(b"esp-shazam");
    payload.extend_from_slice(&[0, 5]);
    payload.extend_from_slice(b"ESP32");
    payload.extend_from_slice(&[2, 0xC3, 0xA9]);
    assert_eq!(encode(&info).unwrap(), frame(TYPE_RPC_RESULT, &payload));

    let state = Response::RpcResult {
        command: Rpc::CurrentState,
        strings: vec![],
    };
    assert_eq!(
        encode(&state).unwrap(),
        frame(TYPE_RPC_RESULT, &[0x02, 0x00])
    );
}

#[test]
fn an_rpc_result_fills_the_payload_exactly_or_is_refused() {
    // Command and inner length take two bytes; one string of 252 bytes plus its length fills 255.
    let fits = Response::RpcResult {
        command: Rpc::DeviceInfo,
        strings: vec!["x".repeat(252)],
    };
    let bytes = encode(&fits).unwrap();
    assert_eq!(bytes.len(), 9 + 255 + 1);
    assert_eq!(bytes[8], 255);
    assert_eq!(bytes[10], 253);

    for strings in [
        vec!["x".repeat(253)],
        vec!["x".repeat(126), "y".repeat(126)],
        vec!["x".repeat(70_000)],
        vec![String::new(); 254],
    ] {
        let response = Response::RpcResult {
            command: Rpc::DeviceInfo,
            strings,
        };
        assert_eq!(encode(&response), Err(EncodeError::TooLong));
    }
    assert_eq!(
        EncodeError::TooLong.to_string(),
        "Improv response exceeds the 255-byte payload"
    );
}

proptest! {
    #[test]
    fn arbitrary_bytes_never_panic_and_a_pause_always_recovers(
        noise in proptest::collection::vec(any::<u8>(), 0..2048),
    ) {
        let mut decoder = Decoder::new();
        let results = push_all(&mut decoder, &noise);
        // The shortest frame is ten bytes, so results cannot outnumber that.
        prop_assert!(results.len() <= noise.len() / 10);
        decoder.idle(FRAME_IDLE_MS);
        prop_assert_eq!(
            push_all(&mut decoder, &rpc(0x02, &[])),
            vec![Ok(Command::RequestCurrentState)]
        );
    }

    #[test]
    fn noise_then_at_most_one_frame_of_bytes_resynchronizes(
        noise in proptest::collection::vec(any::<u8>(), 0..600),
    ) {
        // A partial frame holds at most 9 + 255 + 1 bytes, so that many more always end it.
        let mut decoder = Decoder::new();
        push_all(&mut decoder, &noise);
        push_all(&mut decoder, &[b'\n'; 265]);
        prop_assert_eq!(
            push_all(&mut decoder, &rpc(0x04, &[])),
            vec![Ok(Command::RequestScan)]
        );
    }

    #[test]
    fn wifi_settings_round_trip_for_any_bytes(
        ssid in proptest::collection::vec(any::<u8>(), 0..=120),
        password in proptest::collection::vec(any::<u8>(), 0..=120),
    ) {
        prop_assert_eq!(
            decode_all(&rpc(0x01, &wifi_data(&ssid, &password))),
            vec![Ok(wifi(&ssid, &password))]
        );
    }
}
