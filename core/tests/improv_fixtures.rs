// ABOUTME: Checks the Improv codec against the byte fixtures that the host provisioning tool's tests also use.
// ABOUTME: One fixture file pins both implementations, so the board and the tool cannot drift apart unnoticed.

use esp_shazam_core::improv::{encode, Command, Decoder, ErrorCode, Response, Rpc, State};
use serde_json::Value;

const FIXTURES: &str = include_str!("fixtures/improv/frames.json");

fn fixtures(section: &str) -> Vec<Value> {
    let document: Value = serde_json::from_str(FIXTURES).unwrap();
    document[section].as_array().unwrap().clone()
}

fn bytes(fixture: &Value) -> Vec<u8> {
    let hex = fixture["hex"].as_str().unwrap();
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
        .collect()
}

fn rpc(name: &str) -> Rpc {
    match name {
        "wifi_settings" => Rpc::WifiSettings,
        "current_state" => Rpc::CurrentState,
        "device_info" => Rpc::DeviceInfo,
        "scan" => Rpc::Scan,
        "update_setting" => Rpc::UpdateSetting,
        "set_updates" => Rpc::SetUpdates,
        other => panic!("unknown command in fixture: {other}"),
    }
}

#[test]
fn every_command_fixture_decodes_to_its_command() {
    let commands = fixtures("commands");
    assert_eq!(commands.len(), 9);
    for fixture in commands {
        let expected = match rpc(fixture["command"].as_str().unwrap()) {
            Rpc::WifiSettings => Command::WifiSettings {
                ssid: fixture["ssid"].as_str().unwrap().as_bytes().to_vec(),
                password: fixture["password"].as_str().unwrap().as_bytes().to_vec(),
            },
            Rpc::CurrentState => Command::RequestCurrentState,
            Rpc::DeviceInfo => Command::RequestDeviceInfo,
            Rpc::Scan => Command::RequestScan,
            Rpc::UpdateSetting => Command::RequestUpdateSetting,
            Rpc::SetUpdates => Command::SetUpdates {
                on: fixture["on"].as_bool().unwrap(),
            },
        };
        let mut decoder = Decoder::new();
        let decoded: Vec<_> = bytes(&fixture)
            .into_iter()
            .filter_map(|byte| decoder.push(byte))
            .collect();
        assert_eq!(decoded, [Ok(expected)], "{}", fixture["name"]);
    }
}

#[test]
fn every_response_fixture_is_what_the_encoder_writes() {
    let responses = fixtures("responses");
    assert_eq!(responses.len(), 20);
    for fixture in responses {
        let value = || fixture["value"].as_u64().unwrap();
        let response = match fixture["type"].as_str().unwrap() {
            "current_state" => Response::CurrentState(match value() {
                2 => State::Ready,
                3 => State::Provisioning,
                4 => State::Provisioned,
                other => panic!("unknown state in fixture: {other}"),
            }),
            "error_state" => Response::ErrorState(match value() {
                0 => ErrorCode::None,
                1 => ErrorCode::InvalidRpc,
                2 => ErrorCode::UnknownRpc,
                3 => ErrorCode::UnableToConnect,
                255 => ErrorCode::Unknown,
                other => panic!("unknown error in fixture: {other}"),
            }),
            "rpc_result" => Response::RpcResult {
                command: rpc(fixture["command"].as_str().unwrap()),
                strings: fixture["strings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|string| string.as_str().unwrap().to_owned())
                    .collect(),
            },
            other => panic!("unknown response type in fixture: {other}"),
        };
        assert_eq!(
            encode(&response).unwrap(),
            bytes(&fixture),
            "{}",
            fixture["name"]
        );
    }
}
