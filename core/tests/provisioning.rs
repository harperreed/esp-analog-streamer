// ABOUTME: Drives the provisioning controller through setup, replacement, failures and stale callbacks.
// ABOUTME: Checks action order, that old credentials survive every failure, and that nothing prints a secret.

use esp_shazam_core::improv::{self, Command, DecodeError, ErrorCode, Response, Rpc, State};
use esp_shazam_core::ota_auth::{Setting, Status, RANDOM_BYTES};
use esp_shazam_core::provisioning::{
    dashboard_url, hostname, Action, Controller, CredentialError, Credentials, DeviceInfo, Event,
    Network, TrialId, TrialStep, TrialWatch, MAX_PASSWORD_BYTES, MAX_SCAN_RESULTS, MAX_SSID_BYTES,
    MAX_URL_BYTES, TRIAL_ATTEMPTS, TRIAL_GIVE_UP_MS, TRIAL_TIMEOUT_MS,
};
use proptest::prelude::*;

const SSID: &str = "HomeNetwork-5f3a";
const PASSWORD: &str = "hunter2-very-secret";
const OLD_SSID: &str = "OldNetwork-77c1";
const OLD_PASSWORD: &str = "previous-passphrase";
const URL: &str = "http://192.168.23.154";

fn info() -> DeviceInfo {
    DeviceInfo::new(
        "esp-shazam",
        "1.4.0",
        "ESP32-A1S",
        "esp-shazam-a1b2c3d4e5f6",
    )
    .unwrap()
}

fn credentials() -> Credentials {
    Credentials::new(SSID, PASSWORD).unwrap()
}

fn old_credentials() -> Credentials {
    Credentials::new(OLD_SSID, OLD_PASSWORD).unwrap()
}

fn unconfigured() -> Controller {
    Controller::new(info(), None, Status::Undecided)
}

fn configured() -> Controller {
    Controller::new(info(), Some(old_credentials()), Status::Undecided)
}

fn wifi_bytes(ssid: &[u8], password: &[u8]) -> Event {
    Event::Command(Command::WifiSettings {
        ssid: ssid.to_vec(),
        password: password.to_vec(),
    })
}

fn wifi(ssid: &str, password: &str) -> Event {
    wifi_bytes(ssid.as_bytes(), password.as_bytes())
}

fn state(state: State) -> Action {
    Action::Reply(Response::CurrentState(state))
}

fn error(code: ErrorCode) -> Action {
    Action::Reply(Response::ErrorState(code))
}

fn result(command: Rpc, strings: &[&str]) -> Action {
    Action::Reply(Response::RpcResult {
        command,
        strings: strings.iter().map(|s| s.to_string()).collect(),
    })
}

/// Handles one event and checks that the firmware can send every reply it is handed.
fn handle(controller: &mut Controller, event: Event) -> Vec<Action> {
    let actions = controller.handle(event);
    for action in &actions {
        if let Action::Reply(response) = action {
            improv::encode(response).expect("every controller reply fits one frame");
        }
    }
    actions
}

/// Starts a trial and returns its id.
fn start_trial(controller: &mut Controller, ssid: &str, password: &str) -> TrialId {
    let actions = handle(controller, wifi(ssid, password));
    actions
        .iter()
        .find_map(|action| match action {
            Action::StartTrial { trial, .. } => Some(*trial),
            _ => None,
        })
        .expect("a trial starts")
}

fn connected(trial: TrialId) -> Event {
    Event::TrialConnected {
        trial,
        url: URL.into(),
    }
}

#[test]
fn a_board_without_a_record_is_ready_and_not_provisioned() {
    let mut controller = unconfigured();
    assert!(!controller.is_provisioned());
    assert_eq!(controller.state(), State::Ready);
    assert_eq!(controller.committed(), None);
    assert_eq!(
        handle(
            &mut controller,
            Event::Command(Command::RequestCurrentState)
        ),
        [state(State::Ready)]
    );
}

#[test]
fn a_configured_board_reports_provisioned_and_its_address_when_online() {
    let mut controller = configured();
    assert!(controller.is_provisioned());
    assert_eq!(controller.state(), State::Provisioned);
    assert_eq!(controller.committed(), Some(&old_credentials()));
    let ask = || Event::Command(Command::RequestCurrentState);
    // Offline: the result still arrives, because the client waits for it.
    assert_eq!(
        handle(&mut controller, ask()),
        [state(State::Provisioned), result(Rpc::CurrentState, &[])]
    );
    assert_eq!(
        handle(&mut controller, Event::Online { url: URL.into() }),
        []
    );
    assert_eq!(
        handle(&mut controller, ask()),
        [state(State::Provisioned), result(Rpc::CurrentState, &[URL])]
    );
    assert_eq!(handle(&mut controller, Event::Offline), []);
    assert_eq!(
        handle(&mut controller, ask()),
        [state(State::Provisioned), result(Rpc::CurrentState, &[])]
    );
}

#[test]
fn device_information_lists_the_four_strings_in_order() {
    let mut controller = unconfigured();
    assert_eq!(
        handle(&mut controller, Event::Command(Command::RequestDeviceInfo)),
        [result(
            Rpc::DeviceInfo,
            &[
                "esp-shazam",
                "1.4.0",
                "ESP32-A1S",
                "esp-shazam-a1b2c3d4e5f6"
            ]
        )]
    );
}

#[test]
fn device_information_that_cannot_fit_one_frame_is_refused() {
    let long = "x".repeat(250);
    assert_eq!(
        DeviceInfo::new(&long, "1", "ESP32", "name"),
        Err(improv::EncodeError::TooLong)
    );
}

