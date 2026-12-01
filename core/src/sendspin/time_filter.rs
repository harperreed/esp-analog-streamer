// ABOUTME: Sendspin's clock synchronization: the two-state Kalman filter of messaging.md and the burst schedule that feeds it.
// ABOUTME: Maps a local capture time to the server's clock; checked against the C++ reference implementation's outputs.

//! messaging.md, "Clock Synchronization" and "Time filter". The arithmetic follows the C++
//! reference (<https://github.com/Sendspin/time-filter>, commit 531e270) operation for
//! operation, so the results are bit-identical: where the document writes `K_o = P_oo_p / S`
//! the reference multiplies by `1 / S`, and so does this.

/// messaging.md, "Time filter parameters".
const DRIFT_PROCESS_VARIANCE: f64 = 1e-11 * 1e-11;
const PROCESS_VARIANCE: f64 = 0.0;
const FORGET_VARIANCE_FACTOR: f64 = 2.0 * 2.0;
const ADAPTIVE_CUTOFF: f64 = 3.0;
const MIN_SAMPLES: u32 = 100;
const DRIFT_SIGNIFICANCE_SQUARED: f64 = 2.0 * 2.0;
const MAX_ERROR_SCALE: f64 = 0.5;

/// `offset` is the server clock minus this clock, in microseconds; `drift` is its rate of change.
#[derive(Debug, Clone)]
pub struct TimeFilter {
    offset: f64,
    drift: f64,
    offset_covariance: f64,
    offset_drift_covariance: f64,
    drift_covariance: f64,
    last_update: i64,
    count: u32,
    use_drift: bool,
}

impl Default for TimeFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl TimeFilter {
    /// "A new filter starts with P_oo at infinity, use_drift false, and every other value at 0."
    pub fn new() -> Self {
        Self {
            offset: 0.0,
            drift: 0.0,
            offset_covariance: f64::INFINITY,
            offset_drift_covariance: 0.0,
            drift_covariance: 0.0,
            last_update: 0,
            count: 0,
            use_drift: false,
        }
    }

    /// How many measurements shaped the estimate, up to `min_samples`.
    pub fn count(&self) -> u32 {
        self.count
    }

    /// messaging.md, "Time filter update", steps 1 to 8.
    pub fn update(&mut self, measurement: i64, max_error: i64, time_added: i64) {
        if time_added <= self.last_update || max_error <= 0 {
            return;
        }
        let dt = time_added.wrapping_sub(self.last_update) as f64;
        let dt_squared = dt * dt;
        self.last_update = time_added;
        let std_dev = max_error as f64 * MAX_ERROR_SCALE;
        let measurement_variance = std_dev * std_dev;
        let measurement = measurement as f64;
        if self.count == 0 {
            self.count = 1;
            self.offset = measurement;
            self.offset_covariance = measurement_variance;
            self.drift = 0.0;
            return;
        }
        if self.count == 1 {
            self.count = 2;
            self.drift = (measurement - self.offset) / dt;
            self.offset = measurement;
            self.drift_covariance = (self.offset_covariance + measurement_variance) / dt_squared;
            self.offset_covariance = measurement_variance;
            return;
        }
        // Predict.
        let offset = self.offset + self.drift * dt;
        let mut drift_covariance = self.drift_covariance + dt * DRIFT_PROCESS_VARIANCE;
        let mut offset_drift_covariance = self.offset_drift_covariance + self.drift_covariance * dt;
        let mut offset_covariance = self.offset_covariance
            + 2.0 * self.offset_drift_covariance * dt
            + self.drift_covariance * dt_squared
            + dt * PROCESS_VARIANCE;
        // Residual, and adaptive forgetting once enough samples are in.
        let residual = measurement - offset;
        if self.count < MIN_SAMPLES {
            self.count += 1;
        } else if residual.abs() > max_error as f64 * ADAPTIVE_CUTOFF {
            drift_covariance *= FORGET_VARIANCE_FACTOR;
            offset_drift_covariance *= FORGET_VARIANCE_FACTOR;
            offset_covariance *= FORGET_VARIANCE_FACTOR;
        }
        // Correct.
        let uncertainty = 1.0 / (offset_covariance + measurement_variance);
        let offset_gain = offset_covariance * uncertainty;
        let drift_gain = offset_drift_covariance * uncertainty;
        self.offset = offset + offset_gain * residual;
        self.drift += drift_gain * residual;
        self.drift_covariance = drift_covariance - drift_gain * offset_drift_covariance;
        self.offset_drift_covariance = offset_drift_covariance - drift_gain * offset_covariance;
        self.offset_covariance = offset_covariance - offset_gain * offset_covariance;
        self.use_drift =
            self.drift * self.drift > DRIFT_SIGNIFICANCE_SQUARED * self.drift_covariance;
    }

    fn effective_drift(&self) -> f64 {
        if self.use_drift {
            self.drift
        } else {
            0.0
        }
    }

    /// `compute_server_time`: the server's clock at this clock's `client_time`.
    pub fn server_time(&self, client_time: i64) -> i64 {
        let dt = client_time.wrapping_sub(self.last_update) as f64;
        let offset = (self.offset + self.effective_drift() * dt).round() as i64;
        client_time.saturating_add(offset)
    }

