// ABOUTME: Serial setup on the main thread: Improv over the console, one Wi-Fi connection trial at a time, the stored
// ABOUTME: record, the credentials a restart carries in RTC memory, and the update choice. The decisions live in core::provisioning.

//! # Who owns the station
//!
//! One thread, the main one, and one holder at a time:
//!
//! 1. [`run`] opens the station and holds it for the serial setup phase. It applies the stored
//!    credentials, runs trials of new ones, and retries the stored network while it waits.
//! 2. `run` returns the station to `lib.rs`, which moves it into `health::supervise`. From then
//!    on `net::LinkSupervisor` is the only code that connects it, and it is the retry loop for
//!    stored credentials that stop working.
//!
//! [`Service`] is the Improv side of both phases. It never keeps the station: each `poll`
//! borrows it from the current holder, on the holder's own thread.
//!
//! # New credentials while the runtime is up
//!
//! The runtime's threads cannot be stopped, so the station cannot be lent to a trial. The
//! controller answers "provisioning" and asks for a restart; the credentials ride it in RTC
//! memory (`CARRIED`). The next boot takes them out, wipes them, and feeds them to the
//! controller as a Wi-Fi settings command. They are tried once, and only a trial that connects
//! is written to flash. A power cycle clears RTC memory: the client then sees "ready" or
//! "provisioned" and the person sends the settings again.
//!
//! # The update choice
//!
//! The same link carries the two commands that read and set whether the board accepts
//! over-the-air updates (`core::improv`, `Rpc::UpdateSetting` and `Rpc::SetUpdates`). They work
//! in every phase and need no restart: [`Service`] holds `ota_auth::Updates` and stores the new
//! setting on this task, one short NVS string write, as the input gain and Sonos settings are
//! stored while audio runs. The web server only reads the result.

use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{anyhow, Result};
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::WifiModemPeripheral;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_shazam_core::appliance_health::{boot_mode, Mode, Reason};
use esp_shazam_core::improv::Command;
use esp_shazam_core::improv_transport::Transport;
use esp_shazam_core::provisioning::{
    dashboard_url, hostname, Action, Controller, Credentials, DeviceInfo, Event, TrialId,
    TrialStep, TrialWatch,
};
use esp_shazam_core::wifi_config::{carry_decode, carry_encode, CARRY_BYTES};

use crate::health;
use crate::net::{self, WifiStation};
use crate::ota_auth::Updates;
use crate::serial::Console;
use crate::wifi_config::Store;

/// Credentials for the next boot to try. `.rtc_noinit` survives a software restart and is lost
/// with power, like `health::RECORD`. Its content is trusted only through
/// `core::wifi_config::carry_decode`'s magic and checksum.
#[link_section = ".rtc_noinit"]
static CARRIED: [AtomicU32; CARRY_BYTES / 4] = [const { AtomicU32::new(0) }; CARRY_BYTES / 4];

/// The controller's clock and the station checks run this often.
const TICK_MS: u64 = 100;
/// A provisioned board waits this long for its stored network before it starts the runtime
/// offline. It matches the connect wait that boot had before runtime provisioning.
const STORED_WAIT_MS: u64 = 15_000;
/// While the stored network is out of reach, a new attempt starts this often.
const RETRY_MS: u64 = 5_000;
/// `WifiStation::join` drops the previous association, which reports one disconnect of its
/// own. Disconnects count against a trial only after this long.
const TRIAL_SETTLE_MS: u64 = 500;

/// What the Improv "device information" reply names.
const FIRMWARE_NAME: &str = "esp-shazam";
const CHIP_FAMILY: &str = "ESP32";

fn carry(credentials: &Credentials) {
    let block = carry_encode(credentials);
    for (chunk, word) in block.chunks_exact(4).zip(&CARRIED) {
        let value = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        word.store(value, Ordering::Relaxed);
    }
}

/// Takes the carried credentials out of RTC memory. The memory is wiped whatever it held. Call
/// it first thing at boot, before anything that can fail, so a failed boot cannot keep them.
pub fn take_carried() -> Option<Credentials> {
    let mut block = [0; CARRY_BYTES];
    for (chunk, word) in block.chunks_exact_mut(4).zip(&CARRIED) {
        chunk.copy_from_slice(&word.swap(0, Ordering::Relaxed).to_le_bytes());
    }
    let credentials = carry_decode(&block);
    block.fill(0);
    credentials
}

