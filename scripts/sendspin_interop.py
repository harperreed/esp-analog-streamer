# ABOUTME: Drives aiosendspin's real Sendspin server (the library inside Music Assistant) against sendspin/examples/sendspin_host on 127.0.0.1.
# ABOUTME: Checks unpaired access, Pairing PSK pairing, reconnect, unpair and Origin refusal; with --device, runs one unpaired session against a board.
"""Usage: scripts/sendspin-interop [--verbose]   (the wrapper builds the harness and supplies --harness)
       scripts/sendspin-interop --device HOST [--port 8928] [--path /sendspin] [--seconds 30] [--verbose]

Without --device every connection goes to 127.0.0.1. The driver never calls
SendspinServer.start_server, so it starts no mDNS advertising or discovery and no listening
socket: the server only dials the harness.

Checks A to E run twice: on a lenient server, which logs each deviation it tolerates, and on a
strict one (allow_noncompliant_clients=False), which rejects the client at the first deviation.
Check G runs the device mode's session against the harness.

With --device the same server dials a board at ws://HOST:PORT/PATH, as a server-initiated
Sendspin server does, and runs one unpaired-access session: handshake, approval of the source,
signal, start, N seconds of decoded audio with its rate and timestamps, stop, close. It prints
PASS or FAIL per check and then one line of JSON. The board needs its Settings switch on and
"Allow without pairing" on. Nothing is stored on the board: the server's identity and its
approval live in memory for the run.
"""
import argparse
import asyncio
import json
import logging
import sys

import aiohttp
import numpy as np
from aiosendspin.models.types import GoodbyeReason, PairMethod, SignalState
from aiosendspin.noise.keys import Identity
from aiosendspin.noise.pairing import PairingAttempt
from aiosendspin.noise.pairing_token import decode_psk_token
from aiosendspin.noise.trust_store import InMemoryServerPairingStore, PskCategory
from aiosendspin.server.roles.source.events import SourceSignalChangedEvent, SourceStreamEndedEvent, SourceStreamStartedEvent
from aiosendspin.server.server import ClientDisconnectedEvent, SendspinServer

TIMEOUT_S = 10.0
SOURCE_ROLE = 'source@v1'
# Half a second of 48 kHz 16-bit stereo.
PCM_BYTES_WANTED = 48_000 * 2 * 2 // 2
# The tone peaks far above this; silence and dither stay far below it.
LOUD_PEAK = 3277
TIMESTAMP_TOLERANCE_US = 1_000_000
TAIL_LINES = 40
# One 4096-sample FLAC frame at 48 kHz is one chunk: 11.72 a second.
CHUNKS_PER_S = 48_000 / 4096
RATE_TOLERANCE = 0.10
# A board's first state waits for its first clock burst over Wi-Fi.
SIGNAL_TIMEOUT_S = 20.0


class Failure(Exception):
    """A check's expectation did not hold."""


def expect(condition, message):
    if not condition:
        raise Failure(message)


async def until(probe, what, timeout=TIMEOUT_S):
    """Return probe()'s first truthy value, or fail after the timeout."""
    deadline = asyncio.get_running_loop().time() + timeout
    while True:
        value = probe()
        if value:
            return value
        if asyncio.get_running_loop().time() >= deadline:
            raise Failure(f'timed out after {timeout:g} s waiting for {what}')
        await asyncio.sleep(0.01)


async def bounded(awaitable, what):
    try:
        return await asyncio.wait_for(awaitable, TIMEOUT_S)
    except TimeoutError:
        raise Failure(f'timed out after {TIMEOUT_S:g} s waiting for {what}') from None


class LogCapture(logging.Handler):
    """Keeps every WARNING and ERROR record the aiosendspin loggers emit."""

    def __init__(self):
        super().__init__(logging.WARNING)
        self.lines = []

    def emit(self, record):
        self.lines.append(f'{record.levelname} {record.name}: {record.getMessage()}')