    /// `compute_client_time`: this clock at the server's `server_time`.
    pub fn client_time(&self, server_time: i64) -> i64 {
        let drift = self.effective_drift();
        ((server_time as f64 - self.offset + drift * self.last_update as f64) / (1.0 + drift))
            .round() as i64
    }

    /// The standard deviation of the offset estimate, in microseconds.
    pub fn error_us(&self) -> i64 {
        self.offset_covariance.sqrt().round() as i64
    }

    /// The variance of the offset estimate, in microseconds squared.
    pub fn covariance(&self) -> i64 {
        self.offset_covariance.round() as i64
    }
}

/// One exchange's `(measurement, max_error)` from its four timestamps (messaging.md, "Time
/// filter"): integer arithmetic, dividing by two toward zero. `None` when a server's timestamps
/// would overflow.
pub fn measure(t1: i64, t2: i64, t3: i64, t4: i64) -> Option<(i64, i64)> {
    let measurement = t2.checked_sub(t1)?.checked_add(t3.checked_sub(t4)?)? / 2;
    let max_error = t4.checked_sub(t1)?.checked_sub(t3.checked_sub(t2)?)? / 2;
    Some((measurement, max_error))
}

/// messaging.md: "Each burst MUST contain at least 8 messages".
pub const BURST_MESSAGES: u8 = 8;
/// "When a reply does not arrive within a timeout the client chooses, the client MAY send the
/// next message without it."
pub const REPLY_TIMEOUT_US: u64 = 1_000_000;
/// "consecutive bursts MUST start no more than 10 seconds apart": 8 s leaves room for a late tick.
pub const MAX_BURST_INTERVAL_US: u64 = 8_000_000;
/// The first bursts come faster, so the drift estimate settles before audio starts.
const EARLY_BURST_INTERVAL_US: u64 = 2_000_000;
const EARLY_BURSTS: u32 = 4;

/// The filter and the schedule of `client/time` bursts that feeds it.
#[derive(Debug, Clone, Default)]
pub struct Clock {
    filter: TimeFilter,
    /// Messages this burst still has to send or hear back from.
    remaining: u8,
    /// The request in flight: its `client_transmitted` and when it went out.
    outstanding: Option<(i64, u64)>,
    /// The burst's measurement with the lowest `max_error` above 0, and its receive time.
    best: Option<(i64, i64, i64)>,
    next_burst_us: u64,
    bursts: u32,
}

impl Clock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn filter(&self) -> &TimeFilter {
        &self.filter
    }

    /// messaging.md: a client "MUST NOT send its initial client/state until its time filter's
    /// count is at least 1".
    pub fn synced(&self) -> bool {
        self.filter.count() >= 1
    }

    /// The server's clock at local time `local_us` (roles/source/v1.md: "apply both offset and
    /// drift, not offset alone").
    pub fn server_time(&self, local_us: u64) -> i64 {
        self.filter.server_time(local_us as i64)
    }

    /// Call often. `Some` is the `client_transmitted` of a `client/time` to send now.
    pub fn poll(&mut self, now_us: u64) -> Option<i64> {
        if let Some((_, sent_us)) = self.outstanding {
            if now_us.saturating_sub(sent_us) < REPLY_TIMEOUT_US {
                return None;
            }
            self.outstanding = None;
            return self.advance(now_us);
        }
        if now_us < self.next_burst_us {
            return None;
        }
        self.remaining = BURST_MESSAGES;
        self.best = None;
        let interval = if self.bursts < EARLY_BURSTS {
            EARLY_BURST_INTERVAL_US
        } else {
            MAX_BURST_INTERVAL_US
        };
        self.bursts = self.bursts.saturating_add(1);
        self.next_burst_us = now_us.saturating_add(interval);
        Some(self.send(now_us))
    }

    /// A `server/time` that arrived at `now_us`. `Some` is the next request of the burst.
    pub fn reply(
        &mut self,
        now_us: u64,
        client_transmitted: i64,
        server_received: i64,
        server_transmitted: i64,
    ) -> Option<i64> {
        match self.outstanding {
            Some((sent, _)) if sent == client_transmitted => {}
            _ => return None,
        }
        self.outstanding = None;
        let t4 = now_us as i64;
        if let Some((measurement, max_error)) =
            measure(client_transmitted, server_received, server_transmitted, t4)
        {
            // "MUST feed the filter only the burst's measurement with the lowest max_error above 0".
            if max_error > 0 && self.best.is_none_or(|(_, best, _)| max_error < best) {
                self.best = Some((measurement, max_error, t4));
            }
        }
        self.advance(now_us)
    }

    fn send(&mut self, now_us: u64) -> i64 {
        let transmitted = now_us as i64;
        self.outstanding = Some((transmitted, now_us));
        transmitted
    }

    fn advance(&mut self, now_us: u64) -> Option<i64> {
        self.remaining = self.remaining.saturating_sub(1);
        if self.remaining > 0 {
            return Some(self.send(now_us));
        }
        if let Some((measurement, max_error, time_added)) = self.best.take() {
            self.filter.update(measurement, max_error, time_added);
        }
        None
    }
}
