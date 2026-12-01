// ABOUTME: Pins the Sendspin settings API: the request `POST /api/sendspin` accepts and the status `GET /api/sendspin` returns.
// ABOUTME: The status never carries a key, a PSK or the pairing token.

use esp_shazam_core::sendspin::session::{Phase, Status};
use esp_shazam_core::sendspin::settings::{
    parse_request, state, status_json, Change, State, View, MAX_BODY_BYTES,
};
use serde_json::{json, Value};

fn status(phase: Phase, streaming: bool) -> Status {
    Status {
        phase,
        paired: true,
        playback: true,
        source_active: true,
        streaming,
        synced: true,
        clock_error_us: 120,
    }
}

#[test]
fn a_request_sets_either_switch_or_both_and_nothing_else() {
    assert_eq!(
        parse_request(br#"{"enabled":true}"#),
        Ok(Change {
            enabled: Some(true),
            unpaired_access: None
        })
    );
    assert_eq!(
        parse_request(br#" {"unpaired_access":false,"enabled":false} "#),
        Ok(Change {
            enabled: Some(false),
            unpaired_access: Some(false)
        })
    );
    for bad in [
        "",
        "{}",
        "[]",
        "true",
        r#"{"enabled":"yes"}"#,
        r#"{"enabled":1}"#,
        r#"{"enabled":null}"#,
        r#"{"enabled":true,"token":"x"}"#,
        r#"{"enabled":true,"enabled":false}"#,
        r#"[true,false]"#,
    ] {
        assert!(parse_request(bad.as_bytes()).is_err(), "{bad}");
    }
    assert!(parse_request(b"{\"enabled\":true,\"x\":\"\xff\"}").is_err());
    {}
    assert!(MAX_BODY_BYTES >= r#"{"enabled":false,"unpaired_access":false}"#.len());
}

#[test]
fn the_state_follows_the_switch_the_fault_and_the_session() {
    assert_eq!(state(false, None, None), State::Off);
    assert_eq!(
        state(false, Some("x"), Some(status(Phase::Active, true))),
        State::Off
    );
    assert_eq!(state(true, Some("self-test"), None), State::Fault);
    assert_eq!(state(true, None, None), State::Listening);
    for phase in [Phase::Handshake, Phase::Hello, Phase::Provisional] {
        assert_eq!(
            state(true, None, Some(status(phase, false))),
            State::Connecting
        );
    }
    assert_eq!(
        state(true, None, Some(status(Phase::Active, false))),
        State::Connected
    );
    assert_eq!(
        state(true, None, Some(status(Phase::Active, true))),
        State::Streaming
    );
    assert_eq!(
        state(true, None, Some(status(Phase::Closed, false))),
        State::Listening
    );
}

#[test]
fn the_status_names_the_state_and_carries_no_secret() {
    let view = View {
        enabled: true,
        unpaired_access: false,
        fault: None,
        paired_servers: 2,
        session: Some(status(Phase::Active, true)),
    };
    let value: Value = serde_json::from_str(&status_json(&view)).unwrap();
    assert_eq!(
        value,
        json!({
            "enabled": true,
            "unpaired_access": false,
            "state": "streaming",
            "detail": null,
            "paired_servers": 2,
            "session": {"paired": true, "playback": true, "source": true, "streaming": true, "synced": true},
        })
    );
    let view = View {
        enabled: true,
        fault: Some("x25519 \"quoted\""),
        session: None,
        ..view
    };
    let value: Value = serde_json::from_str(&status_json(&view)).unwrap();
    assert_eq!(value["state"], "fault");
    assert_eq!(value["detail"], "x25519 \"quoted\"");
    assert_eq!(value["session"], Value::Null);
    for (state, text) in [
        (State::Off, "off"),
        (State::Listening, "listening"),
        (State::Connecting, "connecting"),
        (State::Connected, "connected"),
        (State::Streaming, "streaming"),
        (State::Fault, "fault"),
    ] {
        assert_eq!(state.as_str(), text);
    }
}
