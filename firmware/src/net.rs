// ABOUTME: Wi-Fi station with a reconnect supervisor, SNTP wall-clock time, and the mDNS name.
// ABOUTME: One owner at a time holds `WifiStation`: serial setup first, then `LinkSupervisor`, both on the main thread.

use std::net::Ipv4Addr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Result};
use esp_idf_svc::eventloop::{EspSubscription, EspSystemEventLoop, System};
use esp_idf_svc::hal::modem::WifiModemPeripheral;
use esp_idf_svc::mdns::EspMdns;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sntp::EspSntp;
use esp_idf_svc::sys::{self, esp};
use esp_idf_svc::wifi::config::ScanConfig;
use esp_idf_svc::wifi::{
    AuthMethod, BlockingWifi, ClientConfiguration, Configuration, EspWifi, WifiDeviceId, WifiEvent,
};
use esp_shazam_core::network_lifecycle::{Network, Snapshot};
use esp_shazam_core::provisioning::{self, Credentials};

#[path = "net_policy.rs"]
mod policy;
use policy::RadioPolicy;

#[path = "network_observation.rs"]
mod observation;
static DRIVER_DISCONNECT_COUNT: observation::DisconnectCount = observation::DisconnectCount::new();

/// Raw wrapping count of driver disconnect events since boot.
pub fn disconnect_count() -> u32 {
    DRIVER_DISCONNECT_COUNT.get()
}

const STREAMING_RADIO: RadioPolicy = RadioPolicy {
    protocol: (sys::WIFI_PROTOCOL_11B | sys::WIFI_PROTOCOL_11G | sys::WIFI_PROTOCOL_11N) as u8,
    power_save: sys::wifi_ps_type_t_WIFI_PS_NONE,
};

/// The station driver and its disconnect observer. Whoever holds this value is the only code
/// that configures, connects or scans the station: `provisioning::run` during setup, then
/// `LinkSupervisor`. It moves from one to the other and is never shared.
pub struct WifiStation {
    wifi: BlockingWifi<EspWifi<'static>>,
    network: Network,
    /// A connection attempt was started and not dropped since. Only then does `leave` call the
    /// driver, so a boot's first `join` reports no disconnect of its own.
    attempted: bool,
    scan_started: Option<Instant>,
    /// What earlier firmware left in the driver's storage; see `driver_credentials`.
    earlier: Option<Credentials>,
    _events: EspSubscription<'static, System>,
}

/// A scan that has not finished by now has failed. A full scan takes about 2.4 s.
const SCAN_LIMIT: Duration = Duration::from_secs(10);

impl WifiStation {
    /// The credentials earlier firmware left in the driver, once. `None` on a provisioned
    /// board.
    pub fn take_earlier_credentials(&mut self) -> Option<Credentials> {
        self.earlier.take()
    }

    pub fn network(&self) -> Network {
        self.network.clone()
    }

    /// The station interface's hardware address.
    pub fn mac(&self) -> Result<[u8; 6]> {
        Ok(self.wifi.wifi().get_mac(WifiDeviceId::Sta)?)
    }

    /// Applies `credentials` and starts one connection attempt without waiting for it. The
    /// driver keeps them in RAM only (`open_station`).
    pub fn join(&mut self, credentials: &Credentials) -> Result<()> {
        self.leave();
        let password = credentials.password();
        self.wifi
            .set_configuration(&Configuration::Client(ClientConfiguration {
                ssid: credentials
                    .ssid()
                    .try_into()
                    .map_err(|_| anyhow!("network name is longer than 32 bytes"))?,
                password: password
                    .try_into()
                    .map_err(|_| anyhow!("password is longer than 64 bytes"))?,
                auth_method: if password.is_empty() {
                    AuthMethod::None
                } else {
                    AuthMethod::WPA2Personal
                },
                ..Default::default()
            }))?;
        self.wifi.wifi_mut().connect()?;
        self.attempted = true;
        Ok(())
    }