class Harness:
    """One sendspin_host process and the JSON lines it has printed."""

    def __init__(self, binary, unpaired):
        self.command = [binary, '--unpaired', unpaired]
        self.raw = []
        self.events = []

    async def start(self):
        self.process = await asyncio.create_subprocess_exec(*self.command, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT)
        self.reader = asyncio.create_task(self._read())
        listening = await until(lambda: self.since(0, 'listening'), 'the harness listening line')
        self.port, self.client_id, self.token = (listening[0][key] for key in ('port', 'client_id', 'token'))
        self.url = f'ws://127.0.0.1:{self.port}/sendspin'

    async def _read(self):
        async for line in self.process.stdout:
            text = line.decode(errors='replace').rstrip()
            self.raw.append(text)
            try:
                event = json.loads(text)
            except ValueError:
                event = {'event': 'unparsed', 'text': text}
            self.events.append(event)

    def mark(self):
        return len(self.events)

    def since(self, mark, name):
        return [event for event in self.events[mark:] if event.get('event') == name]

    def status(self):
        statuses = self.since(0, 'status')
        return statuses[-1] if statuses else {}

    async def stop(self):
        if self.process.returncode is None:
            self.process.kill()
        await self.process.wait()
        self.reader.cancel()


class Pass:
    """Checks A to E against one kind of server: lenient or strict."""

    def __init__(self, binary, strict):
        self.binary = binary
        self.strict = strict
        self.harness = None
        self.server = None
        self.client = None
        self.server_events = []
        self.client_events = []
        self._listened = []

    async def open(self, unpaired):
        await self.close()
        self.harness = Harness(self.binary, unpaired)
        await self.harness.start()
        self.store = InMemoryServerPairingStore()
        self.server = SendspinServer(asyncio.get_running_loop(), Identity.generate(), 'Linecast interop test',
                                     pairing_store=self.store, allow_noncompliant_clients=not self.strict)
        self.server_events = []
        self.server.add_event_listener(lambda _server, event: self.server_events.append(event))
        self.client = None

    async def close(self):
        if self.server is not None:
            await self.server.close()
            self.server = None
        if self.harness is not None:
            await self.harness.stop()

    async def connect(self):
        """Dial the harness and wait for its session to reach Active. Return the harness mark taken before the dial."""
        harness, server = self.harness, self.server
        mark = harness.mark()
        await bounded(server.connect_to_client_and_wait(harness.url), 'the WebSocket connection to the harness')
        await until(lambda: (client := server.get_client(harness.client_id)) is not None and client.connection is not None,
                    'the server to admit the client (Noise handshake and hellos)')
        self.client = server.get_client(harness.client_id)
        if not any(known is self.client for known in self._listened):
            self._listened.append(self.client)
            self.client.add_event_listener(lambda _client, event: self.client_events.append(event))
        await until(lambda: [s for s in harness.since(mark, 'status') if s['phase'] == 'Active'], 'the harness to reach phase Active')
        expect(self.client.connection.is_encrypted, 'the connection is not encrypted')
        return mark

    def connected_client(self):
        expect(self.client is not None and self.client.connection is not None, 'no connected client is left from the earlier check')
        return self.client

    def source_active(self):
        return SOURCE_ROLE in self.client.active_role_ids

    async def stream_cycle(self):
        """Start the source, read decoded PCM from the stream handle, stop it. Return what was measured."""
        harness, server, client = self.harness, self.server, self.client
        mark, first = harness.mark(), len(self.client_events)
        role = client.role(SOURCE_ROLE)
        expect(role is not None, f'the client has no {SOURCE_ROLE} role object')
        role.request_start()
        started = (await until(lambda: [e for e in self.client_events[first:] if isinstance(e, SourceStreamStartedEvent)],
                               'SourceStreamStartedEvent after request_start()'))[0]
        fmt = started.audio_format
        expect((fmt.sample_rate, fmt.bit_depth, fmt.channels) == (48_000, 16, 2),
               f'stream format is {fmt.sample_rate} Hz / {fmt.bit_depth}-bit / {fmt.channels} ch, expected 48000 / 16 / 2')
        pcm, worst_skew_us = bytearray(), 0
        iterator = aiter(started.handle)
        while len(pcm) < PCM_BYTES_WANTED:
            chunk, timestamp_us = await bounded(anext(iterator), 'decoded PCM from the stream handle')
            skew_us = timestamp_us - server.clock.now_us()
            worst_skew_us = max(worst_skew_us, abs(skew_us))
            expect(abs(skew_us) <= TIMESTAMP_TOLERANCE_US, f'an audio timestamp is {skew_us} us from the server clock')
            pcm += chunk
        samples = np.frombuffer(bytes(pcm[:len(pcm) // 4 * 4]), dtype='<i2').astype(np.int64)
        peak, rms = int(np.abs(samples).max()), float(np.sqrt((samples * samples).mean()))
        expect(peak >= LOUD_PEAK, f'the decoded audio is near silence: peak {peak} of 32767')
        expect(harness.status().get('streaming') is True, f'the harness does not report streaming: {harness.status()}')
        chunks = len(harness.since(mark, 'chunk'))
        expect(chunks > 0, 'the harness printed no chunk line')

        role.request_stop()
        await until(lambda: [e for e in self.client_events[first:] if isinstance(e, SourceStreamEndedEvent)],
                    'SourceStreamEndedEvent after request_stop()')
        await until(lambda: harness.status().get('streaming') is False, 'the harness status with streaming false')

        async def drain():
            async for _ in iterator:
                pass
        await bounded(drain(), 'the stream handle to end')
        return (f'start: 48000 Hz/16-bit/2 ch, {len(pcm) / 192_000:.2f} s PCM read, peak {peak}, rms {rms:.0f}, '
                f'worst timestamp skew {worst_skew_us / 1000:.1f} ms, {chunks}+ FLAC chunks sent; stop: stream ended, harness streaming false')

    async def check_a(self):
        """A. Unpaired session."""
        await self.open('on')
        harness, server = self.harness, self.server
        try:
            await self.connect()
            client, facts = self.client, []
            expect(client.connection.psk_category is PskCategory.SENTINEL, f'PSK category is {client.connection.psk_category}, expected sentinel')
            expect(client.info.unpaired_access.enabled is True, 'client/hello did not say unpaired_access.enabled true')
            expect(SOURCE_ROLE in client.negotiated_role_ids, f'{SOURCE_ROLE} was not negotiated: {client.negotiated_role_ids}')
            # Give a wrong activation time to show up before judging that there is none.
            await asyncio.sleep(0.3)
            expect(not self.source_active(), 'the server activated the source role before approval')
            expect(harness.status().get('source_active') is False, f'the harness has an active source before approval: {harness.status()}')
            facts.append(f'Noise handshake on the Sentinel PSK, hello "{client.name}", no roles before approval')

            first = len(self.client_events)
            # Music Assistant's set_trusted_unpaired(enabled=True, allow_input=True) makes this same call.
            await bounded(server.trust_unpaired(harness.client_id, approved_roles=frozenset({'source'})), 'trust_unpaired')
            await until(self.source_active, f'{SOURCE_ROLE} to become active after approval')
            await until(lambda: harness.status().get('source_active') is True, 'the harness status with source_active true')
            await until(lambda: harness.status().get('synced') is True, 'the harness clock to sync (server/time answers)')
            signals = await until(lambda: [e for e in self.client_events[first:] if isinstance(e, SourceSignalChangedEvent)],
                                  'SourceSignalChangedEvent from client/state')
            expect(signals[0].signal is SignalState.PRESENT, f'source signal is {signals[0].signal}, expected present')
            expect(not client.is_paired and harness.status().get('paired') is False, 'the unpaired session reports paired')
            facts.append('approved for source: role active, clock synced, signal present')
            facts.append(await self.stream_cycle())
            return facts
        finally:
            await self.close()

    async def check_b(self):
        """B. Unpaired access off."""
        await self.open('off')
        harness, server = self.harness, self.server
        mark = await self.connect()
        client = self.client
        expect(client.connection.psk_category is PskCategory.SENTINEL, f'PSK category is {client.connection.psk_category}, expected sentinel')
        expect(client.info.unpaired_access.enabled is False, 'client/hello did not say unpaired_access.enabled false')
        expect(client.active_role_ids == [], f'roles are active without pairing: {client.active_role_ids}')
        # The same approval that activates the source in check A. aiosendspin 11.0.0 has no way to
        # force an activation the hello forbids, so the client's pairing_required goodbye is not exercised.
        await bounded(server.trust_unpaired(harness.client_id, approved_roles=frozenset({'source'})), 'trust_unpaired')
        await asyncio.sleep(1.0)
        expect(client.active_role_ids == [], f'approval activated roles although unpaired access is off: {client.active_role_ids}')
        expect(harness.status().get('source_active') is False, f'the harness has an active source: {harness.status()}')
        expect(client.connection is not None and not harness.since(mark, 'closed'), 'the connection did not stay up')
        expect(harness.status().get('phase') == 'Active', f'the harness left phase Active: {harness.status()}')
        await bounded(server.untrust_unpaired(harness.client_id), 'untrust_unpaired')
        return ['Sentinel PSK session stays up with no roles; a trusted-unpaired approval for source activates nothing']

    async def check_c(self):
        """C. Pairing PSK flow."""
        harness, server, client = self.harness, self.server, self.connected_client()
        mark, connection = harness.mark(), client.connection
        token = decode_psk_token(harness.token)
        expect(token.client_id == harness.client_id, 'the pairing token names another client_id')
        attempt = PairingAttempt(method=PairMethod.PAIRING_PSK, pairing_psk=token.pairing_psk, client_id=token.client_id)
        await bounded(server.initiate_pairing(harness.client_id, attempt), 'initiate_pairing to complete')
        remembered = await until(lambda: harness.since(mark, 'remember'), 'the harness remember line')
        expect(remembered[0]['server_id'] == server.id, f'the harness remembered {remembered[0]["server_id"]}, not the server id {server.id}')
        expect(await self.store.record_by_client_id(harness.client_id) is not None, 'the server store holds no record for the client')
        expect(await self.store.trusted_unpaired(harness.client_id) is None, 'a trusted-unpaired approval is still stored')
        await until(lambda: client.is_paired, 'the connection to be keyed by the long-term PSK')
        expect(client.connection is connection and not harness.since(mark, 'closed'), 'the session did not continue on the same connection')
        await until(lambda: harness.status().get('paired') is True, 'the harness status with paired true')
        await until(self.source_active, f'{SOURCE_ROLE} to become active after pairing')
        await until(lambda: harness.status().get('source_active') is True, 'the harness status with source_active true')
        return ['paired from the token: harness remembered the server id, server store holds the record, '
                'same connection re-keyed to the long-term PSK, source active without unpaired access', await self.stream_cycle()]

    async def check_d(self):
        """D. Reconnect on the stored record."""
        harness, server = self.harness, self.server
        self.connected_client()
        before = harness.mark()
        server.disconnect_from_client(harness.url)
        await until(lambda: harness.since(before, 'closed'), 'the harness to see the connection close')
        await until(lambda: (client := server.get_client(harness.client_id)) is None or client.connection is None,
                    'the server to drop the connection')
        mark = await self.connect()
        client = self.client
        expect(client.connection.psk_category is PskCategory.LONG_TERM, f'PSK category is {client.connection.psk_category}, expected long_term')
        active = [s for s in harness.since(mark, 'status') if s['phase'] == 'Active']
        expect(active[0]['paired'] is True, f'the first Active status is not paired: {active[0]}')
        expect(not harness.since(mark, 'remember'), 'the reconnect paired again instead of using the stored record')
        await until(self.source_active, f'{SOURCE_ROLE} to become active after the reconnect')
        return ['new connection keyed by the long-term PSK from the first Active status, no new pairing', await self.stream_cycle()]

    async def check_e(self):
        """E. Unpair."""
        harness, server = self.harness, self.server
        self.connected_client()
        mark, first = harness.mark(), len(self.server_events)
        await bounded(server.unpair(harness.client_id), 'unpair')
        forgotten = await until(lambda: harness.since(mark, 'forget'), 'the harness forget line')
        expect(forgotten[0]['server_id'] == server.id, f'the harness forgot {forgotten[0]["server_id"]}, not the server id {server.id}')
        gone = await until(lambda: [e for e in self.server_events[first:] if isinstance(e, ClientDisconnectedEvent)], 'ClientDisconnectedEvent')
        expect(gone[0].goodbye_reason is GoodbyeReason.UNPAIRED, f'goodbye reason is {gone[0].goodbye_reason}, expected unpaired')
        await until(lambda: harness.since(mark, 'closed'), 'the harness to see the connection close')
        expect(await self.store.record_by_client_id(harness.client_id) is None, 'the server store still holds the record')
        return ['harness forgot the server id, client/goodbye reason unpaired, connection closed, server record removed']


async def device_session(url, seconds, strict=False):
    """One unpaired-access session against the source at `url`. Returns (checks, summary):
    checks is a list of (name, problem or None, facts); a check after a failed one is skipped."""
    summary = {'device': url, 'seconds_requested': seconds}
    checks, client_events, server_events = [], [], []
    server = SendspinServer(asyncio.get_running_loop(), Identity.generate(), 'Linecast interop test',
                            pairing_store=InMemoryServerPairingStore(), allow_noncompliant_clients=not strict)
    server.add_event_listener(lambda _server, event: server_events.append(event))
    state = {}

    async def connect():
        await bounded(server.connect_to_client_and_wait(url), f'the WebSocket connection to {url}')
        client = (await until(lambda: [c for c in server.clients if c.connection is not None],
                              'the server to admit the client (Noise handshake and hellos)'))[0]
        client.add_event_listener(lambda _client, event: client_events.append(event))
        state['client'] = client
        summary.update(client_id=client.client_id, name=client.name)
        expect(client.connection.is_encrypted, 'the connection is not encrypted')
        expect(client.connection.psk_category is PskCategory.SENTINEL, f'PSK category is {client.connection.psk_category}, expected sentinel')
        expect(SOURCE_ROLE in client.negotiated_role_ids, f'{SOURCE_ROLE} was not negotiated: {client.negotiated_role_ids}')
        expect(client.info.unpaired_access.enabled is True,
               'client/hello says unpaired_access.enabled false: turn "Allow without pairing" on in Settings')
        return [f'Noise handshake on the Sentinel PSK with "{client.name}" ({client.client_id}); {SOURCE_ROLE} offered, unpaired access on']

    async def approve():
        client = state['client']
        # Give a wrong activation time to show up before judging that there is none.
        await asyncio.sleep(0.3)
        expect(SOURCE_ROLE not in client.active_role_ids, 'the source role was active before approval')
        await bounded(server.trust_unpaired(client.client_id, approved_roles=frozenset({'source'})), 'trust_unpaired')
        await until(lambda: SOURCE_ROLE in client.active_role_ids, f'{SOURCE_ROLE} to become active after approval')
        return ['no role before approval; approved for source as Music Assistant does it: role active']

    async def signal():
        # The client may send client/state only once its time filter holds a measurement, so the
        # state arriving also shows that a clock burst completed: the server has no other view of it.
        signals = await until(lambda: [e for e in client_events if isinstance(e, SourceSignalChangedEvent)],
                              'client/state with source.signal (it follows the first clock burst)', SIGNAL_TIMEOUT_S)
        summary['signal'] = signals[-1].signal.value
        return [f'clock burst completed and source.signal is {summary["signal"]} (either value passes)']

    async def stream():
        client, first = state['client'], len(client_events)
        role = client.role(SOURCE_ROLE)
        expect(role is not None, f'the client has no {SOURCE_ROLE} role object')
        role.request_start()
        started = (await until(lambda: [e for e in client_events[first:] if isinstance(e, (SourceStreamStartedEvent, SourceStreamEndedEvent))],
                               'client-stream/start after the start command'))[0]
        expect(isinstance(started, SourceStreamStartedEvent), 'the client declined the start (client-stream/end with no stream open)')
        state['stream'] = (role, first, iterator := aiter(started.handle))
        fmt = started.audio_format
        summary['format'] = {'sample_rate': fmt.sample_rate, 'bit_depth': fmt.bit_depth, 'channels': fmt.channels}
        loop, offsets, arrivals, pcm_bytes, peak = asyncio.get_running_loop(), [], [], 0, 0
        end = loop.time() + seconds
        while loop.time() < end:
            chunk, timestamp_us = await bounded(anext(iterator), 'a decoded audio chunk')
            offsets.append(timestamp_us - server.clock.now_us())
            arrivals.append(loop.time())
            pcm_bytes += len(chunk)
            if len(chunk) >= 2:
                peak = max(peak, int(np.abs(np.frombuffer(chunk[:len(chunk) // 2 * 2], dtype='<i2').astype(np.int32)).max()))
        span = arrivals[-1] - arrivals[0]
        rate = (len(arrivals) - 1) / span if span > 0 else 0.0
        summary.update(chunks=len(arrivals), stream_seconds=round(span, 3), chunks_per_s=round(rate, 3),
                       pcm_seconds=round(pcm_bytes / (fmt.sample_rate * fmt.channels * fmt.bit_depth // 8), 3), peak=peak,
                       offset_ms={'min': round(min(offsets) / 1000, 1), 'max': round(max(offsets) / 1000, 1),
                                  'mean': round(sum(offsets) / len(offsets) / 1000, 1)})
        problems = []
        if (fmt.sample_rate, fmt.bit_depth, fmt.channels) != (48_000, 16, 2):
            problems.append(f'format is {fmt.sample_rate} Hz / {fmt.bit_depth}-bit / {fmt.channels} ch, expected 48000 / 16 / 2')
        if abs(rate - CHUNKS_PER_S) > CHUNKS_PER_S * RATE_TOLERANCE:
            problems.append(f'{rate:.2f} chunks a second, expected {CHUNKS_PER_S:.2f} within {RATE_TOLERANCE:.0%}')
        if max(abs(offset) for offset in offsets) > TIMESTAMP_TOLERANCE_US:
            problems.append(f'chunk timestamps are {summary["offset_ms"]["min"]} to {summary["offset_ms"]["max"]} ms from the server clock, '
                            f'outside {TIMESTAMP_TOLERANCE_US // 1000} ms')
        expect(not problems, '; '.join(problems))
        return [f'48000 Hz/16-bit/2 ch; {len(arrivals)} chunks in {span:.1f} s = {rate:.2f}/s (expected {CHUNKS_PER_S:.2f}); '
                f'{summary["pcm_seconds"]} s of PCM decoded, peak {peak} of 32767',
                f'chunk timestamp minus server clock at arrival: min {summary["offset_ms"]["min"]} ms, '
                f'max {summary["offset_ms"]["max"]} ms, mean {summary["offset_ms"]["mean"]} ms']

    async def stop():
        role, first, iterator = state['stream']
        role.request_stop()
        await until(lambda: [e for e in client_events[first:] if isinstance(e, SourceStreamEndedEvent)], 'client-stream/end after the stop command')

        async def drain():
            async for _ in iterator:
                pass
        await bounded(drain(), 'the stream handle to end')
        return ['stop: the client ended the stream']

    async def close():
        client = state['client']
        expect(client.connection is not None, 'the connection was already gone before the close')
        server.disconnect_from_client(url)
        await until(lambda: client.connection is None, 'the server to drop the connection')
        # Private: SendspinClient has no public accessor for the deviations it has logged.
        summary['noncompliance'] = sorted(client._noncompliance_logged)  # noqa: SLF001
        expect(not summary['noncompliance'], f'the server flagged client noncompliance: {summary["noncompliance"]}')
        return ['connection closed by the server; no client noncompliance flagged']

    try:
        failed = False
        for name, step, needs in (('connect', connect, None), ('approve', approve, 'client'), ('signal', signal, 'client'),
                                  ('stream', stream, 'client'), ('stop', stop, 'stream'), ('close', close, 'client')):
            # A failed handshake or approval leaves nothing to test; a failed stream can still be stopped and closed.
            if (needs and needs not in state) or (failed and name in ('approve', 'signal', 'stream')):
                checks.append((name, 'skipped: an earlier check failed', []))
                continue
            try:
                checks.append((name, None, await step()))
            except Failure as failure:
                checks.append((name, str(failure), []))
                failed = True
            except Exception as error:  # A library exception is a failed check, not a crashed run.
                checks.append((name, f'{type(error).__name__}: {error}', []))
                failed = True
    finally:
        await server.close()
    summary['failed'] = [name for name, problem, _ in checks if problem]
    summary['result'] = 'fail' if summary['failed'] else 'pass'
    return checks, summary


async def check_device_mode(binary):
    """G. The device mode's session, against the harness."""
    harness = Harness(binary, 'on')
    await harness.start()
    try:
        checks, summary = await device_session(harness.url, 3)
        failed = [f'{name}: {problem}' for name, problem, _ in checks if problem]
        expect(not failed, '; '.join(failed))
        expect(summary['client_id'] == harness.client_id, 'the session reached another client')
        expect(summary['signal'] == 'present', f'the harness reports signal present, the session saw {summary["signal"]}')
        expect(summary['peak'] >= LOUD_PEAK, f'the decoded tone is near silence: peak {summary["peak"]}')
        expect(len(harness.since(0, 'closed')) == 1, 'the harness did not see the connection close')
        return [fact for _, _, facts in checks for fact in facts], harness
    except Failure as failure:
        failure.harness = harness
        raise
    finally:
        await harness.stop()


async def run_device(args, capture):
    path = args.path if args.path.startswith('/') else f'/{args.path}'
    checks, summary = await device_session(f'ws://{args.device}:{args.port}{path}', args.seconds)
    for name, problem, facts in checks:
        print(f'{"FAIL" if problem else "PASS"}  {name}' + (f': {problem}' if problem else ''))
        for fact in facts:
            print(f'      - {fact}')
    for line in capture.lines:
        print(f'      aiosendspin log: {line}')
    summary['aiosendspin_warnings'] = len(capture.lines)
    print(json.dumps(summary, separators=(',', ':')))
    return 1 if summary['failed'] else 0


async def check_origin(binary):
    """F. Origin is refused."""
    harness = Harness(binary, 'on')
    await harness.start()
    try:
        async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=TIMEOUT_S)) as session:
            try:
                async with session.ws_connect(harness.url, headers={'Origin': 'http://example.invalid'}):
                    raise Failure('the harness accepted a WebSocket upgrade that carried an Origin header')
            except aiohttp.WSServerHandshakeError as refused:
                expect(refused.status == 403, f'the upgrade was refused with HTTP {refused.status}, expected 403')
        refused = await until(lambda: harness.since(0, 'refused'), 'the harness refused line')
        expect(refused[0]['status'] == 403, f'the harness printed refused {refused[0]["status"]}, expected 403')
        return ['upgrade with Origin: http://example.invalid answered HTTP 403; harness printed refused 403'], harness
    except Failure as failure:
        failure.harness = harness
        raise
    finally:
        await harness.stop()


def flagged(run, capture, log_mark):
    """Every noncompliance the server recorded during one check: its log lines and the per-client record."""
    found = [line for line in capture.lines[log_mark:] if 'non-compliant client' in line]
    if run is not None and run.server is not None:
        for client in run.server.clients:
            # Private: SendspinClient has no public accessor for the deviations it has logged.
            found += [f'{client.client_id}: {reason}' for reason in sorted(client._noncompliance_logged)]  # noqa: SLF001
    return found


async def run_check(name, check, run, capture, results):
    log_mark, harness = len(capture.lines), None
    try:
        outcome = await check()
        facts, harness = outcome if isinstance(outcome, tuple) else (outcome, run.harness)
        problem = None
    except Failure as failure:
        facts, problem = [], str(failure)
        harness = getattr(failure, 'harness', run.harness if run else None)
    except Exception as error:  # A library exception is a failed check, not a crashed run.
        facts, problem = [], f'{type(error).__name__}: {error}'
        harness = run.harness if run else None
    deviations = flagged(run, capture, log_mark)
    if deviations and problem is None:
        problem = 'the server flagged client noncompliance'
    print(f'{"FAIL" if problem else "PASS"}  {name}' + (f': {problem}' if problem else ''))
    for fact in facts:
        print(f'      - {fact}')
    for deviation in deviations:
        print(f'      noncompliance: {deviation}')
    for line in capture.lines[log_mark:]:
        print(f'      aiosendspin log: {line}')
    if problem and harness is not None:
        print(f'      last {TAIL_LINES} harness lines:')
        for line in harness.raw[-TAIL_LINES:]:
            print(f'        {line}')
    results.append((name, problem is None))


async def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--harness', help='path to the built sendspin_host example (the localhost checks)')
    parser.add_argument('--device', metavar='HOST', help='run one unpaired-access session against the board at this address')
    parser.add_argument('--port', type=int, default=8928, help='the board\'s Sendspin port (default 8928)')
    parser.add_argument('--path', default='/sendspin', help='the WebSocket endpoint (default /sendspin)')
    parser.add_argument('--seconds', type=float, default=30.0, help='how long to receive audio in device mode (default 30)')
    parser.add_argument('--verbose', action='store_true', help="print aiosendspin's DEBUG log on stderr")
    args = parser.parse_args()
    if (args.device is None) == (args.harness is None):
        parser.error('give exactly one of --device and --harness')
    if args.seconds <= 0:
        parser.error('--seconds must be positive')

    capture = LogCapture()
    library_log = logging.getLogger('aiosendspin')
    library_log.addHandler(capture)
    library_log.propagate = False
    if args.verbose:
        library_log.setLevel(logging.DEBUG)
        stderr = logging.StreamHandler()
        stderr.setFormatter(logging.Formatter('%(asctime)s %(levelname)s %(name)s: %(message)s'))
        library_log.addHandler(stderr)

    if args.device is not None:
        return await run_device(args, capture)

    results = []
    for strict in (False, True):
        run = Pass(args.harness, strict)
        mode = 'strict server' if strict else 'lenient server'
        try:
            for title, check in (('A unpaired session', run.check_a), ('B unpaired access off', run.check_b),
                                 ('C Pairing PSK flow', run.check_c), ('D reconnect on the stored record', run.check_d),
                                 ('E unpair', run.check_e)):
                await run_check(f'{title} [{mode}]', check, run, capture, results)
        finally:
            await run.close()
    await run_check('F Origin is refused', lambda: check_origin(args.harness), None, capture, results)
    await run_check('G device mode against the harness', lambda: check_device_mode(args.harness), None, capture, results)

    failed = [name for name, passed in results if not passed]
    print(f'aiosendspin WARNING/ERROR log lines in the whole run: {len(capture.lines)}')
    print(f'{"FAIL" if failed else "PASS"}  sendspin-interop: {len(results) - len(failed)} of {len(results)} checks passed'
          + (f'; failed: {"; ".join(failed)}' if failed else ''))
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(asyncio.run(main()))
