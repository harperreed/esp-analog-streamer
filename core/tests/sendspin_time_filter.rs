// ABOUTME: Pins the Sendspin time filter to the C++ reference's outputs and the burst schedule to messaging.md's rules.
// ABOUTME: The golden file comes from fixtures/sendspin/time_filter_reference.cpp; this test regenerates the same inputs.

use esp_shazam_core::sendspin::time_filter::{
    measure, Clock, TimeFilter, BURST_MESSAGES, MAX_BURST_INTERVAL_US, REPLY_TIMEOUT_US,
};
use proptest::prelude::*;

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

#[test]
fn every_update_and_conversion_matches_the_reference_implementation() {
    let golden = include_str!("fixtures/sendspin/time_filter_reference.txt");
    let mut lines = golden.lines().skip(1);
    let mut random = Lcg(0x5eed5eed5eed5eed);
    let mut filter = TimeFilter::new();
    let mut now = 1_000_000i64;
    for i in 0..400 {
        now += 100_000 + (random.next() % 7_900_000) as i64;
        let max_error = (random.next() % 6000) as i64 - 200;
        let noise = if max_error > 0 {
            (random.next() % (2 * max_error as u64 + 1)) as i64 - max_error
        } else {
            0
        };
        let mut measurement = 12_345_678 + now / 25_000 + noise;
        if i == 250 {
            measurement += 500_000;
        }
        let time_added = if i % 37 == 36 { now - 20_000_000 } else { now };
        filter.update(measurement, max_error, time_added);
        let server = filter.server_time(now + 250_000);
        let line = format!(
            "{} {} {} {}",
            filter.error_us(),
            filter.covariance(),
            server,
            filter.client_time(server)
        );
        assert_eq!(line, lines.next().unwrap(), "update {i}");
    }
    assert_eq!(lines.next(), None);
    assert!(filter.count() >= 100);
}

#[test]
fn a_new_filter_follows_messaging_mds_first_two_steps() {
    let mut filter = TimeFilter::new();
    assert_eq!(filter.count(), 0);
    // Step 1: "If time_added <= last_update or max_error <= 0, discard the measurement."
    filter.update(500, 0, 10);
    filter.update(500, -3, 10);
    filter.update(500, 40, 0);
    assert_eq!(filter.count(), 0);
    // Step 3: offset = measurement, P_oo = (0.5 * max_error)^2.
    filter.update(1_000, 40, 1_000_000);
    assert_eq!(
        (filter.count(), filter.covariance(), filter.error_us()),
        (1, 400, 20)
    );
    assert_eq!(filter.server_time(5_000_000), 5_001_000);
    assert_eq!(filter.client_time(5_001_000), 5_000_000);
    // Step 4: drift = (measurement - offset) / dt, but it is not applied until it is significant.
    filter.update(1_100, 40, 2_000_000);
    assert_eq!(filter.count(), 2);
    assert_eq!(filter.server_time(2_000_000), 2_001_100);
    // A stale measurement changes nothing.
    filter.update(9_999, 40, 2_000_000);
    assert_eq!(filter.server_time(2_000_000), 2_001_100);
}

#[test]
fn a_measurement_is_messaging_mds_integer_formula_truncating_toward_zero() {
    // measurement = ((T2 - T1) + (T3 - T4)) / 2; max_error = ((T4 - T1) - (T3 - T2)) / 2.
    assert_eq!(measure(100, 1_150, 1_160, 131), Some((1_039, 10)));
    assert_eq!(measure(100, 90, 91, 103), Some((-11, 1)));
    // -11 / 2 is -5, not -6.
    assert_eq!(measure(0, -5, -5, 1), Some((-5, 0)));
    assert_eq!(measure(i64::MIN, i64::MAX, 0, 0), None);
    assert_eq!(measure(0, 0, i64::MAX, i64::MIN), None);
}