#[test]
fn initial_setup_connects_then_persists_then_reports_success() {
    let mut controller = unconfigured();
    let actions = handle(&mut controller, wifi(SSID, PASSWORD));
    let trial = match &actions[..] {
        [first, Action::StartTrial {
            trial,
            credentials: offered,
        }] => {
            assert_eq!(first, &state(State::Provisioning));
            assert_eq!(offered, &credentials());
            *trial
        }
        other => panic!("unexpected actions {other:?}"),
    };
    assert_eq!(controller.state(), State::Provisioning);
    assert!(!controller.is_provisioned());

    // Connecting is not success: the record must be written first.
    assert_eq!(
        handle(&mut controller, connected(trial)),
        [Action::Persist {
            trial,
            credentials: credentials()
        }]
    );
    assert_eq!(controller.state(), State::Provisioning);
    assert!(!controller.is_provisioned());

    assert_eq!(
        handle(&mut controller, Event::Persisted { trial }),
        [
            state(State::Provisioned),
            result(Rpc::WifiSettings, &[URL]),
            Action::SetupComplete
        ]
    );
    assert!(controller.is_provisioned());
    assert_eq!(controller.state(), State::Provisioned);
    assert_eq!(controller.committed(), Some(&credentials()));
    assert_eq!(
        handle(
            &mut controller,
            Event::Command(Command::RequestCurrentState)
        ),
        [state(State::Provisioned), result(Rpc::CurrentState, &[URL])]
    );
}

#[test]
fn credentials_at_the_byte_limits_are_accepted() {
    let ssid = "s".repeat(MAX_SSID_BYTES);
    let password = "p".repeat(MAX_PASSWORD_BYTES);
    let mut controller = unconfigured();
    let actions = handle(&mut controller, wifi(&ssid, &password));
    assert!(matches!(actions[..], [_, Action::StartTrial { .. }]));
    // An open network has an empty password.
    let mut controller = unconfigured();
    let actions = handle(&mut controller, wifi("cafe", ""));
    assert!(matches!(actions[..], [_, Action::StartTrial { .. }]));
}

#[test]
fn credential_rules_count_bytes_and_reject_nul() {
    assert_eq!(Credentials::new("", "x"), Err(CredentialError::EmptySsid));
    assert_eq!(
        Credentials::new(&"s".repeat(33), "x"),
        Err(CredentialError::SsidTooLong)
    );
    // Eleven three-byte characters are 33 bytes, though only 11 characters.
    assert_eq!(
        Credentials::new(&"€".repeat(11), "x"),
        Err(CredentialError::SsidTooLong)
    );
    assert_eq!(
        Credentials::new("net", &"p".repeat(65)),
        Err(CredentialError::PasswordTooLong)
    );
    assert_eq!(
        Credentials::new("ne\0t", "x"),
        Err(CredentialError::ContainsNul)
    );
    assert_eq!(
        Credentials::new("net", "pass\0word"),
        Err(CredentialError::ContainsNul)
    );
    assert_eq!(
        Credentials::from_bytes(b"net\xff", b"x"),
        Err(CredentialError::NotUtf8)
    );
    assert_eq!(
        Credentials::from_bytes(b"net", b"\xc3\x28"),
        Err(CredentialError::NotUtf8)
    );
    let ok = Credentials::from_bytes("caf\u{e9}".as_bytes(), b"").unwrap();
    assert_eq!(ok.ssid(), "caf\u{e9}");
    assert_eq!(ok.password(), "");
}

#[test]
fn invalid_credentials_get_an_error_and_start_nothing() {
    let invalid: Vec<(&str, Vec<u8>, Vec<u8>)> = vec![
        ("empty ssid", vec![], b"password".to_vec()),
        ("ssid over 32 bytes", vec![b's'; 33], b"password".to_vec()),
        ("password over 64 bytes", b"net".to_vec(), vec![b'p'; 65]),
        ("ssid not UTF-8", b"net\xff".to_vec(), b"password".to_vec()),
        (
            "password not UTF-8",
            b"net".to_vec(),
            b"pw\xc3\x28".to_vec(),
        ),
        ("NUL in ssid", b"ne\0t".to_vec(), b"password".to_vec()),
        ("NUL in password", b"net".to_vec(), b"pass\0word".to_vec()),
    ];
    for (name, ssid, password) in invalid {
        for mut controller in [unconfigured(), configured()] {
            let before = controller.state();
            assert_eq!(
                handle(&mut controller, wifi_bytes(&ssid, &password)),
                [error(ErrorCode::InvalidRpc)],
                "{name}"
            );
            assert_eq!(controller.state(), before, "{name}");
        }
    }
}

#[test]
fn a_trial_times_out_after_thirty_seconds_without_a_change() {
    let mut controller = unconfigured();
    let trial = start_trial(&mut controller, SSID, PASSWORD);
    assert_eq!(handle(&mut controller, Event::Tick { now_ms: 5_000 }), []);
    assert_eq!(
        handle(
            &mut controller,
            Event::Tick {
                now_ms: 5_000 + TRIAL_TIMEOUT_MS - 1
            }
        ),
        []
    );
    assert_eq!(
        handle(
            &mut controller,
            Event::Tick {
                now_ms: 5_000 + TRIAL_TIMEOUT_MS
            }
        ),
        [
            Action::AbandonTrial { trial },
            error(ErrorCode::UnableToConnect),
            state(State::Ready)
        ]
    );
    assert!(!controller.is_provisioned());
    // The connection arriving late commits nothing.
    assert_eq!(handle(&mut controller, connected(trial)), []);
    assert_eq!(handle(&mut controller, Event::Persisted { trial }), []);
    assert!(!controller.is_provisioned());
    assert_eq!(TRIAL_TIMEOUT_MS, 30_000);
}

#[test]
fn a_commit_in_flight_is_not_timed_out() {
    let mut controller = unconfigured();
    let trial = start_trial(&mut controller, SSID, PASSWORD);
    handle(&mut controller, Event::Tick { now_ms: 0 });
    handle(&mut controller, connected(trial));
    assert_eq!(
        handle(&mut controller, Event::Tick { now_ms: 10_000_000 }),
        []
    );
    assert_eq!(
        handle(&mut controller, Event::Persisted { trial })[2],
        Action::SetupComplete
    );
}