    /// Starts another connection attempt with the applied credentials. Fails while one is
    /// still running ("sta is connecting"); that one carries on.
    pub fn retry(&mut self) {
        self.attempted = true;
        if let Err(e) = self.wifi.wifi_mut().connect() {
            log::debug!("wifi: connect attempt not started: {e}");
        }
    }

    /// Drops the association or the attempt in progress, if there is one.
    pub fn leave(&mut self) {
        if !std::mem::take(&mut self.attempted) {
            return;
        }
        if let Err(e) = self.wifi.wifi_mut().disconnect() {
            log::debug!("wifi: disconnect: {e}");
        }
    }

    /// Joined to an access point, with or without an address yet.
    pub fn joined(&self) -> bool {
        self.wifi.is_connected().unwrap_or(false)
    }

    /// The station's address while it is joined and holds one.
    pub fn address(&self) -> Option<Ipv4Addr> {
        observe_link(&self.wifi, &self.network).address
    }

    /// Logs the address, the radio policy read back and the association, as every link-up does.
    pub fn log_connected(&self) {
        log_link_up(&self.wifi, "connected");
    }

    pub fn scanning(&self) -> bool {
        self.scan_started.is_some()
    }

    /// Starts a scan of every channel without waiting for it. The driver refuses a scan during
    /// a connection attempt, so an attempt in progress is dropped first; the owner retries
    /// after the scan. A joined station stays joined and goes off its channel while scanning.
    pub fn start_scan(&mut self) -> Result<()> {
        if !self.joined() {
            self.leave();
        }
        self.wifi
            .wifi_mut()
            .start_scan(&ScanConfig::default(), false)?;
        self.scan_started = Some(Instant::now());
        Ok(())
    }

    /// `None` while the scan runs or when none was started. Otherwise the networks found, or
    /// the reason there are none.
    pub fn poll_scan(&mut self) -> Option<Result<Vec<provisioning::Network>>> {
        let started = self.scan_started?;
        if !self.wifi.wifi().is_scan_done().unwrap_or(false) {
            if started.elapsed() < SCAN_LIMIT {
                return None;
            }
            self.scan_started = None;
            if let Err(e) = self.wifi.wifi_mut().stop_scan() {
                log::debug!("wifi: stop scan: {e}");
            }
            return Some(Err(anyhow!("scan did not finish")));
        }
        self.scan_started = None;
        let found = self.wifi.wifi_mut().get_scan_result().map(|found| {
            found
                .into_iter()
                .map(|access_point| provisioning::Network {
                    ssid: access_point.ssid.as_str().to_owned(),
                    rssi: access_point.signal_strength,
                    auth_required: access_point.auth_method != Some(AuthMethod::None),
                })
                .collect()
        });
        Some(found.map_err(Into::into))
    }
}

/// Before SNTP sets it, the clock starts at 1970. Anything earlier than 2026-01-01T00:00:00Z means "not synced".
const CLOCK_SANE_AFTER_SECS: u64 = 1_767_225_600;

/// How often `supervise` looks at the link, so a reconnect gets logged within a second.
const LINK_POLL: Duration = Duration::from_secs(1);

/// While the station is off the AP, a new connect attempt starts this often. An attempt scans for
/// about 2.4 s, then joins or gives up, so attempts don't overlap.
const RETRY_INTERVAL: Duration = Duration::from_secs(5);

pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn unix_secs() -> u64 {
    unix_ms() / 1_000
}

/// True once SNTP has set the wall clock; Shazam requests carry a timestamp.
pub fn clock_synced() -> bool {
    unix_secs() > CLOCK_SANE_AFTER_SECS
}

