// ABOUTME: Prints golden vectors from the Sendspin reference time filter for core/tests/sendspin_time_filter.rs.
// ABOUTME: Build against https://github.com/Sendspin/time-filter (cpp/, commit 531e270); see time_filter_reference.txt's first line.

// Each line: measurement max_error time_added, then after the update: get_error,
// get_covariance, compute_server_time(time_added + 250000), compute_client_time of that.
// The inputs come from a 64-bit linear congruential generator, so the Rust test regenerates
// them and only the outputs are stored.
#include <cinttypes>
#include <cstdint>
#include <cstdio>

#include "sendspin_time_filter.h"

static uint64_t state = 0x5eed5eed5eed5eedULL;
static uint64_t next() {
    state = state * 6364136223846793005ULL + 1442695040888963407ULL;
    return state >> 33;
}

int main() {
    SendspinTimeFilter filter;
    int64_t now = 1000000;
    // A server clock 12.345678 s ahead and 40 ppm fast, read through 0.2 to 6 ms of jitter.
    for (int i = 0; i < 400; ++i) {
        now += 100000 + static_cast<int64_t>(next() % 7900000);
        int64_t max_error = static_cast<int64_t>(next() % 6000) - 200;  // some are <= 0
        int64_t noise = max_error > 0 ? static_cast<int64_t>(next() % (2 * max_error + 1)) - max_error : 0;
        int64_t measurement = 12345678 + now / 25000 + noise;
        if (i == 250) measurement += 500000;  // a step, for the adaptive forgetting branch
        int64_t time_added = (i % 37 == 36) ? now - 20000000 : now;  // some arrive out of order
        filter.update(measurement, max_error, time_added);
        int64_t server = filter.compute_server_time(now + 250000);
        printf("%" PRId64 " %" PRId64 " %" PRId64 " %" PRId64 "\n", filter.get_error(),
               filter.get_covariance(), server, filter.compute_client_time(server));
    }
    return 0;
}