struct LiveTrial {
    id: TrialId,
    watch: TrialWatch,
    started_ms: u64,
    /// `net::disconnect_count` when the trial last looked; `None` until the settle time passes.
    disconnects: Option<u32>,
    /// The address was reported; the trial now waits for the controller's write.
    connected: bool,
    /// The station was joined to another network when the trial began, at this disconnect
    /// count. Until the count moves, the station's address is still that network's.
    leaving: Option<u32>,
}

/// The Improv Serial service: the console transport, the controller and the stored record.
pub struct Service {
    transport: Transport<Console>,
    controller: Controller,
    store: Store,
    updates: Updates,
    trial: Option<LiveTrial>,
    events: VecDeque<Event>,
    last_tick_ms: u64,
    /// The committed network's address as the controller last heard it.
    online: Option<Ipv4Addr>,
    /// The station holds the committed credentials, not a trial's and not none.
    committed_applied: bool,
}

/// What [`run`] hands to the runtime.
pub struct ConfiguredNetwork {
    /// Applied with the stored credentials; connected unless the network is out of reach.
    pub station: WifiStation,
    /// `esp-shazam-` and the station's hardware address.
    pub hostname: String,
    pub service: Service,
}

impl Service {
    /// One pass, without waiting: console in, station progress, controller, replies out.
    /// `station` is lent by its holder for the call. True once setup has completed, which only
    /// happens before the runtime starts.
    pub fn poll(&mut self, station: &mut WifiStation, now_ms: u64) -> bool {
        let mut received = Vec::new();
        if let Err(error) = self.transport.poll(now_ms, &mut received) {
            log::debug!("setup: console read failed: {error}");
        }
        self.events.extend(received);
        if now_ms.saturating_sub(self.last_tick_ms) >= TICK_MS {
            self.last_tick_ms = now_ms;
            self.events.push_back(Event::Tick { now_ms });
            self.watch_trial(station, now_ms);
            if let Some(found) = station.poll_scan() {
                self.events.push_back(match found {
                    Ok(networks) => Event::ScanFinished(networks),
                    Err(error) => {
                        log::warn!("setup: scan failed: {error}");
                        Event::ScanFailed
                    }
                });
            }
        }
        let mut complete = false;
        while let Some(event) = self.events.pop_front() {
            for action in self.controller.handle(event) {
                complete |= self.act(action, station, now_ms);
            }
        }
        health::set_provisioned(self.controller.is_provisioned());
        complete
    }

    /// Tells the controller where the committed network's dashboard is, when that changes.
    pub fn link(&mut self, address: Option<Ipv4Addr>) {
        if address != self.online {
            self.online = address;
            self.events.push_back(match address {
                Some(address) => Event::Online {
                    url: dashboard_url(address),
                },
                None => Event::Offline,
            });
        }
    }