/// Starts the station driver with no credentials and no connection attempt. `WifiStation::join`
/// supplies credentials, from the stored record or from a setup trial. `provisioned` says
/// whether the stored record exists; it decides what happens to the credentials earlier
/// firmware left in the driver (`driver_credentials`).
pub fn open_station(
    modem: impl WifiModemPeripheral + 'static,
    sysloop: EspSystemEventLoop,
    nvs: EspDefaultNvsPartition,
    provisioned: bool,
) -> Result<WifiStation> {
    #[cfg(feature = "startup-capture-trace")]
    crate::startup_capture_trace::phase(7, 0);
    let driver = EspWifi::new(modem, sysloop.clone(), Some(nvs));
    #[cfg(feature = "startup-capture-trace")]
    crate::startup_capture_trace::phase(8, driver.as_ref().err().map_or(0, |e| e.code()));
    let mut wifi = BlockingWifi::wrap(driver?, sysloop.clone())?;
    let earlier = driver_credentials(provisioned);
    // The driver's default is WIFI_STORAGE_FLASH (esp_wifi.h, esp_wifi_set_storage): it would
    // keep its own copy of every network it is given, trials included. The stored record
    // (wifi_config.rs) is the only place credentials persist.
    // SAFETY: a plain call with an enum value; EspWifi::new initialized the driver.
    esp!(unsafe { sys::esp_wifi_set_storage(sys::wifi_storage_t_WIFI_STORAGE_RAM) })?;
    let network = Network::new();
    let observed_network = network.clone();
    let events = sysloop.subscribe::<WifiEvent, _>(move |event| {
        if matches!(
            event,
            WifiEvent::StaConnected(_) | WifiEvent::StaDisconnected(_) | WifiEvent::StaStopped
        ) {
            let before = observed_network.snapshot();
            let after = observed_network.invalidate();
            log_network_change(before, after);
        }
        if let WifiEvent::StaDisconnected(info) = event {
            DRIVER_DISCONNECT_COUNT.observe();
            // Event Debug includes the SSID: report only the reason and signal strength.
            log::warn!(
                "wifi: station disconnected, reason={} rssi={}dBm",
                info.reason(),
                info.rssi()
            );
        }
    })?;
    wifi.set_configuration(&Configuration::Client(ClientConfiguration::default()))?;
    #[cfg(feature = "startup-capture-trace")]
    crate::startup_capture_trace::phase(9, 0);
    let started = wifi.start();
    #[cfg(feature = "startup-capture-trace")]
    crate::startup_capture_trace::phase(10, started.as_ref().err().map_or(0, |e| e.code()));
    started?;
    // A prior diagnostic bitmap can survive reflashing. Apply b/g/n after driver startup,
    // before the first association, rather than relying on the stored/default policy.
    // SAFETY: the station driver is initialized and started; the bitmap uses IDF constants.
    esp!(unsafe {
        sys::esp_wifi_set_protocol(sys::wifi_interface_t_WIFI_IF_STA, STREAMING_RADIO.protocol)
    })?;
    // Modem sleep, ESP-IDF's default, lets the AP hold the board's incoming frames until its next
    // beacon (every 102.4 ms on Harper's AP), so TCP ACKs wait up to that long. At lwIP's
    // 5,760-byte send buffer the LINE IN stream needs round trips under 20 ms (SDD Ruling R27).
    // The board runs on USB power.
    // SAFETY: a plain call with an enum value; EspWifi::new initialized the driver.
    esp!(unsafe { sys::esp_wifi_set_ps(STREAMING_RADIO.power_save) })?;
    log_radio_policy("started")?;
    Ok(WifiStation {
        wifi,
        network,
        attempted: false,
        scan_started: None,
        earlier,
        _events: events,
    })
}

