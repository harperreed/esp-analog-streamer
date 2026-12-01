// ABOUTME: Checks the per-lookup internal RAM report: which heap windows count, and what the first report says.
// ABOUTME: Runs the firmware's accounting with plain numbers in place of heap readings.

#[allow(dead_code)]
#[path = "../../firmware/src/lookup_memory.rs"]
mod lookup_memory;

use lookup_memory::{LookupMemory, Report};

#[test]
fn nothing_is_reported_before_the_first_lookup_finishes() {
    let memory = LookupMemory::new();
    assert_eq!(memory.report(), None);
    memory.begin();
    memory.window_closed(9_000);
    assert_eq!(memory.report(), None);
}

#[test]
fn a_lookup_reports_the_lowest_window_that_overlaps_it() {
    let memory = LookupMemory::new();
    // A window that closed before the lookup began says nothing about it.
    memory.window_closed(100);
    memory.begin();
    memory.window_closed(30_000);
    memory.window_closed(4_500);
    memory.finish(12_000, 20_480);
    assert_eq!(
        memory.report(),
        Some(Report {
            lookups: 1,
            internal_low_bytes: 4_500,
            internal_largest_bytes: 20_480,
        })
    );
}

#[test]
fn the_window_still_open_at_the_end_counts() {
    let memory = LookupMemory::new();
    memory.begin();
    memory.window_closed(30_000);
    memory.finish(2_643, 8_704);
    assert_eq!(
        memory.report(),
        Some(Report {
            lookups: 1,
            internal_low_bytes: 2_643,
            internal_largest_bytes: 8_704,
        })
    );
}

#[test]
fn each_lookup_replaces_the_last_and_ignores_windows_between_lookups() {
    let memory = LookupMemory::new();
    memory.begin();
    memory.window_closed(23);
    memory.finish(40_000, 3_840);
    memory.window_closed(1);
    memory.begin();
    memory.finish(41_000, 28_672);
    assert_eq!(
        memory.report(),
        Some(Report {
            lookups: 2,
            internal_low_bytes: 41_000,
            internal_largest_bytes: 28_672,
        })
    );
}

#[test]
fn readings_beyond_u32_saturate() {
    let memory = LookupMemory::new();
    memory.begin();
    memory.finish(usize::MAX, usize::MAX);
    let report = memory.report().unwrap();
    assert_eq!(
        (report.internal_low_bytes, report.internal_largest_bytes),
        (u32::MAX, u32::MAX)
    );
}

#[test]
fn a_report_being_written_reads_as_unavailable_not_as_stale() {
    let memory = LookupMemory::new();
    memory.begin();
    memory.finish(1, 1);
    memory.while_writing(|| assert_eq!(memory.report(), None));
    assert!(memory.report().is_some());
}