    /// Carries out one action. True for `SetupComplete`.
    fn act(&mut self, action: Action, station: &mut WifiStation, now_ms: u64) -> bool {
        match action {
            Action::Reply(response) => {
                if let Err(error) = self.transport.send(&response) {
                    log::debug!("setup: reply not sent: {error}");
                }
            }
            Action::StartTrial { trial, credentials } => {
                self.committed_applied = false;
                let leaving = station.joined().then(net::disconnect_count);
                match station.join(&credentials) {
                    Ok(()) => {
                        log::info!("setup: trying new Wi-Fi settings");
                        self.trial = Some(LiveTrial {
                            id: trial,
                            watch: TrialWatch::new(now_ms),
                            started_ms: now_ms,
                            disconnects: None,
                            connected: false,
                            leaving,
                        });
                    }
                    Err(error) => {
                        log::warn!("setup: trial not started: {error}");
                        self.events.push_back(Event::TrialFailed { trial });
                    }
                }
            }
            Action::Persist { trial, credentials } => {
                self.events
                    .push_back(match self.store.commit(&credentials) {
                        Ok(()) => Event::Persisted { trial },
                        Err(error) => {
                            log::error!("setup: Wi-Fi settings not saved: {error:#}");
                            Event::PersistFailed { trial }
                        }
                    });
            }
            Action::AbandonTrial { trial } => {
                if self.trial.as_ref().is_some_and(|live| live.id == trial) {
                    log::warn!("setup: new Wi-Fi settings did not connect");
                    self.trial = None;
                    station.leave();
                }
            }
            Action::StartScan => {
                // A scan would end the trial's connection attempt.
                let started = if self.trial.is_some() {
                    Err(anyhow!("a trial is running"))
                } else {
                    station.start_scan()
                };
                if let Err(error) = started {
                    log::warn!("setup: scan not started: {error}");
                    self.events.push_back(Event::ScanFailed);
                }
            }
            Action::SetupComplete => {
                log::info!("setup: Wi-Fi settings connected and saved");
                self.trial = None;
                self.committed_applied = true;
                return true;
            }
            Action::RestartIntoSetup { credentials } => {
                // The reply before this action reaches the client: `Console::write` returns once
                // its last byte is in the UART's transmit FIFO, and esp_restart waits for the
                // FIFO to empty (esp_system/port/soc/esp32/system_internal.c 33-36).
                carry(&credentials);
                health::restart(Reason::Planned)
            }
            Action::SetUpdates { on } => {
                self.events.push_back(match self.updates.set(on) {
                    Ok(setting) => {
                        // The word only: the token goes into the reply and nowhere else.
                        log::info!("updates: turned {} over USB", setting.status().as_str());
                        Event::UpdatesSet(setting)
                    }
                    Err(error) => {
                        log::error!("updates: setting not changed: {error:#}");
                        Event::UpdatesNotSet
                    }
                });
            }
        }
        false
    }

    /// Follows the live trial's station: reports its address, or retries and gives up as
    /// `TrialWatch` says.
    fn watch_trial(&mut self, station: &mut WifiStation, now_ms: u64) {
        let Some(trial) = self.trial.as_mut().filter(|trial| !trial.connected) else {
            return;
        };
        let count = net::disconnect_count();
        if trial.leaving.is_some_and(|before| before != count) {
            trial.leaving = None;
        }
        // An address counts only once the previous network is gone: before that it is the
        // previous network's, and reporting it would save credentials that never connected.
        let address = station.address().filter(|_| trial.leaving.is_none());
        if let Some(address) = address {
            trial.connected = true;
            self.events.push_back(Event::TrialConnected {
                trial: trial.id,
                url: dashboard_url(address),
            });
            return;
        }
        let step = match trial.disconnects {
            None => {
                if now_ms.saturating_sub(trial.started_ms) >= TRIAL_SETTLE_MS {
                    trial.disconnects = Some(count);
                }
                TrialStep::Wait
            }
            Some(seen) if seen != count => {
                trial.disconnects = Some(count);
                trial.watch.attempt_failed(now_ms)
            }
            Some(_) => trial.watch.tick(now_ms),
        };
        match step {
            TrialStep::Wait => {}
            TrialStep::Retry => station.retry(),
            TrialStep::GiveUp => self
                .events
                .push_back(Event::TrialFailed { trial: trial.id }),
        }
    }

    /// Hands `event` to the controller now. For events whose actions are replies only.
    fn tell(&mut self, event: Event, station: &mut WifiStation, now_ms: u64) {
        for action in self.controller.handle(event) {
            self.act(action, station, now_ms);
        }
    }
}