#[test]
fn the_next_command_clears_a_reported_error() {
    let mut controller = unconfigured();
    let trial = start_trial(&mut controller, SSID, PASSWORD);
    assert_eq!(
        handle(&mut controller, Event::TrialFailed { trial }),
        [
            Action::AbandonTrial { trial },
            error(ErrorCode::UnableToConnect),
            state(State::Ready)
        ]
    );
    assert_eq!(
        handle(
            &mut controller,
            Event::Command(Command::RequestCurrentState)
        ),
        [error(ErrorCode::None), state(State::Ready)]
    );
    // With no error standing, nothing is cleared again.
    assert_eq!(
        handle(
            &mut controller,
            Event::Command(Command::RequestCurrentState)
        ),
        [state(State::Ready)]
    );
}

#[test]
fn a_failed_replacement_keeps_the_old_credentials() {
    for failure in ["refused", "timeout"] {
        let mut controller = configured();
        let trial = start_trial(&mut controller, SSID, PASSWORD);
        assert_eq!(controller.state(), State::Provisioning);
        // The old record stays committed for the whole trial.
        assert!(controller.is_provisioned());
        assert_eq!(controller.committed(), Some(&old_credentials()));
        let actions = match failure {
            "refused" => handle(&mut controller, Event::TrialFailed { trial }),
            _ => {
                handle(&mut controller, Event::Tick { now_ms: 1 });
                handle(
                    &mut controller,
                    Event::Tick {
                        now_ms: 1 + TRIAL_TIMEOUT_MS,
                    },
                )
            }
        };
        assert_eq!(
            actions,
            [
                Action::AbandonTrial { trial },
                error(ErrorCode::UnableToConnect),
                state(State::Provisioned)
            ],
            "{failure}"
        );
        assert!(controller.is_provisioned());
        assert_eq!(controller.committed(), Some(&old_credentials()));
    }
}

#[test]
fn a_successful_replacement_commits_only_after_the_write() {
    let mut controller = configured();
    let trial = start_trial(&mut controller, SSID, PASSWORD);
    handle(&mut controller, connected(trial));
    assert_eq!(controller.committed(), Some(&old_credentials()));
    handle(&mut controller, Event::Persisted { trial });
    assert_eq!(controller.committed(), Some(&credentials()));
}

#[test]
fn a_failed_write_reports_an_error_and_commits_nothing() {
    for (mut controller, after, kept) in [
        (unconfigured(), State::Ready, None),
        (configured(), State::Provisioned, Some(old_credentials())),
    ] {
        let trial = start_trial(&mut controller, SSID, PASSWORD);
        handle(&mut controller, connected(trial));
        assert_eq!(
            handle(&mut controller, Event::PersistFailed { trial }),
            [
                Action::AbandonTrial { trial },
                error(ErrorCode::Unknown),
                state(after)
            ]
        );
        assert_eq!(controller.committed(), kept.as_ref());
        // A late success report for the failed write changes nothing.
        assert_eq!(handle(&mut controller, Event::Persisted { trial }), []);
        assert_eq!(controller.committed(), kept.as_ref());
    }
}

#[test]
fn callbacks_from_a_superseded_trial_cannot_commit() {
    let mut controller = configured();
    let first = start_trial(&mut controller, "FirstNetwork", "first-password");
    let actions = handle(&mut controller, wifi(SSID, PASSWORD));
    let second = match &actions[..] {
        [Action::AbandonTrial { trial }, provisioning, Action::StartTrial {
            trial: second,
            credentials: offered,
        }] => {
            assert_eq!(*trial, first);
            assert_eq!(provisioning, &state(State::Provisioning));
            assert_eq!(offered, &credentials());
            *second
        }
        other => panic!("unexpected actions {other:?}"),
    };
    assert_ne!(first, second);

    assert_eq!(handle(&mut controller, connected(first)), []);
    assert_eq!(
        handle(&mut controller, Event::Persisted { trial: first }),
        []
    );
    assert_eq!(
        handle(&mut controller, Event::TrialFailed { trial: first }),
        []
    );
    assert_eq!(
        handle(&mut controller, Event::PersistFailed { trial: first }),
        []
    );
    assert_eq!(controller.state(), State::Provisioning);
    assert_eq!(controller.committed(), Some(&old_credentials()));

    // The write result cannot arrive before the connection, even for the live trial.
    assert_eq!(
        handle(&mut controller, Event::Persisted { trial: second }),
        []
    );
    assert_eq!(controller.committed(), Some(&old_credentials()));

    assert_eq!(
        handle(&mut controller, connected(second)),
        [Action::Persist {
            trial: second,
            credentials: credentials()
        }]
    );
    // A second connection report does not write twice.
    assert_eq!(handle(&mut controller, connected(second)), []);
    assert_eq!(
        handle(&mut controller, Event::Persisted { trial: first }),
        []
    );
    handle(&mut controller, Event::Persisted { trial: second });
    assert_eq!(controller.committed(), Some(&credentials()));
    // Reports after the commit are stale too.
    assert_eq!(
        handle(&mut controller, Event::TrialFailed { trial: second }),
        []
    );
    assert_eq!(
        handle(&mut controller, Event::Persisted { trial: second }),
        []
    );
    assert_eq!(controller.committed(), Some(&credentials()));
}

#[test]
fn new_credentials_during_a_write_are_refused_and_the_write_finishes() {
    let mut controller = unconfigured();
    let trial = start_trial(&mut controller, SSID, PASSWORD);
    handle(&mut controller, connected(trial));
    // The write cannot be recalled, so its trial must stay the live one.
    assert_eq!(
        handle(&mut controller, wifi("OtherNetwork", "other-password")),
        [error(ErrorCode::Unknown)]
    );
    assert_eq!(
        handle(&mut controller, Event::Persisted { trial })[2],
        Action::SetupComplete
    );
    assert_eq!(controller.committed(), Some(&credentials()));
}

