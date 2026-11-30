// ABOUTME: Decides whether the appliance is doing its job: the boot record kept across resets, the boot
// ABOUTME: classification that selects safe mode, and the once-a-second supervisor verdict. No device types.

/// This many failed boots in a row select safe mode.
pub const FAILURE_LIMIT: u8 = 3;
/// A boot that has not reached the supervise loop by now restarts with `boot_timeout`.
pub const BOOT_DEADLINE_MS: u64 = 120_000;
/// A terminal encoder, or a stopped encoder thread, gets this long before the restart.
pub const ENCODER_GRACE_MS: u64 = 5_000;
/// This long without an address restarts the board.
pub const NETWORK_GRACE_MS: u64 = 600_000;
/// This long with every subsystem healthy clears the consecutive-failure count.
pub const HEALTHY_CLEAR_MS: u64 = 300_000;
/// Safe mode gives normal operation another try after this long.
pub const SAFE_MODE_RETRY_MS: u64 = 1_800_000;
/// The encoded record's size. It is four words so the device can keep it in four atomics.
pub const RECORD_BYTES: usize = 16;
/// Bound for `POST /api/health` bodies.
pub const MAX_BODY_BYTES: usize = 64;

const MAGIC: u32 = 0x4853_4C31; // "HSL1"
const NO_REASON: u8 = 0;

/// Why the firmware restarted itself. The codes are stored in the boot record: never renumber them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Reason {
    BootFailed = 1,
    BootTimeout = 2,
    CaptureStalled = 3,
    EncoderTerminal = 4,
    NetworkLost = 5,
    SocketCloseFailed = 6,
    PublicationExhausted = 7,
    /// Leaving safe mode, by its timer or by the operator's Resume.
    SafeModeRetry = 8,
    /// A restart that is part of normal operation: an over-the-air update.
    Planned = 9,
}

impl Reason {
    pub const ALL: [Reason; 9] = [
        Reason::BootFailed,
        Reason::BootTimeout,
        Reason::CaptureStalled,
        Reason::EncoderTerminal,
        Reason::NetworkLost,
        Reason::SocketCloseFailed,
        Reason::PublicationExhausted,
        Reason::SafeModeRetry,
        Reason::Planned,
    ];

    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|reason| reason.code() == code)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Reason::BootFailed => "boot_failed",
            Reason::BootTimeout => "boot_timeout",
            Reason::CaptureStalled => "capture_stalled",
            Reason::EncoderTerminal => "encoder_terminal",
            Reason::NetworkLost => "network_lost",
            Reason::SocketCloseFailed => "socket_close_failed",
            Reason::PublicationExhausted => "publication_exhausted",
            Reason::SafeModeRetry => "safe_mode_retry",
            Reason::Planned => "planned",
        }
    }

    /// A failure counts toward safe mode. The two deliberate reasons do not, and neither does
    /// a network outage: the board restarts to clear a stuck driver, but an absent access
    /// point says nothing against this board.
    pub fn is_failure(self) -> bool {
        !matches!(
            self,
            Reason::SafeModeRetry | Reason::Planned | Reason::NetworkLost
        )
    }

    /// A deliberate restart leaves safe mode one failure from returning.
    fn leaves_safe_mode(self) -> bool {
        matches!(self, Reason::SafeModeRetry | Reason::Planned)
    }
}

/// What reset the chip before this boot. The firmware maps `esp_reset_reason()` to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ResetReason {
    Other = 0,
    PowerOn = 1,
    External = 2,
    Software = 3,
    Panic = 4,
    IntWdt = 5,
    TaskWdt = 6,
    OtherWdt = 7,
    Brownout = 8,
    CpuLockup = 9,
}

impl ResetReason {
    pub const ALL: [ResetReason; 10] = [
        ResetReason::Other,
        ResetReason::PowerOn,
        ResetReason::External,
        ResetReason::Software,
        ResetReason::Panic,
        ResetReason::IntWdt,
        ResetReason::TaskWdt,
        ResetReason::OtherWdt,
        ResetReason::Brownout,
        ResetReason::CpuLockup,
    ];

    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|reset| reset.code() == code)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ResetReason::Other => "other",
            ResetReason::PowerOn => "power_on",
            ResetReason::External => "external",
            ResetReason::Software => "software",
            ResetReason::Panic => "panic",
            ResetReason::IntWdt => "int_wdt",
            ResetReason::TaskWdt => "task_wdt",
            ResetReason::OtherWdt => "wdt",
            ResetReason::Brownout => "brownout",
            ResetReason::CpuLockup => "cpu_lockup",
        }
    }

    /// RTC memory holds nothing to trust after these.
    fn starts_fresh(self) -> bool {
        matches!(self, ResetReason::PowerOn | ResetReason::External)
    }

    /// A reset nobody asked for: with no pending reason it counts as a failed boot.
    fn is_fault(self) -> bool {
        matches!(
            self,
            ResetReason::Panic
                | ResetReason::IntWdt
                | ResetReason::TaskWdt
                | ResetReason::OtherWdt
                | ResetReason::Brownout
                | ResetReason::CpuLockup
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    /// Wi-Fi, mDNS and the reduced web server only: the board stays reachable for an update.
    Safe,
    /// No Wi-Fi credentials are stored: the board waits for USB setup and runs nothing else.
    Setup,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Normal => "normal",
            Mode::Safe => "safe",
            Mode::Setup => "setup",
        }
    }
}