/// Firmware before runtime provisioning left the driver in WIFI_STORAGE_FLASH, so the driver's
/// own NVS namespace may still hold that build's network name and password. Call this before
/// `esp_wifi_set_storage(WIFI_STORAGE_RAM)`, while the driver still writes to flash ("The
/// configuration will be stored in NVS", esp_wifi.h, esp_wifi_set_config).
///
/// - `provisioned`: the stored record exists, so the driver's copy is replaced with an empty
///   one and nothing is returned. The record is the only place credentials persist.
/// - Not provisioned: the copy is returned and left in place. An update over the air from the
///   earlier firmware has no other way to reach its network. The copy goes on the first boot
///   after its credentials connected and became the stored record; until then a boot that
///   fails can try it again, and the earlier firmware can return to it.
///
/// A failure is not fatal: the board then waits for USB setup.
fn driver_credentials(provisioned: bool) -> Option<Credentials> {
    let mut config = sys::wifi_config_t::default();
    // SAFETY: the driver is initialized. Station mode enables the interface whose configuration
    // is read; config is a writable union of the pinned layout.
    let read =
        esp!(unsafe { sys::esp_wifi_set_mode(sys::wifi_mode_t_WIFI_MODE_STA) }).and_then(|()| {
            esp!(unsafe {
                sys::esp_wifi_get_config(sys::wifi_interface_t_WIFI_IF_STA, &mut config)
            })
        });
    if let Err(e) = read {
        log::warn!("wifi: cannot read the driver's stored configuration: {e}");
        return None;
    }
    // SAFETY: the station interface filled the union's station member.
    let mut station = unsafe { config.sta };
    let found = Credentials::from_driver_fields(&station.ssid, &station.password);
    station.password.fill(0);
    if !provisioned {
        // The probe build stands in for a board whose driver holds nothing usable.
        return found.filter(|_| !cfg!(feature = "wifi-import-probe"));
    }
    if station.ssid[0] != 0 {
        let mut empty = sys::wifi_config_t::default();
        // SAFETY: the station interface is enabled; `empty` is zeroed and lives across the call.
        match esp!(unsafe {
            sys::esp_wifi_set_config(sys::wifi_interface_t_WIFI_IF_STA, &mut empty)
        }) {
            Ok(()) => log::info!("wifi: removed the driver's stored copy of old credentials"),
            Err(e) => log::warn!("wifi: the driver's stored credentials were not removed: {e}"),
        }
    }
    None
}

/// Owns the station once the runtime starts. Its caller polls it about once a second. While the
/// station is off the AP, a poll starts a non-blocking connect attempt every 5 s, so the board
/// rejoins within one attempt of the AP returning. This is the only retry loop for stored
/// credentials that stop working; a scan asked for over USB pauses it.
pub struct LinkSupervisor {
    station: WifiStation,
    up: bool,
    /// Until the first time the link comes up, that event is "connected", not "reconnected".
    ever_up: bool,
    last_attempt: Option<Instant>,
}

impl LinkSupervisor {
    pub fn new(station: WifiStation) -> Self {
        let up = link_up(&station.wifi);
        Self {
            station,
            up,
            ever_up: up,
            last_attempt: None,
        }
    }

    /// For the serial setup service, which runs on the same thread between polls: it scans and
    /// reads the address, and leaves connecting to `poll`.
    pub fn station_mut(&mut self) -> &mut WifiStation {
        &mut self.station
    }

    /// Looks at the link once and never waits on a connect. True while the station holds an address.
    pub fn poll(&mut self) -> bool {
        let wifi = &mut self.station.wifi;
        let snapshot = observe_link(wifi, &self.station.network);
        if snapshot.address.is_some() {
            if !self.up {
                let event = if self.ever_up {
                    "reconnected"
                } else {
                    "connected"
                };
                log_link_up(wifi, event);
                self.up = true;
                self.ever_up = true;
            }
            return true;
        }
        if self.up {
            log::warn!("wifi: disconnected");
            self.up = false;
        }
        // Joined but without an IP means DHCP is still at work: leave the link alone.
        let joined = wifi.is_connected().unwrap_or(false);
        let attempt_due = self
            .last_attempt
            .is_none_or(|at| at.elapsed() >= RETRY_INTERVAL);
        // A connection attempt would abort the scan a USB client asked for.
        if !joined && attempt_due && !self.station.scanning() {
            self.last_attempt = Some(Instant::now());
            self.station.retry();
        }
        false
    }
}

/// Never returns. Keeps the link up for a diagnostic image that runs without the appliance
/// health supervisor; the production firmware polls from `health::supervise`.
pub fn supervise(station: WifiStation) -> ! {
    let mut link = LinkSupervisor::new(station);
    loop {
        std::thread::sleep(LINK_POLL);
        link.poll();
    }
}