#[test]
fn a_burst_is_eight_messages_one_at_a_time_and_feeds_the_lowest_positive_max_error() {
    let mut clock = Clock::new();
    assert!(!clock.synced());
    let mut now = 5_000_000u64;
    let mut t1 = clock.poll(now).expect("the first burst starts at once");
    assert_eq!(t1, now as i64);
    let round_trips = [900u64, 400, 0, 700, 250, 1_200, 300, 800];
    for (index, round_trip) in round_trips.iter().enumerate() {
        // "sending each message after the reply to the previous one arrives"
        assert_eq!(clock.poll(now + 10), None);
        // A reply to some other request is not this burst's.
        assert_eq!(clock.reply(now + 20, t1 - 1, 0, 0), None);
        now += round_trip;
        // The server is 1 s ahead and answers instantly, halfway through the round trip.
        let server = t1 + 1_000_000 + (*round_trip as i64) / 2;
        let next = clock.reply(now, t1, server, server);
        if index + 1 < round_trips.len() {
            t1 = next.expect("the burst continues");
            assert_eq!(
                t1, now as i64,
                "the next request is stamped when the reply arrived"
            );
        } else {
            assert_eq!(next, None);
        }
    }
    const { assert!(BURST_MESSAGES >= 8) };
    assert!(clock.synced());
    // The 250 µs round trip won: max_error 125. The 0 µs one has max_error 0 and is not used.
    // Standard deviation 0.5 * 125 = 62.5, rounded half away from zero.
    assert_eq!(clock.filter().error_us(), 63);
    assert_eq!(clock.server_time(7_000_000), 8_000_000);
    // "consecutive bursts MUST start no more than 10 seconds apart"
    assert_eq!(clock.poll(5_000_000 + 1), None);
    assert!(clock.poll(5_000_000 + MAX_BURST_INTERVAL_US).is_some());
    const { assert!(MAX_BURST_INTERVAL_US <= 10_000_000) };
}

#[test]
fn a_missing_reply_times_out_and_the_burst_still_ends() {
    let mut clock = Clock::new();
    let mut now = 1_000u64;
    let mut sent = 0;
    assert!(clock.poll(now).is_some());
    sent += 1;
    for _ in 0..40 {
        now += REPLY_TIMEOUT_US;
        if clock.poll(now - 1).is_some() || clock.poll(now).is_some() {
            sent += 1;
        }
        if sent == 8 {
            break;
        }
    }
    assert_eq!(sent, 8);
    // No reply at all: the filter learned nothing and the next burst comes on schedule.
    now += REPLY_TIMEOUT_US;
    assert_eq!(clock.poll(now), None);
    assert!(!clock.synced());
    assert!(clock
        .poll(1_000 + MAX_BURST_INTERVAL_US.max(now - 1_000 + 1))
        .is_some());
}

proptest! {
    #[test]
    fn conversions_invert_each_other_within_a_microsecond(
        offset in -1_000_000_000_000i64..1_000_000_000_000,
        drift_ppm in -200i64..200,
        t in 0i64..1_000_000_000_000,
    ) {
        let mut filter = TimeFilter::new();
        let mut now = 1_000_000i64;
        for _ in 0..120 {
            now += 1_000_000;
            filter.update(offset + now * drift_ppm / 1_000_000, 50, now);
        }
        let server = filter.server_time(t);
        prop_assert!((filter.client_time(server) - t).abs() <= 1);
    }

    #[test]
    fn arbitrary_measurements_never_panic(updates in prop::collection::vec((any::<i64>(), any::<i64>(), any::<i64>()), 0..50), t in any::<i64>()) {
        let mut filter = TimeFilter::new();
        for (measurement, max_error, time_added) in updates {
            filter.update(measurement, max_error, time_added);
        }
        let _ = (filter.server_time(t), filter.client_time(t), filter.error_us(), filter.covariance());
    }

    #[test]
    fn arbitrary_replies_never_panic(replies in prop::collection::vec((any::<u64>(), any::<i64>(), any::<i64>(), any::<i64>()), 0..50)) {
        let mut clock = Clock::new();
        for (now, t1, t2, t3) in replies {
            let _ = clock.poll(now);
            let _ = clock.reply(now, t1, t2, t3);
        }
    }
}