/// How this boot starts. `recorded` is what [`classify_boot`] selected. Setup comes first: safe
/// mode needs Wi-Fi, so a board without credentials waits for them whatever its record says.
pub fn boot_mode(recorded: Mode, provisioned: bool) -> Mode {
    if provisioned {
        recorded
    } else {
        Mode::Setup
    }
}

/// What survives a reset that keeps RTC memory. `encode` and `decode` own the byte layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootRecord {
    pub boot_count: u32,
    pub consecutive_failures: u8,
    /// Written just before a deliberate restart; the next boot takes it.
    pub pending: Option<Reason>,
    pub last_failure: Option<Reason>,
    /// The reset that started this boot.
    pub last_reset: ResetReason,
}

impl BootRecord {
    /// The record of a first boot.
    pub fn fresh(reset: ResetReason) -> Self {
        Self {
            boot_count: 1,
            consecutive_failures: 0,
            pending: None,
            last_failure: None,
            last_reset: reset,
        }
    }

    /// Little-endian magic, boot count, the four one-byte fields, then a CRC-32 of those 12 bytes.
    pub fn encode(&self) -> [u8; RECORD_BYTES] {
        let code = |reason: Option<Reason>| reason.map_or(NO_REASON, Reason::code);
        let mut bytes = [0; RECORD_BYTES];
        bytes[..4].copy_from_slice(&MAGIC.to_le_bytes());
        bytes[4..8].copy_from_slice(&self.boot_count.to_le_bytes());
        bytes[8] = self.consecutive_failures;
        bytes[9] = code(self.pending);
        bytes[10] = code(self.last_failure);
        bytes[11] = self.last_reset.code();
        let checksum = crc32fast::hash(&bytes[..12]);
        bytes[12..].copy_from_slice(&checksum.to_le_bytes());
        bytes
    }

    /// `None` for anything `encode` did not write.
    pub fn decode(bytes: &[u8; RECORD_BYTES]) -> Option<Self> {
        let word = |at: usize| {
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        if word(0) != MAGIC || word(12) != crc32fast::hash(&bytes[..12]) {
            return None;
        }
        let reason = |code: u8| match code {
            NO_REASON => Some(None),
            code => Reason::from_code(code).map(Some),
        };
        Some(Self {
            boot_count: word(4),
            consecutive_failures: bytes[8],
            pending: reason(bytes[9])?,
            last_failure: reason(bytes[10])?,
            last_reset: ResetReason::from_code(bytes[11])?,
        })
    }

    pub fn mode(&self) -> Mode {
        if self.consecutive_failures >= FAILURE_LIMIT {
            Mode::Safe
        } else {
            Mode::Normal
        }
    }

    /// Call just before a deliberate restart. A failure is counted here, so the next boot only
    /// has to take the pending reason. A deliberate restart out of safe mode leaves the count one
    /// below the limit: the next boot is normal, and one more failure returns to safe mode.
    pub fn request_restart(&mut self, reason: Reason) {
        self.pending = Some(reason);
        if reason.is_failure() {
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);
            self.last_failure = Some(reason);
        } else if reason.leaves_safe_mode() {
            self.consecutive_failures = self.consecutive_failures.min(FAILURE_LIMIT - 1);
        } else {
            // Recorded for the System page; the count is untouched.
            self.last_failure = Some(reason);
        }
    }
}

/// Reads the bytes kept from the previous boot and decides how this boot runs.
pub fn classify_boot(bytes: &[u8; RECORD_BYTES], reset: ResetReason) -> (BootRecord, Mode) {
    let kept = BootRecord::decode(bytes).filter(|_| !reset.starts_fresh());
    let Some(mut record) = kept else {
        return (BootRecord::fresh(reset), Mode::Normal);
    };
    record.boot_count = record.boot_count.saturating_add(1);
    record.last_reset = reset;
    // A pending reason explains the reset whatever the chip reports: a restart that hung and
    // ended in the watchdog is still the one failure counted when it was requested.
    if record.pending.take().is_none() && reset.is_fault() {
        record.consecutive_failures = record.consecutive_failures.saturating_add(1);
    }
    (record, record.mode())
}

/// Capture as its own ladder reports it. The ladder keeps its timing; the supervisor only
/// honours its reboot request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Capture {
    Ok = 0,
    /// The I2S restart was requested and frames have not advanced yet.
    Restarting = 1,
    RebootRequested = 2,
}

impl Capture {
    pub fn code(self) -> u8 {
        self as u8
    }