/// Capture the generation before querying IDF so a disconnect during the query wins.
fn observe_link(wifi: &BlockingWifi<EspWifi<'static>>, network: &Network) -> Snapshot {
    let expected = network.snapshot();
    let address = if link_up(wifi) {
        wifi.wifi()
            .sta_netif()
            .get_ip_info()
            .ok()
            .map(|info| Ipv4Addr::from(info.ip.octets()))
    } else {
        None
    };
    let observed = network.observe(expected, address);
    log_network_change(expected, observed);
    observed
}

fn log_network_change(before: Snapshot, after: Snapshot) {
    if before != after {
        match after.address {
            Some(address) => log::info!(
                "wifi: network generation={} address={address}",
                after.generation
            ),
            None => log::info!("wifi: network generation={} unavailable", after.generation),
        }
    }
}

/// Joined to the AP and holding an IP address.
fn link_up(wifi: &BlockingWifi<EspWifi<'static>>) -> bool {
    wifi.is_up().unwrap_or(false)
}

fn log_link_up(wifi: &BlockingWifi<EspWifi<'static>>, event: &str) {
    match wifi.wifi().sta_netif().get_ip_info() {
        Ok(info) => log::info!("wifi: {event}, IP {}", info.ip),
        Err(e) => log::info!("wifi: {event} (IP unknown: {e})"),
    }
    if let Err(e) = log_radio_policy(event) {
        log::error!("wifi: {event} radio policy verification failed: {e}");
    }
    let mut ap = sys::wifi_ap_record_t::default();
    // SAFETY: the driver remains owned by wifi; ap is a writable record of the pinned layout.
    match esp!(unsafe { sys::esp_wifi_sta_get_ap_info(&mut ap) }) {
        Ok(()) => log::info!(
            "wifi: {event}, association channel={} rssi={}dBm",
            ap.primary,
            ap.rssi
        ),
        Err(e) => log::warn!("wifi: {event} association readback failed: {e}"),
    }
    let mut phy = 0;
    // SAFETY: the driver is started and phy is writable; disconnect races return an IDF error.
    match esp!(unsafe { sys::esp_wifi_sta_get_negotiated_phymode(&mut phy) }) {
        Ok(()) => log::info!("wifi: {event}, negotiated_phy={phy}"),
        Err(e) => log::warn!("wifi: {event} negotiated PHY readback failed: {e}"),
    }
}

/// Read effective settings independently of the setter results, including after reconnect.
fn log_radio_policy(event: &str) -> Result<()> {
    let mut effective = RadioPolicy {
        protocol: 0,
        power_save: 0,
    };
    // SAFETY: the driver is initialized; both output pointers refer to writable IDF-sized values.
    esp!(unsafe {
        sys::esp_wifi_get_protocol(sys::wifi_interface_t_WIFI_IF_STA, &mut effective.protocol)
    })?;
    esp!(unsafe { sys::esp_wifi_get_ps(&mut effective.power_save) })?;
    log::info!(
        "wifi: {event}, effective protocol=0x{:02x} power_save={}",
        effective.protocol,
        effective.power_save
    );
    STREAMING_RADIO.verify(effective).map_err(|mismatch| {
        anyhow!(
            "expected protocol=0x{:02x} power_save={}, read protocol=0x{:02x} power_save={}",
            mismatch.expected.protocol,
            mismatch.expected.power_save,
            mismatch.effective.protocol,
            mismatch.effective.power_save
        )
    })
}

/// Keep the returned handle alive: dropping it stops SNTP.
pub fn start_sntp() -> Result<EspSntp<'static>> {
    Ok(EspSntp::new_default()?)
}

/// Publishes `<hostname>.local` and an HTTP service on port 80. Keep the handle alive.
pub fn start_mdns(hostname: &str) -> Result<EspMdns> {
    let mut mdns = EspMdns::take()?;
    mdns.set_hostname(hostname)?;
    mdns.set_instance_name("esp-shazam")?;
    mdns.add_service(Some("esp-shazam"), "_http", "_tcp", 80, &[("path", "/")])?;
    Ok(mdns)
}