/// The serial setup phase. Call it once at boot, on the main thread, before anything else uses
/// the network.
///
/// - No stored record: stays here, answering Improv Serial, until a trial connects and is
///   saved. This is setup mode; the board does nothing else and may wait for days.
/// - A stored record: applies it and returns when the station has an address, or after
///   `STORED_WAIT_MS` without one. Improv Serial answers during the wait, and new credentials
///   sent then are tried at once.
/// - Credentials carried by a restart: tried first, once. If they fail, the stored record is
///   applied again.
/// - No stored record, but credentials that earlier firmware left in the Wi-Fi driver: tried
///   once and saved if they connect, so an update over the air needs no USB step.
/// - No stored record and an update image still pending verification: if nothing connects, the
///   board restarts and the bootloader returns to the previous image.
///
/// `carried` is what `take_carried` returned at the start of the boot. `recorded` is the mode
/// the boot record selected. The phase runs under the task watchdog
/// instead of the boot deadline (`health::begin_setup`); on return the boot deadline runs again.
pub fn run(
    modem: impl WifiModemPeripheral + 'static,
    sysloop: EspSystemEventLoop,
    nvs: EspDefaultNvsPartition,
    carried: Option<Credentials>,
    recorded: Mode,
) -> Result<ConfiguredNetwork> {
    let store = Store::open(nvs.clone())?;
    let stored = store.load()?;
    // Before the first serial poll and long before the web server: both read what this loads.
    let updates = Updates::start(nvs.clone(), crate::config::CONFIG.ota_token);
    let mut station = net::open_station(modem, sysloop, nvs, stored.is_some())?;
    let hostname = hostname(&station.mac()?);
    let info = DeviceInfo::new(
        FIRMWARE_NAME,
        env!("CARGO_PKG_VERSION"),
        CHIP_FAMILY,
        &hostname,
    )
    .map_err(|error| anyhow!("device information: {error}"))?;
    let mut service = Service {
        transport: Transport::new(Console::open()?),
        controller: Controller::new(info, stored, crate::ota_auth::status()),
        store,
        updates,
        trial: None,
        events: VecDeque::new(),
        last_tick_ms: 0,
        online: None,
        committed_applied: false,
    };
    let provisioned = service.controller.is_provisioned();
    health::set_provisioned(provisioned);
    let mut waiting = health::begin_setup(boot_mode(recorded, provisioned));
    // An update over the air from firmware that compiled its credentials in: the driver still
    // holds them. They are tried like carried ones and saved only if they connect.
    let earlier = station
        .take_earlier_credentials()
        .filter(|_| carried.is_none());
    // An update that cannot reach a network cannot prove itself, and nobody may be near the
    // board. Restarting a pending image makes the bootloader return to the previous one.
    let must_connect = !provisioned && crate::ota::running_pending();
    log::info!(
        "setup: provisioned={provisioned} carried_settings={} earlier_settings={} pending_image={must_connect} name={hostname}",
        carried.is_some(),
        earlier.is_some()
    );
    if let Some(credentials) = carried.or(earlier) {
        service
            .events
            .push_back(Event::Command(Command::WifiSettings {
                ssid: credentials.ssid().as_bytes().to_vec(),
                password: credentials.password().as_bytes().to_vec(),
            }));
    }

    let mut fed_ms = health::now_ms();
    let mut looked_ms = 0;
    let mut applied_ms = 0;
    let mut retried_ms = 0;
    loop {
        let now_ms = health::now_ms();
        if service.poll(&mut station, now_ms) {
            break;
        }
        if must_connect && service.trial.is_none() && !service.controller.is_provisioned() {
            log::error!("setup: this update has no Wi-Fi settings that connect; returning to the previous image");
            std::thread::sleep(std::time::Duration::from_millis(200));
            health::restart(Reason::Planned)
        }
        if now_ms.saturating_sub(fed_ms) >= 1_000 {
            fed_ms = now_ms;
            health::setup_tick(&mut waiting);
        }
        if service.trial.is_none() && service.controller.is_provisioned() {
            if !service.committed_applied {
                // First pass of a provisioned boot, or a trial just failed.
                let applied = service
                    .controller
                    .committed()
                    .map_or(Ok(()), |committed| station.join(committed));
                if let Err(error) = applied {
                    log::warn!("wifi: stored settings not applied: {error}");
                }
                service.committed_applied = true;
                applied_ms = now_ms;
                retried_ms = now_ms;
            }
            if now_ms.saturating_sub(looked_ms) >= TICK_MS && !station.scanning() {
                looked_ms = now_ms;
                let address = station.address();
                service.link(address);
                if address.is_some() {
                    break;
                }
                if now_ms.saturating_sub(applied_ms) >= STORED_WAIT_MS {
                    log::warn!("wifi: stored network not reached; starting offline");
                    break;
                }
                if !station.joined() && now_ms.saturating_sub(retried_ms) >= RETRY_MS {
                    retried_ms = now_ms;
                    station.retry();
                }
            }
        }
        std::thread::sleep(health::SERIAL_POLL);
    }
    let address = station.address();
    if address.is_some() {
        station.log_connected();
    }
    service.link(address);
    service.tell(Event::RuntimeStarted, &mut station, health::now_ms());
    health::end_setup(recorded);
    Ok(ConfiguredNetwork {
        station,
        hostname,
        service,
    })
}