#[test]
fn repeated_read_only_requests_repeat_their_answers_and_change_nothing() {
    for mut controller in [unconfigured(), configured()] {
        let before = controller.state();
        for _ in 0..50 {
            let actions = handle(
                &mut controller,
                Event::Command(Command::RequestCurrentState),
            );
            assert_eq!(actions[0], state(before));
            let actions = handle(&mut controller, Event::Command(Command::RequestDeviceInfo));
            assert!(matches!(actions[..], [Action::Reply(_)]));
        }
        assert_eq!(controller.state(), before);
    }
}

#[test]
fn an_unknown_command_gets_the_unknown_command_error() {
    let mut controller = unconfigured();
    for id in [0x00, 0x05, 0x06, 0x07, 0xFE] {
        let actions = handle(&mut controller, Event::Command(Command::Unknown(id)));
        assert_eq!(actions.last(), Some(&error(ErrorCode::UnknownRpc)));
        assert!(actions.len() <= 2);
    }
    assert_eq!(controller.state(), State::Ready);
}

#[test]
fn an_undecodable_frame_gets_the_invalid_packet_error_every_time() {
    let mut controller = configured();
    for failure in [
        DecodeError::BadChecksum,
        DecodeError::InvalidRpc,
        DecodeError::BadChecksum,
    ] {
        assert_eq!(
            handle(&mut controller, Event::DecodeFailed(failure)),
            [error(ErrorCode::InvalidRpc)]
        );
    }
    assert_eq!(controller.state(), State::Provisioned);
}

fn network(ssid: &str, rssi: i8, auth_required: bool) -> Network {
    Network {
        ssid: ssid.into(),
        rssi,
        auth_required,
    }
}

#[test]
fn a_scan_lists_each_network_and_ends_with_an_empty_result() {
    let mut controller = unconfigured();
    let scan = || Event::Command(Command::RequestScan);
    assert_eq!(handle(&mut controller, scan()), [Action::StartScan]);
    // A repeated request joins the scan already running.
    assert_eq!(handle(&mut controller, scan()), []);
    assert_eq!(
        handle(
            &mut controller,
            Event::ScanFinished(vec![
                network("HomeNetwork", -60, true),
                network("cafe", -127, false),
                network("", -40, true),
                network(&"s".repeat(33), -41, true),
                network("near", 0, true),
            ])
        ),
        [
            result(Rpc::Scan, &["HomeNetwork", "-60", "YES"]),
            result(Rpc::Scan, &["cafe", "-127", "NO"]),
            result(Rpc::Scan, &["near", "0", "YES"]),
            result(Rpc::Scan, &[]),
        ]
    );
    // A result nobody asked for is not sent.
    assert_eq!(
        handle(
            &mut controller,
            Event::ScanFinished(vec![network("late", -50, true)])
        ),
        []
    );
    assert_eq!(handle(&mut controller, scan()), [Action::StartScan]);
    assert_eq!(
        handle(&mut controller, Event::ScanFinished(vec![])),
        [result(Rpc::Scan, &[])]
    );
}

#[test]
fn access_points_of_one_network_are_listed_once_with_the_strongest_signal() {
    let mut controller = unconfigured();
    handle(&mut controller, Event::Command(Command::RequestScan));
    // An office: one name on many access points, which must not crowd out the others.
    let mut networks = vec![
        network("Office", -70, true),
        network("Guest", -80, false),
        network("Office", -45, true),
    ];
    networks.extend((0..60).map(|_| network("Office", -75, true)));
    networks.push(network("Home", -90, true));
    // An open access point with a protected network's name does not make the network open.
    networks.push(network("Guest", -85, true));
    assert_eq!(
        handle(&mut controller, Event::ScanFinished(networks)),
        [
            result(Rpc::Scan, &["Office", "-45", "YES"]),
            result(Rpc::Scan, &["Guest", "-80", "YES"]),
            result(Rpc::Scan, &["Home", "-90", "YES"]),
            result(Rpc::Scan, &[]),
        ]
    );
}

#[test]
fn a_scan_reports_at_most_32_networks_and_still_terminates_the_list() {
    let mut controller = unconfigured();
    handle(&mut controller, Event::Command(Command::RequestScan));
    let networks: Vec<Network> = (0..200)
        .map(|index| network(&format!("network-{index}"), -50, true))
        .collect();
    let actions = handle(&mut controller, Event::ScanFinished(networks));
    assert_eq!(MAX_SCAN_RESULTS, 32);
    assert_eq!(actions.len(), MAX_SCAN_RESULTS + 1);
    assert_eq!(actions[0], result(Rpc::Scan, &["network-0", "-50", "YES"]));
    assert_eq!(
        actions[31],
        result(Rpc::Scan, &["network-31", "-50", "YES"])
    );
    assert_eq!(actions[32], result(Rpc::Scan, &[]));
}

#[test]
fn a_failed_scan_reports_an_error_and_allows_another() {
    let mut controller = unconfigured();
    handle(&mut controller, Event::Command(Command::RequestScan));
    assert_eq!(
        handle(&mut controller, Event::ScanFailed),
        [error(ErrorCode::Unknown)]
    );
    assert_eq!(handle(&mut controller, Event::ScanFailed), []);
    assert_eq!(
        handle(&mut controller, Event::Command(Command::RequestScan)),
        [error(ErrorCode::None), Action::StartScan]
    );
}