    /// An unknown code reads as the worst state, so a corrupt word cannot hide a fault.
    pub fn from_code(code: u8) -> Self {
        match code {
            0 => Capture::Ok,
            1 => Capture::Restarting,
            _ => Capture::RebootRequested,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Capture::Ok => "ok",
            Capture::Restarting => "restarting",
            Capture::RebootRequested => "reboot_requested",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Encoder {
    Healthy = 0,
    /// A reset was requested or is being acknowledged.
    Recovering = 1,
    /// The encoder ladder gave up; only an operator format change clears it.
    Terminal = 2,
    /// The encoder thread has returned.
    Stopped = 3,
}

impl Encoder {
    pub fn code(self) -> u8 {
        self as u8
    }

    /// An unknown code reads as the worst state.
    pub fn from_code(code: u8) -> Self {
        match code {
            0 => Encoder::Healthy,
            1 => Encoder::Recovering,
            2 => Encoder::Terminal,
            _ => Encoder::Stopped,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Encoder::Healthy => "healthy",
            Encoder::Recovering => "recovering",
            Encoder::Terminal => "terminal",
            Encoder::Stopped => "stopped",
        }
    }
}

/// One second's observation of the appliance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inputs {
    pub boot_complete: bool,
    pub capture: Capture,
    pub encoder: Encoder,
    pub network_up: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Feed the watchdog.
    Feed,
    /// Restart for this reason; do not feed.
    Restart(Reason),
}

/// Turns a stream of observations into feed-or-restart. Time is monotonic milliseconds.
pub struct Supervisor {
    mode: Mode,
    started_ms: u64,
    healthy_since_ms: Option<u64>,
    encoder_bad_since_ms: Option<u64>,
    network_down_since_ms: Option<u64>,
}

impl Supervisor {
    pub fn new(mode: Mode, now_ms: u64) -> Self {
        Self {
            mode,
            started_ms: now_ms,
            healthy_since_ms: None,
            encoder_bad_since_ms: None,
            network_down_since_ms: None,
        }
    }

    /// Call once a second. Clears `record.consecutive_failures` after `HEALTHY_CLEAR_MS` of
    /// continuous health; the caller stores the record when it changed.
    pub fn tick(&mut self, now_ms: u64, inputs: Inputs, record: &mut BootRecord) -> Verdict {
        let since_start = now_ms.saturating_sub(self.started_ms);
        if self.mode == Mode::Setup {
            // Waiting for a person is not a fault and not a healthy runtime: no deadline runs,
            // and the failure count is neither raised nor cleared.
            return Verdict::Feed;
        }
        if self.mode == Mode::Safe {
            return if since_start >= SAFE_MODE_RETRY_MS {
                Verdict::Restart(Reason::SafeModeRetry)
            } else {
                Verdict::Feed
            };
        }
        if !inputs.boot_complete {
            self.healthy_since_ms = None;
            return if since_start >= BOOT_DEADLINE_MS {
                Verdict::Restart(Reason::BootTimeout)
            } else {
                Verdict::Feed
            };
        }
        let encoder_bad = matches!(inputs.encoder, Encoder::Terminal | Encoder::Stopped);
        let encoder_for = Self::lasting(&mut self.encoder_bad_since_ms, encoder_bad, now_ms);
        let network_for =
            Self::lasting(&mut self.network_down_since_ms, !inputs.network_up, now_ms);
        let healthy = inputs.capture == Capture::Ok
            && inputs.encoder == Encoder::Healthy
            && inputs.network_up;
        let healthy_for = Self::lasting(&mut self.healthy_since_ms, healthy, now_ms);
        if inputs.capture == Capture::RebootRequested {
            return Verdict::Restart(Reason::CaptureStalled);
        }
        if encoder_for.is_some_and(|ms| ms >= ENCODER_GRACE_MS) {
            return Verdict::Restart(Reason::EncoderTerminal);
        }
        if network_for.is_some_and(|ms| ms >= NETWORK_GRACE_MS) {
            return Verdict::Restart(Reason::NetworkLost);
        }
        if healthy_for.is_some_and(|ms| ms >= HEALTHY_CLEAR_MS) {
            record.consecutive_failures = 0;
        }
        Verdict::Feed
    }

    /// Tracks when `holds` began and returns how long it has held without a break.
    fn lasting(since_ms: &mut Option<u64>, holds: bool, now_ms: u64) -> Option<u64> {
        *since_ms = holds.then(|| since_ms.unwrap_or(now_ms));
        since_ms.map(|since| now_ms.saturating_sub(since))
    }

    /// How long every subsystem has been healthy without a break; zero when one is not.
    pub fn healthy_for_ms(&self, now_ms: u64) -> u64 {
        self.healthy_since_ms
            .map_or(0, |since| now_ms.saturating_sub(since))
    }
}

/// Everything `GET /api/health` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub mode: Mode,
    pub record: BootRecord,
    pub healthy_for_s: u64,
    /// `None` in safe mode and in setup mode, where neither runs.
    pub media: Option<(Capture, Encoder)>,
    pub network_up: bool,
    /// Whether Wi-Fi credentials are stored. Improv Serial's "current state" reports the same fact.
    pub provisioned: bool,
}

/// The `/api/health` body. Every value is a number or a fixed word, so nothing needs escaping.
pub fn status_json(status: &Status) -> String {
    let record = &status.record;
    let last_failure = match record.last_failure {
        Some(reason) => format!("\"{}\"", reason.as_str()),
        None => "null".to_owned(),
    };
    let (capture, encoder) = status.media.map_or(("off", "off"), |(capture, encoder)| {
        (capture.as_str(), encoder.as_str())
    });
    format!(
        "{{\"mode\":\"{}\",\"boot_count\":{},\"consecutive_failures\":{},\"last_reset\":\"{}\",\"last_failure\":{},\"healthy_for_s\":{},\"capture\":\"{}\",\"encoder\":\"{}\",\"network\":\"{}\",\"provisioned\":{}}}",
        status.mode.as_str(),
        record.boot_count,
        record.consecutive_failures,
        record.last_reset.as_str(),
        last_failure,
        status.healthy_for_s,
        capture,
        encoder,
        if status.network_up { "up" } else { "down" },
        status.provisioned,
    )
}

#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// Leave safe mode now.
    Resume {},
}

