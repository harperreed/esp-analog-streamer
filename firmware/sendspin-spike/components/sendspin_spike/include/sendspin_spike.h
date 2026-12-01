// ABOUTME: Throwaway spike: C ABI over sendspin-cpp's source role for the Rust firmware.
// ABOUTME: Covers start, the main-loop drain, PCM writes and the line-in signal report.
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// codec: 0 = PCM, 1 = FLAC. Returns false when the client refuses to start.
bool sendspin_spike_start(const char *name, int codec);
// Drains the library's inbox; call from one thread, about every 10 ms.
void sendspin_spike_loop(void);
bool sendspin_spike_is_streaming(void);
// 48 kHz stereo 16-bit little-endian PCM; capture_time_us on the esp_timer clock, or 0.
bool sendspin_spike_write_pcm(const uint8_t *data, size_t len, int64_t capture_time_us);
void sendspin_spike_set_signal(bool present);

#ifdef __cplusplus
}
#endif