#[test]
fn a_running_board_answers_provisioning_then_restarts_with_the_new_credentials() {
    let mut controller = configured();
    assert_eq!(handle(&mut controller, Event::RuntimeStarted), []);
    // Garbage must not reboot the board.
    assert_eq!(
        handle(&mut controller, wifi_bytes(b"", b"password")),
        [error(ErrorCode::InvalidRpc)]
    );
    // The reply comes first: the restart is the last thing the board does.
    assert_eq!(
        handle(&mut controller, wifi(SSID, PASSWORD)),
        [
            error(ErrorCode::None),
            state(State::Provisioning),
            Action::RestartIntoSetup {
                credentials: credentials()
            }
        ]
    );
    assert_eq!(controller.state(), State::Provisioning);
    // The board is on its way down: nothing more is answered or started.
    assert_eq!(handle(&mut controller, wifi(SSID, PASSWORD)), []);
    assert_eq!(
        handle(
            &mut controller,
            Event::Command(Command::RequestCurrentState)
        ),
        []
    );
    // Nothing was tried or committed: setup mode tries the carried credentials after the restart.
    assert_eq!(controller.committed(), Some(&old_credentials()));
    assert!(controller.is_provisioned());
}

#[test]
fn carried_credentials_run_one_trial_after_the_restart_and_the_client_gets_the_result() {
    // Setup mode on a configured board feeds the carried credentials in as a Wi-Fi settings command.
    let mut controller = configured();
    let trial = start_trial(&mut controller, SSID, PASSWORD);
    assert_eq!(controller.state(), State::Provisioning);
    assert_eq!(
        handle(&mut controller, connected(trial)),
        [Action::Persist {
            trial,
            credentials: credentials()
        }]
    );
    assert_eq!(
        handle(&mut controller, Event::Persisted { trial }),
        [
            state(State::Provisioned),
            result(Rpc::WifiSettings, &[URL]),
            Action::SetupComplete
        ]
    );
    assert_eq!(controller.committed(), Some(&credentials()));
}

#[test]
fn carried_credentials_that_fail_leave_the_stored_network_and_allow_a_correction() {
    let mut controller = configured();
    let first = start_trial(&mut controller, SSID, "wrong-password");
    assert_eq!(
        handle(&mut controller, Event::TrialFailed { trial: first }),
        [
            Action::AbandonTrial { trial: first },
            error(ErrorCode::UnableToConnect),
            state(State::Provisioned)
        ]
    );
    assert_eq!(controller.committed(), Some(&old_credentials()));
    // The runtime has not started, so the correction is tried at once, without another restart.
    let second = start_trial(&mut controller, SSID, PASSWORD);
    assert_ne!(first, second);
    handle(&mut controller, connected(second));
    handle(&mut controller, Event::Persisted { trial: second });
    assert_eq!(controller.committed(), Some(&credentials()));
}

#[test]
fn a_configured_board_that_boots_offline_answers_and_accepts_a_repair() {
    let mut controller = configured();
    let ask = || Event::Command(Command::RequestCurrentState);
    // Before the runtime and after it starts, with the stored network out of reach.
    for runtime in [false, true] {
        if runtime {
            assert_eq!(handle(&mut controller, Event::RuntimeStarted), []);
        }
        assert_eq!(handle(&mut controller, Event::Offline), []);
        assert_eq!(
            handle(&mut controller, ask()),
            [state(State::Provisioned), result(Rpc::CurrentState, &[])]
        );
        assert_eq!(
            handle(&mut controller, Event::Command(Command::RequestScan)),
            [Action::StartScan]
        );
        assert_eq!(
            handle(
                &mut controller,
                Event::ScanFinished(vec![network("Repair", -40, true)])
            ),
            [
                result(Rpc::Scan, &["Repair", "-40", "YES"]),
                result(Rpc::Scan, &[])
            ]
        );
    }
    assert_eq!(
        handle(&mut controller, wifi(SSID, PASSWORD)),
        [
            state(State::Provisioning),
            Action::RestartIntoSetup {
                credentials: credentials()
            }
        ]
    );
}

#[test]
fn a_trial_finishes_after_its_client_disconnects_and_the_next_client_sees_the_result() {
    let mut controller = unconfigured();
    let trial = start_trial(&mut controller, SSID, PASSWORD);
    // The client is gone: a cut-off frame reaches the decoder and nothing else arrives.
    assert_eq!(
        handle(
            &mut controller,
            Event::DecodeFailed(DecodeError::BadChecksum)
        ),
        [error(ErrorCode::InvalidRpc)]
    );
    assert_eq!(handle(&mut controller, Event::Tick { now_ms: 5_000 }), []);
    handle(&mut controller, connected(trial));
    assert!(handle(&mut controller, Event::Persisted { trial }).contains(&Action::SetupComplete));
    handle(&mut controller, Event::RuntimeStarted);
    // A new client asks where things stand.
    assert_eq!(
        handle(
            &mut controller,
            Event::Command(Command::RequestCurrentState)
        ),
        [
            error(ErrorCode::None),
            state(State::Provisioned),
            result(Rpc::CurrentState, &[URL])
        ]
    );
}

#[test]
fn a_trial_abandoned_by_its_client_times_out_and_setup_stays_available() {
    let mut controller = unconfigured();
    let trial = start_trial(&mut controller, SSID, "wrong-password");
    handle(&mut controller, Event::Tick { now_ms: 0 });
    assert_eq!(
        handle(
            &mut controller,
            Event::Tick {
                now_ms: TRIAL_TIMEOUT_MS
            }
        ),
        [
            Action::AbandonTrial { trial },
            error(ErrorCode::UnableToConnect),
            state(State::Ready)
        ]
    );
    assert!(!controller.is_provisioned());
    let next = start_trial(&mut controller, SSID, PASSWORD);
    assert_ne!(trial, next);
}

#[test]
fn the_hostname_is_the_product_name_and_the_station_address_in_lowercase_hex() {
    assert_eq!(
        hostname(&[0xA1, 0xB2, 0xC3, 0x0D, 0x0E, 0xF6]),
        "esp-shazam-a1b2c30d0ef6"
    );
    assert_eq!(hostname(&[0; 6]), "esp-shazam-000000000000");
    // One DNS label, and short enough for a DHCP host name.
    assert!(hostname(&[0xFF; 6]).len() <= 32);
}

