// ABOUTME: Throwaway spike: builds a source-only sendspin-cpp client behind a C ABI.
// ABOUTME: No persistence provider, so the identity is regenerated at every boot.
#include "sendspin_spike.h"

#include "sendspin/client.h"
#include "sendspin/source_role.h"

#include <memory>
#include <utility>

using namespace sendspin;

namespace {

struct AlwaysReady : SendspinNetworkProvider {
    bool is_network_ready() override { return true; }
};

AlwaysReady network;
std::unique_ptr<SendspinClient> client;
SourceRole *source = nullptr;

}  // namespace

extern "C" bool sendspin_spike_start(const char *name, int codec) {
    SendspinClientConfig config;
    config.name = name;
    config.product_name = "Linecast";
    // Internal RAM is the scarce resource on this board: put every optional stack in PSRAM.
    config.httpd_psram_stack = true;
    config.protocol_task_psram_stack = true;

    client = std::make_unique<SendspinClient>(std::move(config));

    SourceRoleConfig source_config;
    source_config.sample_rate = 48000;
    source_config.channels = 2;
    source_config.bit_depth = 16;
    source_config.codec = codec == 1 ? SendspinCodecFormat::FLAC : SendspinCodecFormat::PCM;
    source_config.line_sense = true;
    source_config.psram_stack = true;
    source = &client->add_source(source_config);

    client->set_network_provider(&network);
    // The spec requires operator approval on the server before an unpaired source activates.
    client->set_unpaired_access_enabled(true);
    return client->start();
}

extern "C" void sendspin_spike_loop(void) {
    if (client) {
        client->loop();
    }
}

extern "C" bool sendspin_spike_is_streaming(void) {
    return source != nullptr && source->is_streaming();
}

extern "C" bool sendspin_spike_write_pcm(const uint8_t *data, size_t len, int64_t capture_time_us) {
    return source != nullptr && source->write_audio(data, len, capture_time_us);
}

extern "C" void sendspin_spike_set_signal(bool present) {
    if (source != nullptr) {
        source->set_signal(present ? SourceSignal::PRESENT : SourceSignal::ABSENT);
    }
}