/// Parses a `POST /api/health` body.
pub fn parse_request(body: &[u8]) -> Option<Request> {
    if body.len() > MAX_BODY_BYTES {
        return None;
    }
    serde_json::from_slice(body).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEALTHY: Inputs = Inputs {
        boot_complete: true,
        capture: Capture::Ok,
        encoder: Encoder::Healthy,
        network_up: true,
    };

    fn record(failures: u8, pending: Option<Reason>) -> BootRecord {
        BootRecord {
            boot_count: 7,
            consecutive_failures: failures,
            pending,
            last_failure: Some(Reason::NetworkLost),
            last_reset: ResetReason::Software,
        }
    }

    #[test]
    fn record_round_trips_every_field() {
        for reason in Reason::ALL {
            for reset in ResetReason::ALL {
                let record = BootRecord {
                    boot_count: 0x0102_0304,
                    consecutive_failures: 2,
                    pending: Some(reason),
                    last_failure: None,
                    last_reset: reset,
                };
                assert_eq!(BootRecord::decode(&record.encode()), Some(record));
                let swapped = BootRecord {
                    pending: None,
                    last_failure: Some(reason),
                    ..record
                };
                assert_eq!(BootRecord::decode(&swapped.encode()), Some(swapped));
            }
        }
    }

    #[test]
    fn record_layout_is_fixed() {
        let bytes = record(2, Some(Reason::Planned)).encode();
        assert_eq!(&bytes[..4], &MAGIC.to_le_bytes());
        assert_eq!(&bytes[4..8], &7u32.to_le_bytes());
        assert_eq!(&bytes[8..12], &[2, 9, 5, 3]);
        assert_eq!(&bytes[12..], &crc32fast::hash(&bytes[..12]).to_le_bytes());
    }

    #[test]
    fn decode_rejects_any_flipped_bit_and_unwritten_memory() {
        let good = record(1, Some(Reason::CaptureStalled)).encode();
        for bit in 0..RECORD_BYTES * 8 {
            let mut bad = good;
            bad[bit / 8] ^= 1 << (bit % 8);
            assert_eq!(BootRecord::decode(&bad), None, "bit {bit}");
        }
        assert_eq!(BootRecord::decode(&[0; RECORD_BYTES]), None);
        assert_eq!(BootRecord::decode(&[0xFF; RECORD_BYTES]), None);
    }

    #[test]
    fn decode_rejects_unknown_codes_under_a_valid_checksum() {
        for (index, value) in [(9, 10), (10, 10), (11, 10)] {
            let mut bytes = record(0, None).encode();
            bytes[index] = value;
            let crc = crc32fast::hash(&bytes[..12]).to_le_bytes();
            bytes[12..].copy_from_slice(&crc);
            assert_eq!(BootRecord::decode(&bytes), None, "byte {index}");
        }
    }

    #[test]
    fn reason_codes_and_names_are_stable() {
        let expected = [
            (1, "boot_failed"),
            (2, "boot_timeout"),
            (3, "capture_stalled"),
            (4, "encoder_terminal"),
            (5, "network_lost"),
            (6, "socket_close_failed"),
            (7, "publication_exhausted"),
            (8, "safe_mode_retry"),
            (9, "planned"),
        ];
        for (reason, (code, name)) in Reason::ALL.into_iter().zip(expected) {
            assert_eq!((reason.code(), reason.as_str()), (code, name));
            assert_eq!(Reason::from_code(code), Some(reason));
        }
        assert_eq!(Reason::from_code(0), None);
        assert_eq!(Reason::from_code(10), None);
        for reset in ResetReason::ALL {
            assert_eq!(ResetReason::from_code(reset.code()), Some(reset));
        }
        assert_eq!(ResetReason::from_code(10), None);
    }

    #[test]
    fn invalid_memory_starts_a_fresh_record() {
        for reset in [ResetReason::Software, ResetReason::TaskWdt] {
            assert_eq!(
                classify_boot(&[0xA5; RECORD_BYTES], reset),
                (BootRecord::fresh(reset), Mode::Normal)
            );
        }
    }

    #[test]
    fn power_on_and_external_reset_start_fresh_even_with_a_valid_record() {
        let kept = record(3, Some(Reason::CaptureStalled)).encode();
        for reset in [ResetReason::PowerOn, ResetReason::External] {
            assert_eq!(
                classify_boot(&kept, reset),
                (BootRecord::fresh(reset), Mode::Normal)
            );
        }
    }

    #[test]
    fn planned_restart_is_not_a_failure() {
        let (next, mode) = classify_boot(
            &record(1, Some(Reason::Planned)).encode(),
            ResetReason::Software,
        );
        assert_eq!(
            next,
            BootRecord {
                boot_count: 8,
                pending: None,
                ..record(1, None)
            }
        );
        assert_eq!(mode, Mode::Normal);
    }

    #[test]
    fn health_restart_was_counted_when_requested() {
        let mut before = record(1, None);
        before.request_restart(Reason::EncoderTerminal);
        assert_eq!(before.consecutive_failures, 2);
        assert_eq!(before.pending, Some(Reason::EncoderTerminal));
        assert_eq!(before.last_failure, Some(Reason::EncoderTerminal));
        // The restart can end in a watchdog reset when esp_restart hangs: still one failure.
        for reset in [ResetReason::Software, ResetReason::TaskWdt] {
            let (next, mode) = classify_boot(&before.encode(), reset);
            assert_eq!(next.consecutive_failures, 2);
            assert_eq!(next.pending, None);
            assert_eq!(next.last_failure, Some(Reason::EncoderTerminal));
            assert_eq!(next.last_reset, reset);
            assert_eq!(next.boot_count, 8);
            assert_eq!(mode, Mode::Normal);
        }
    }

    #[test]
    fn unrequested_fault_resets_are_counted_at_boot() {
        for reset in [
            ResetReason::Panic,
            ResetReason::IntWdt,
            ResetReason::TaskWdt,
            ResetReason::OtherWdt,
            ResetReason::Brownout,
            ResetReason::CpuLockup,
        ] {
            let (next, mode) = classify_boot(&record(1, None).encode(), reset);
            assert_eq!(next.consecutive_failures, 2, "{reset:?}");
            // No firmware reason exists for it; the reset reason tells the story.
            assert_eq!(next.last_failure, Some(Reason::NetworkLost));
            assert_eq!(next.last_reset, reset);
            assert_eq!(mode, Mode::Normal);
        }
    }

    #[test]
    fn other_resets_without_a_pending_reason_are_not_failures() {
        for reset in [ResetReason::Software, ResetReason::Other] {
            let (next, mode) = classify_boot(&record(2, None).encode(), reset);
            assert_eq!(next.consecutive_failures, 2, "{reset:?}");
            assert_eq!(mode, Mode::Normal);
        }
    }

    #[test]
    fn the_third_consecutive_failure_selects_safe_mode() {
        let mut requested = record(2, None);
        requested.request_restart(Reason::CaptureStalled);
        assert_eq!(
            classify_boot(&requested.encode(), ResetReason::Software).1,
            Mode::Safe
        );
        let (next, mode) = classify_boot(&record(2, None).encode(), ResetReason::Panic);
        assert_eq!((next.consecutive_failures, mode), (3, Mode::Safe));
        // Safe mode holds across a reset that is not a failure.
        assert_eq!(
            classify_boot(&record(3, None).encode(), ResetReason::Software).1,
            Mode::Safe
        );
    }

    #[test]
    fn failure_count_saturates() {
        let mut full = record(u8::MAX, None);
        full.request_restart(Reason::BootFailed);
        assert_eq!(full.consecutive_failures, u8::MAX);
        let (next, _) = classify_boot(&record(u8::MAX, None).encode(), ResetReason::Panic);
        assert_eq!(next.consecutive_failures, u8::MAX);
        let (next, _) = classify_boot(
            &BootRecord {
                boot_count: u32::MAX,
                ..record(0, None)
            }
            .encode(),
            ResetReason::Software,
        );
        assert_eq!(next.boot_count, u32::MAX);
    }

    #[test]
    fn a_network_outage_restarts_without_counting_toward_safe_mode() {
        // An AP that is away for an hour is not a fault of this board: three ten-minute
        // restarts must not park a working appliance in safe mode for thirty more minutes.
        let mut kept = record(0, None);
        for _ in 0..5 {
            kept.request_restart(Reason::NetworkLost);
            assert_eq!(kept.last_failure, Some(Reason::NetworkLost));
            let (next, mode) = classify_boot(&kept.encode(), ResetReason::Software);
            assert_eq!(next.consecutive_failures, 0);
            assert_eq!(mode, Mode::Normal);
            kept = next;
        }
        // It does not forgive real failures either.
        let mut failing = record(2, None);
        failing.request_restart(Reason::NetworkLost);
        assert_eq!(failing.consecutive_failures, 2);
    }

    #[test]
    fn deliberate_restarts_leave_safe_mode_one_failure_from_returning() {
        for reason in [Reason::SafeModeRetry, Reason::Planned] {
            let mut safe = record(4, None);
            safe.request_restart(reason);
            assert_eq!(safe.consecutive_failures, FAILURE_LIMIT - 1);
            assert_eq!(safe.last_failure, Some(Reason::NetworkLost));
            let (mut next, mode) = classify_boot(&safe.encode(), ResetReason::Software);
            assert_eq!(mode, Mode::Normal);
            next.request_restart(Reason::CaptureStalled);
            assert_eq!(
                classify_boot(&next.encode(), ResetReason::Software).1,
                Mode::Safe
            );
            // Below the limit a deliberate restart changes no count.
            let mut normal = record(1, None);
            normal.request_restart(reason);
            assert_eq!(normal.consecutive_failures, 1);
        }
    }

    fn run(
        supervisor: &mut Supervisor,
        record: &mut BootRecord,
        from_ms: u64,
        to_ms: u64,
        inputs: Inputs,
    ) {
        for now in (from_ms..=to_ms).step_by(1_000) {
            assert_eq!(
                supervisor.tick(now, inputs, record),
                Verdict::Feed,
                "at {now}"
            );
        }
    }

    #[test]
    fn healthy_appliance_is_fed_and_reports_its_healthy_time() {
        let mut supervisor = Supervisor::new(Mode::Normal, 10_000);
        let mut record = record(0, None);
        run(&mut supervisor, &mut record, 10_000, 70_000, HEALTHY);
        assert_eq!(supervisor.healthy_for_ms(70_000), 60_000);
    }

    #[test]
    fn capture_reboot_request_restarts_at_once() {
        let mut supervisor = Supervisor::new(Mode::Normal, 0);
        let mut record = record(0, None);
        let restarting = Inputs {
            capture: Capture::Restarting,
            ..HEALTHY
        };
        // The capture ladder owns its timing: a restart in progress is fed for as long as it lasts.
        run(&mut supervisor, &mut record, 0, 60_000, restarting);
        assert_eq!(supervisor.healthy_for_ms(60_000), 0);
        let reboot = Inputs {
            capture: Capture::RebootRequested,
            ..HEALTHY
        };
        assert_eq!(
            supervisor.tick(61_000, reboot, &mut record),
            Verdict::Restart(Reason::CaptureStalled)
        );
    }

    #[test]
    fn terminal_or_stopped_encoder_restarts_after_its_grace() {
        for state in [Encoder::Terminal, Encoder::Stopped] {
            let mut supervisor = Supervisor::new(Mode::Normal, 0);
            let mut record = record(0, None);
            let bad = Inputs {
                encoder: state,
                ..HEALTHY
            };
            run(&mut supervisor, &mut record, 0, 2_000, HEALTHY);
            run(&mut supervisor, &mut record, 3_000, 7_000, bad);
            assert_eq!(
                supervisor.tick(8_000, bad, &mut record),
                Verdict::Restart(Reason::EncoderTerminal)
            );
        }
    }

    #[test]
    fn encoder_that_leaves_terminal_rearms_the_grace() {
        let mut supervisor = Supervisor::new(Mode::Normal, 0);
        let mut record = record(0, None);
        let terminal = Inputs {
            encoder: Encoder::Terminal,
            ..HEALTHY
        };
        let recovering = Inputs {
            encoder: Encoder::Recovering,
            ..HEALTHY
        };
        run(&mut supervisor, &mut record, 0, 4_000, terminal);
        // The encoder ladder's own recovery is never a restart reason, however long it takes.
        run(&mut supervisor, &mut record, 5_000, 60_000, recovering);
        assert_eq!(supervisor.healthy_for_ms(60_000), 0);
        run(&mut supervisor, &mut record, 61_000, 65_000, terminal);
        assert_eq!(
            supervisor.tick(66_000, terminal, &mut record),
            Verdict::Restart(Reason::EncoderTerminal)
        );
    }

    #[test]
    fn ten_minutes_without_an_address_restarts() {
        let mut supervisor = Supervisor::new(Mode::Normal, 0);
        let mut record = record(0, None);
        let down = Inputs {
            network_up: false,
            ..HEALTHY
        };
        run(&mut supervisor, &mut record, 0, 599_000, down);
        assert_eq!(
            supervisor.tick(600_000, down, &mut record),
            Verdict::Restart(Reason::NetworkLost)
        );
    }

    #[test]
    fn a_returning_network_rearms_the_outage_clock() {
        let mut supervisor = Supervisor::new(Mode::Normal, 0);
        let mut record = record(0, None);
        let down = Inputs {
            network_up: false,
            ..HEALTHY
        };
        run(&mut supervisor, &mut record, 0, 599_000, down);
        run(&mut supervisor, &mut record, 600_000, 600_000, HEALTHY);
        run(&mut supervisor, &mut record, 601_000, 1_200_000, down);
        assert_eq!(
            supervisor.tick(1_201_000, down, &mut record),
            Verdict::Restart(Reason::NetworkLost)
        );
    }

    #[test]
    fn capture_outranks_encoder_which_outranks_network() {
        let mut supervisor = Supervisor::new(Mode::Normal, 0);
        let mut record = record(0, None);
        let both = Inputs {
            encoder: Encoder::Terminal,
            network_up: false,
            ..HEALTHY
        };
        run(&mut supervisor, &mut record, 0, 599_000, HEALTHY);
        run(&mut supervisor, &mut record, 600_000, 604_000, both);
        assert_eq!(
            supervisor.tick(605_000, both, &mut record),
            Verdict::Restart(Reason::EncoderTerminal)
        );
        let all = Inputs {
            capture: Capture::RebootRequested,
            ..both
        };
        assert_eq!(
            supervisor.tick(606_000, all, &mut record),
            Verdict::Restart(Reason::CaptureStalled)
        );
    }

    #[test]
    fn a_boot_that_never_completes_times_out() {
        let mut supervisor = Supervisor::new(Mode::Normal, 5_000);
        let mut record = record(0, None);
        let booting = Inputs {
            boot_complete: false,
            // Nothing else is judged before the boot completes.
            capture: Capture::RebootRequested,
            encoder: Encoder::Stopped,
            network_up: false,
        };
        run(&mut supervisor, &mut record, 5_000, 124_000, booting);
        assert_eq!(supervisor.healthy_for_ms(124_000), 0);
        assert_eq!(
            supervisor.tick(125_000, booting, &mut record),
            Verdict::Restart(Reason::BootTimeout)
        );
    }

    #[test]
    fn five_continuous_healthy_minutes_clear_the_failure_count() {
        let mut supervisor = Supervisor::new(Mode::Normal, 0);
        let mut record = record(2, None);
        run(&mut supervisor, &mut record, 0, 299_000, HEALTHY);
        assert_eq!(record.consecutive_failures, 2);
        run(&mut supervisor, &mut record, 300_000, 300_000, HEALTHY);
        assert_eq!(record.consecutive_failures, 0);
        // The story of the last failure stays for the System page.
        assert_eq!(record.last_failure, Some(Reason::NetworkLost));
    }

    #[test]
    fn any_unhealthy_second_restarts_the_healthy_clock() {
        let blips = [
            Inputs {
                capture: Capture::Restarting,
                ..HEALTHY
            },
            Inputs {
                encoder: Encoder::Recovering,
                ..HEALTHY
            },
            Inputs {
                network_up: false,
                ..HEALTHY
            },
        ];
        for blip in blips {
            let mut supervisor = Supervisor::new(Mode::Normal, 0);
            let mut record = record(2, None);
            run(&mut supervisor, &mut record, 0, 299_000, HEALTHY);
            run(&mut supervisor, &mut record, 300_000, 300_000, blip);
            assert_eq!(supervisor.healthy_for_ms(300_000), 0);
            run(&mut supervisor, &mut record, 301_000, 600_000, HEALTHY);
            assert_eq!(record.consecutive_failures, 2);
            run(&mut supervisor, &mut record, 601_000, 601_000, HEALTHY);
            assert_eq!(record.consecutive_failures, 0);
        }
    }

    #[test]
    fn safe_mode_feeds_for_thirty_minutes_then_retries_normal_operation() {
        let mut supervisor = Supervisor::new(Mode::Safe, 1_000);
        let mut record = record(3, None);
        let nothing_runs = Inputs {
            boot_complete: true,
            capture: Capture::RebootRequested,
            encoder: Encoder::Stopped,
            network_up: false,
        };
        run(&mut supervisor, &mut record, 1_000, 1_800_000, nothing_runs);
        // Safe mode is never "healthy": the count stays until normal operation proves itself.
        assert_eq!(record.consecutive_failures, 3);
        assert_eq!(supervisor.healthy_for_ms(1_800_000), 0);
        assert_eq!(
            supervisor.tick(1_801_000, nothing_runs, &mut record),
            Verdict::Restart(Reason::SafeModeRetry)
        );
        record.request_restart(Reason::SafeModeRetry);
        let (mut next, mode) = classify_boot(&record.encode(), ResetReason::Software);
        assert_eq!(
            (next.consecutive_failures, mode),
            (FAILURE_LIMIT - 1, Mode::Normal)
        );
        next.request_restart(Reason::EncoderTerminal);
        assert_eq!(
            classify_boot(&next.encode(), ResetReason::Software).1,
            Mode::Safe
        );
    }

    #[test]
    fn status_json_has_the_documented_shape() {
        let status = Status {
            mode: Mode::Normal,
            record: BootRecord {
                boot_count: 7,
                consecutive_failures: 0,
                pending: None,
                last_failure: Some(Reason::EncoderTerminal),
                last_reset: ResetReason::Software,
            },
            healthy_for_s: 412,
            media: Some((Capture::Ok, Encoder::Healthy)),
            network_up: true,
            provisioned: true,
        };
        assert_eq!(
            status_json(&status),
            concat!(
                r#"{"mode":"normal","boot_count":7,"consecutive_failures":0,"#,
                r#""last_reset":"software","last_failure":"encoder_terminal","#,
                r#""healthy_for_s":412,"capture":"ok","encoder":"healthy","network":"up","#,
                r#""provisioned":true}"#
            )
        );
        let value: serde_json::Value = serde_json::from_str(&status_json(&status)).unwrap();
        assert_eq!(value["boot_count"], 7);
    }

    #[test]
    fn status_json_in_safe_mode_reports_media_off_and_no_failure_as_null() {
        let status = Status {
            mode: Mode::Safe,
            record: BootRecord {
                consecutive_failures: 3,
                last_reset: ResetReason::TaskWdt,
                ..BootRecord::fresh(ResetReason::TaskWdt)
            },
            healthy_for_s: 0,
            media: None,
            network_up: false,
            provisioned: true,
        };
        assert_eq!(
            status_json(&status),
            concat!(
                r#"{"mode":"safe","boot_count":1,"consecutive_failures":3,"#,
                r#""last_reset":"task_wdt","last_failure":null,"#,
                r#""healthy_for_s":0,"capture":"off","encoder":"off","network":"down","#,
                r#""provisioned":true}"#
            )
        );
    }

    #[test]
    fn status_json_in_setup_mode_reports_an_unprovisioned_board() {
        let status = Status {
            mode: Mode::Setup,
            record: BootRecord::fresh(ResetReason::PowerOn),
            healthy_for_s: 0,
            media: None,
            network_up: false,
            provisioned: false,
        };
        assert_eq!(
            status_json(&status),
            concat!(
                r#"{"mode":"setup","boot_count":1,"consecutive_failures":0,"#,
                r#""last_reset":"power_on","last_failure":null,"#,
                r#""healthy_for_s":0,"capture":"off","encoder":"off","network":"down","#,
                r#""provisioned":false}"#
            )
        );
    }

    #[test]
    fn a_board_without_credentials_boots_into_setup_whatever_the_record_says() {
        for recorded in [Mode::Normal, Mode::Safe] {
            assert_eq!(boot_mode(recorded, false), Mode::Setup);
            assert_eq!(boot_mode(recorded, true), recorded);
        }
        // Three failed boots select safe mode, and still the unprovisioned board waits for setup.
        let (_, recorded) =
            classify_boot(&record(FAILURE_LIMIT, None).encode(), ResetReason::Panic);
        assert_eq!(recorded, Mode::Safe);
        assert_eq!(boot_mode(recorded, false), Mode::Setup);
    }

    #[test]
    fn waiting_for_setup_is_healthy_for_as_long_as_it_takes() {
        let mut supervisor = Supervisor::new(Mode::Setup, 0);
        let mut record = record(2, None);
        let kept = record;
        // No capture, no encoder, no network and an unfinished boot, for a week.
        let waiting = Inputs {
            boot_complete: false,
            capture: Capture::RebootRequested,
            encoder: Encoder::Stopped,
            network_up: false,
        };
        for now in [
            0,
            BOOT_DEADLINE_MS,
            NETWORK_GRACE_MS,
            SAFE_MODE_RETRY_MS,
            7 * 24 * 3_600_000,
        ] {
            assert_eq!(supervisor.tick(now, waiting, &mut record), Verdict::Feed);
            // A trial's network does not make the wait a healthy runtime.
            let trial = Inputs {
                network_up: true,
                ..waiting
            };
            assert_eq!(supervisor.tick(now, trial, &mut record), Verdict::Feed);
            assert_eq!(supervisor.healthy_for_ms(now), 0);
        }
        // Nothing is counted or cleared: the record is what the boot left.
        assert_eq!(record, kept);
    }

    #[test]
    fn subsystem_words_cover_every_state_and_unknown_codes_read_as_the_worst() {
        for (state, word) in [
            (Capture::Ok, "ok"),
            (Capture::Restarting, "restarting"),
            (Capture::RebootRequested, "reboot_requested"),
        ] {
            assert_eq!(state.as_str(), word);
            assert_eq!(Capture::from_code(state.code()), state);
        }
        assert_eq!(Capture::from_code(200), Capture::RebootRequested);
        for (state, word) in [
            (Encoder::Healthy, "healthy"),
            (Encoder::Recovering, "recovering"),
            (Encoder::Terminal, "terminal"),
            (Encoder::Stopped, "stopped"),
        ] {
            assert_eq!(state.as_str(), word);
            assert_eq!(Encoder::from_code(state.code()), state);
        }
        assert_eq!(Encoder::from_code(200), Encoder::Stopped);
    }

    #[test]
    fn only_a_bare_resume_is_a_request() {
        assert_eq!(
            parse_request(br#"{"action":"resume"}"#),
            Some(Request::Resume {})
        );
        for body in [
            &br#"{"action":"restart"}"#[..],
            br#"{"action":"resume","mode":"normal"}"#,
            br#"{}"#,
            br#"resume"#,
            b"",
        ] {
            assert_eq!(parse_request(body), None);
        }
        let mut long = br#"{"action":"resume"}"#.to_vec();
        long.resize(MAX_BODY_BYTES + 1, b' ');
        assert_eq!(parse_request(&long), None);
    }
}