#[test]
fn the_dashboard_address_is_plain_http_on_the_station_address() {
    assert_eq!(
        dashboard_url(std::net::Ipv4Addr::new(192, 168, 23, 154)),
        URL
    );
    assert!(dashboard_url(std::net::Ipv4Addr::BROADCAST).len() <= MAX_URL_BYTES);
}

#[test]
fn a_trial_is_given_up_after_three_failed_attempts() {
    assert_eq!(TRIAL_ATTEMPTS, 3);
    let mut watch = TrialWatch::new(1_000);
    assert_eq!(watch.tick(1_500), TrialStep::Wait);
    assert_eq!(watch.attempt_failed(4_000), TrialStep::Retry);
    assert_eq!(watch.attempt_failed(7_000), TrialStep::Retry);
    assert_eq!(watch.tick(7_500), TrialStep::Wait);
    assert_eq!(watch.attempt_failed(10_000), TrialStep::GiveUp);
    // Giving up is final.
    assert_eq!(watch.tick(10_001), TrialStep::GiveUp);
    assert_eq!(watch.attempt_failed(10_002), TrialStep::GiveUp);
}

#[test]
fn a_trial_is_given_up_before_the_reference_client_stops_waiting() {
    // The reference client waits 30 s for the result of a Wi-Fi settings command.
    const CLIENT_RPC_TIMEOUT_MS: u64 = 30_000;
    assert_eq!(TRIAL_GIVE_UP_MS, 20_000);
    const { assert!(TRIAL_GIVE_UP_MS + 5_000 <= CLIENT_RPC_TIMEOUT_MS) };
    const { assert!(TRIAL_GIVE_UP_MS < TRIAL_TIMEOUT_MS) };
    let watch = TrialWatch::new(1_000);
    assert_eq!(watch.tick(20_999), TrialStep::Wait);
    assert_eq!(watch.tick(21_000), TrialStep::GiveUp);
    // An attempt that ends after the limit is not retried.
    let mut late = TrialWatch::new(0);
    assert_eq!(late.attempt_failed(19_999), TrialStep::Retry);
    assert_eq!(late.attempt_failed(20_000), TrialStep::GiveUp);
    // A clock that steps backwards reads as no time passed.
    assert_eq!(TrialWatch::new(5_000).tick(0), TrialStep::Wait);
}

#[test]
fn read_only_requests_never_restart_a_running_board() {
    let mut controller = configured();
    handle(&mut controller, Event::RuntimeStarted);
    handle(&mut controller, Event::Online { url: URL.into() });
    let mut all = Vec::new();
    for _ in 0..10 {
        for command in [
            Command::RequestCurrentState,
            Command::RequestDeviceInfo,
            Command::RequestScan,
            Command::Unknown(0x07),
        ] {
            all.extend(handle(&mut controller, Event::Command(command)));
        }
        all.extend(handle(
            &mut controller,
            Event::DecodeFailed(DecodeError::BadChecksum),
        ));
        all.extend(handle(&mut controller, Event::ScanFinished(vec![])));
    }
    assert!(!all
        .iter()
        .any(|action| matches!(action, Action::RestartIntoSetup { .. })));
    assert!(all.contains(&result(Rpc::CurrentState, &[URL])));
}

#[test]
fn starting_the_runtime_ends_an_unfinished_trial() {
    let mut controller = configured();
    let trial = start_trial(&mut controller, SSID, PASSWORD);
    assert_eq!(
        handle(&mut controller, Event::RuntimeStarted),
        [
            Action::AbandonTrial { trial },
            error(ErrorCode::UnableToConnect),
            state(State::Provisioned)
        ]
    );
    assert_eq!(handle(&mut controller, connected(trial)), []);
    assert_eq!(controller.committed(), Some(&old_credentials()));
}

#[test]
fn an_address_too_long_for_a_frame_is_left_out() {
    assert_eq!(MAX_URL_BYTES, 128);
    let long = format!("http://{}", "a".repeat(400));
    let mut controller = unconfigured();
    let trial = start_trial(&mut controller, SSID, PASSWORD);
    handle(
        &mut controller,
        Event::TrialConnected {
            trial,
            url: long.clone(),
        },
    );
    assert_eq!(
        handle(&mut controller, Event::Persisted { trial }),
        [
            state(State::Provisioned),
            result(Rpc::WifiSettings, &[]),
            Action::SetupComplete
        ]
    );
    handle(&mut controller, Event::Online { url: long });
    assert_eq!(
        handle(
            &mut controller,
            Event::Command(Command::RequestCurrentState)
        ),
        [state(State::Provisioned), result(Rpc::CurrentState, &[])]
    );
}

const UPDATE_TOKEN: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";

fn updates_on() -> Setting {
    Setting::turned_on([0x5A; RANDOM_BYTES])
}

fn ask_updates() -> Event {
    Event::Command(Command::RequestUpdateSetting)
}

fn set_updates(on: bool) -> Event {
    Event::Command(Command::SetUpdates { on })
}

#[test]
fn the_update_setting_is_read_as_one_word_and_never_with_the_token() {
    for (status, word) in [
        (Status::Undecided, "undecided"),
        (Status::Off, "off"),
        (Status::On, "on"),
    ] {
        let mut controller = Controller::new(info(), None, status);
        assert_eq!(controller.updates(), status);
        for _ in 0..2 {
            assert_eq!(
                handle(&mut controller, ask_updates()),
                [result(Rpc::UpdateSetting, &[word])]
            );
        }
        assert_eq!(controller.state(), State::Ready);
    }
}

#[test]
fn turning_updates_on_stores_first_and_then_returns_the_new_token_once() {
    let mut controller = unconfigured();
    // Nothing is answered until the firmware has stored the setting.
    assert_eq!(
        handle(&mut controller, set_updates(true)),
        [Action::SetUpdates { on: true }]
    );
    assert_eq!(controller.updates(), Status::Undecided);
    assert_eq!(
        handle(&mut controller, Event::UpdatesSet(updates_on())),
        [result(Rpc::SetUpdates, &["on", UPDATE_TOKEN])]
    );
    assert_eq!(controller.updates(), Status::On);
    // Reading the setting afterwards gives the word alone.
    assert_eq!(
        handle(&mut controller, ask_updates()),
        [result(Rpc::UpdateSetting, &["on"])]
    );
    assert_redacted_token(&format!("{controller:?}"));
}

#[test]
fn turning_updates_off_stores_first_and_then_confirms() {
    let mut controller = Controller::new(info(), Some(old_credentials()), Status::On);
    assert_eq!(
        handle(&mut controller, set_updates(false)),
        [Action::SetUpdates { on: false }]
    );
    assert_eq!(controller.updates(), Status::On);
    assert_eq!(
        handle(&mut controller, Event::UpdatesSet(Setting::Off)),
        [result(Rpc::SetUpdates, &["off"])]
    );
    assert_eq!(controller.updates(), Status::Off);
}

#[test]
fn a_setting_that_was_not_stored_reports_an_error_and_changes_nothing() {
    let mut controller = Controller::new(info(), None, Status::Off);
    handle(&mut controller, set_updates(true));
    assert_eq!(
        handle(&mut controller, Event::UpdatesNotSet),
        [error(ErrorCode::Unknown)]
    );
    assert_eq!(controller.updates(), Status::Off);
    // The next command clears the error, as for every command.
    assert_eq!(
        handle(&mut controller, ask_updates()),
        [error(ErrorCode::None), result(Rpc::UpdateSetting, &["off"])]
    );
}

#[test]
fn the_update_setting_changes_on_a_running_board_without_a_restart() {
    let mut controller = configured();
    handle(&mut controller, Event::RuntimeStarted);
    handle(&mut controller, Event::Online { url: URL.into() });
    let actions = handle(&mut controller, set_updates(true));
    assert_eq!(actions, [Action::SetUpdates { on: true }]);
    assert_eq!(
        handle(&mut controller, Event::UpdatesSet(updates_on())),
        [result(Rpc::SetUpdates, &["on", UPDATE_TOKEN])]
    );
    assert_eq!(controller.state(), State::Provisioned);
    assert_eq!(controller.committed(), Some(&old_credentials()));
}

#[test]
fn the_update_setting_changes_during_a_trial_without_touching_it() {
    let mut controller = unconfigured();
    let trial = start_trial(&mut controller, SSID, PASSWORD);
    assert_eq!(
        handle(&mut controller, set_updates(false)),
        [Action::SetUpdates { on: false }]
    );
    assert_eq!(
        handle(&mut controller, Event::UpdatesSet(Setting::Off)),
        [result(Rpc::SetUpdates, &["off"])]
    );
    assert_eq!(controller.state(), State::Provisioning);
    // The trial goes on to its own result.
    let actions = handle(&mut controller, connected(trial));
    assert!(matches!(actions[..], [Action::Persist { .. }]));
}

#[test]
fn a_board_about_to_restart_ignores_the_update_commands() {
    let mut controller = configured();
    handle(&mut controller, Event::RuntimeStarted);
    handle(&mut controller, wifi(SSID, PASSWORD));
    assert_eq!(handle(&mut controller, set_updates(true)), []);
    assert_eq!(handle(&mut controller, ask_updates()), []);
}

#[test]
fn debug_output_never_shows_the_update_token() {
    let mut controller = unconfigured();
    let event = Event::UpdatesSet(updates_on());
    assert_redacted_token(&format!("{event:?}"));
    let replies = handle(&mut controller, event);
    assert_redacted_token(&format!("{replies:?}"));
    assert_redacted_token(&format!("{controller:?}"));
}

fn assert_redacted_token(text: &str) {
    assert!(!text.contains(UPDATE_TOKEN), "{text}");
    let decimal = format!("{:?}", UPDATE_TOKEN.as_bytes());
    assert!(!text.contains(decimal.trim_matches(['[', ']'])), "{text}");
}

/// The secret text, and the decimal bytes a derived `Debug` of a byte vector would print.
fn assert_redacted(text: &str) {
    for secret in [SSID, PASSWORD, OLD_SSID, OLD_PASSWORD] {
        assert!(!text.contains(secret), "{text}");
        let decimal = format!("{:?}", secret.as_bytes());
        assert!(!text.contains(decimal.trim_matches(['[', ']'])), "{text}");
    }
}

#[test]
fn debug_output_never_shows_a_network_name_or_password() {
    assert_eq!(
        format!("{:?}", credentials()),
        "Credentials { ssid: <redacted>, password: <redacted> }"
    );
    let mut controller = configured();
    assert_redacted(&format!("{controller:?}"));
    assert_redacted(&format!("{:?}", wifi(SSID, PASSWORD)));
    let started = handle(&mut controller, wifi(SSID, PASSWORD));
    assert_redacted(&format!("{started:?}"));
    assert_redacted(&format!("{controller:?}"));
    let trial = start_trial(&mut controller, SSID, PASSWORD);
    let persist = handle(&mut controller, connected(trial));
    assert!(matches!(persist[..], [Action::Persist { .. }]));
    assert_redacted(&format!("{persist:?}"));
    assert_redacted(&format!("{controller:?}"));
    let done = handle(&mut controller, Event::Persisted { trial });
    assert_redacted(&format!("{done:?}"));
    assert_redacted(&format!("{controller:?}"));
}

#[test]
fn credential_errors_describe_the_rule_and_not_the_value() {
    let cases = [
        (Credentials::new("", PASSWORD), "network name is empty"),
        (
            Credentials::new(&format!("{SSID}{SSID}{SSID}"), PASSWORD),
            "network name exceeds 32 bytes",
        ),
        (
            Credentials::new(SSID, &PASSWORD.repeat(4)),
            "password exceeds 64 bytes",
        ),
        (
            Credentials::new(SSID, &format!("{PASSWORD}\0")),
            "credentials contain a NUL byte",
        ),
        (
            Credentials::from_bytes(SSID.as_bytes(), &[PASSWORD.as_bytes(), b"\xff"].concat()),
            "credentials are not UTF-8",
        ),
    ];
    for (outcome, message) in cases {
        let error = outcome.unwrap_err();
        assert_eq!(error.to_string(), message);
        assert_redacted(&format!("{error:?} {error}"));
    }
}

fn arbitrary_event() -> impl Strategy<Value = Event> {
    let trial = (0u32..6).prop_map(TrialId::from_raw);
    prop_oneof![
        Just(wifi(SSID, PASSWORD)),
        Just(wifi(OLD_SSID, OLD_PASSWORD)),
        Just(wifi_bytes(b"", b"\xff")),
        Just(Event::Command(Command::RequestCurrentState)),
        Just(Event::Command(Command::RequestDeviceInfo)),
        Just(Event::Command(Command::RequestScan)),
        any::<u8>().prop_map(|id| Event::Command(Command::Unknown(id))),
        Just(Event::DecodeFailed(DecodeError::BadChecksum)),
        (0u64..200_000).prop_map(|now_ms| Event::Tick { now_ms }),
        trial.clone().prop_map(connected),
        trial.clone().prop_map(|trial| Event::TrialFailed { trial }),
        trial.clone().prop_map(|trial| Event::Persisted { trial }),
        trial.prop_map(|trial| Event::PersistFailed { trial }),
        (0usize..40).prop_map(|count| Event::ScanFinished(
            (0..count)
                .map(|index| network(&format!("n{index}"), -50, index % 2 == 0))
                .collect()
        )),
        Just(Event::ScanFailed),
        Just(Event::Online { url: URL.into() }),
        Just(Event::Offline),
        Just(Event::RuntimeStarted),
    ]
}

proptest! {
    #[test]
    fn any_event_order_commits_only_what_connected_and_was_written(
        start_configured in any::<bool>(),
        events in proptest::collection::vec(arbitrary_event(), 0..80),
    ) {
        let mut controller = if start_configured { configured() } else { unconfigured() };
        // What the firmware was last asked to write, and for which trial.
        let mut writing: Option<(TrialId, Credentials)> = None;
        let mut connected_trials: Vec<TrialId> = Vec::new();
        let mut started: Vec<TrialId> = Vec::new();
        for event in events {
            let before = controller.committed().cloned();
            if let Event::TrialConnected { trial, .. } = &event {
                connected_trials.push(*trial);
            }
            let persisted = match &event {
                Event::Persisted { trial } => Some(*trial),
                _ => None,
            };
            let actions = handle(&mut controller, event);
            prop_assert!(actions.len() <= MAX_SCAN_RESULTS + 2);
            for action in &actions {
                match action {
                    Action::StartTrial { trial, .. } => {
                        prop_assert!(!started.contains(trial), "trial ids are never reused");
                        started.push(*trial);
                    }
                    Action::Persist { trial, credentials } => {
                        prop_assert!(started.contains(trial));
                        prop_assert!(connected_trials.contains(trial));
                        writing = Some((*trial, credentials.clone()));
                    }
                    _ => {}
                }
            }
            let after = controller.committed().cloned();
            if actions.contains(&Action::SetupComplete) {
                let (trial, credentials) = writing.clone().expect("a write was requested");
                prop_assert_eq!(persisted, Some(trial));
                prop_assert_eq!(after.as_ref(), Some(&credentials));
            } else {
                prop_assert_eq!(after, before);
            }
            prop_assert_eq!(controller.is_provisioned(), controller.committed().is_some());
            let expected = match controller.state() {
                State::Provisioning => None,
                State::Provisioned => Some(true),
                State::Ready => Some(false),
                State::Stopped => panic!("the controller never stops"),
            };
            if let Some(expected) = expected {
                prop_assert_eq!(controller.is_provisioned(), expected);
            }
        }
    }
}

fn driver_fields(ssid: &[u8], password: &[u8]) -> ([u8; 32], [u8; 64]) {
    let mut ssid_field = [0; 32];
    ssid_field[..ssid.len()].copy_from_slice(ssid);
    let mut password_field = [0; 64];
    password_field[..password.len()].copy_from_slice(password);
    (ssid_field, password_field)
}

#[test]
fn driver_fields_end_at_the_first_nul() {
    let (ssid, password) = driver_fields(b"old-network", b"old-password");
    let found = Credentials::from_driver_fields(&ssid, &password).expect("credentials");
    assert_eq!(found.ssid(), "old-network");
    assert_eq!(found.password(), "old-password");
}

#[test]
fn driver_fields_may_fill_their_whole_width() {
    let (ssid, password) = driver_fields(&[b's'; 32], &[b'a'; 64]);
    let found = Credentials::from_driver_fields(&ssid, &password).expect("credentials");
    assert_eq!(found.ssid().len(), 32);
    assert_eq!(found.password().len(), 64);
}

#[test]
fn driver_fields_without_a_usable_name_give_nothing() {
    let (empty, password) = driver_fields(b"", b"password");
    assert_eq!(Credentials::from_driver_fields(&empty, &password), None);
    let (not_text, password) = driver_fields(&[0xFF, 0xFE], b"password");
    assert_eq!(Credentials::from_driver_fields(&not_text, &password), None);
}

#[test]
fn driver_fields_with_an_empty_password_are_an_open_network() {
    let (ssid, password) = driver_fields(b"cafe", b"");
    let found = Credentials::from_driver_fields(&ssid, &password).expect("credentials");
    assert_eq!(found.password(), "");
}
