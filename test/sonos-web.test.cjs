// ABOUTME: Unit tests for Sonos control rendering and request handling in the shipped page.
// ABOUTME: A minimal DOM exercises UI decisions; these are not browser or playback E2E tests.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

function page(name = 'index') {
  const nodes = new Map();
  const node = () => ({ textContent: '', value: '', checked: false, disabled: false,
    children: [], listeners: {}, addEventListener(type, listener) { this.listeners[type] = listener; }, removeAttribute() {},
    replaceChildren(...children) { this.children = children; },
  });
  const html = fs.readFileSync(`firmware/src/${name}.html`, 'utf8');
  for (const match of html.matchAll(/id="([^"]+)"/g)) nodes.set(match[1], node());
  const document = { activeElement: null, getElementById(id) {
    return nodes.get(id) || null;
  }, createElement: node };
  const sandbox = { document, AbortSignal, setInterval() {}, Date,
    fetch: () => new Promise(() => {}),
  };
  vm.createContext(sandbox);
  vm.runInContext(fs.readFileSync('firmware/src/app.js', 'utf8'), sandbox);
  return { sandbox, document, get: (id) => document.getElementById(id), run: (code) => vm.runInContext(code, sandbox) };
}
function snapshot(overrides = {}) {
  return { config: { player_id: 'player-1', autoplay: false },
    groups: [{ player_id: 'player-1', name: '<img src=x onerror=bad()>' }],
    active_player_id: 'player-1', state: 'buffering', last_error: null, ...overrides };
}

test('renders actual state, group names and errors as text; autoplay starts off', () => {
  const p = page();
  p.sandbox.renderSonos(snapshot({ last_error: '<script>failure</script>' }));
  assert.equal(p.get('sonos-status').textContent, 'buffering');
  assert.equal(p.get('sonos-error').textContent, '<script>failure</script>');
  assert.equal(p.get('sonos-destination').children[1].textContent, '<img src=x onerror=bad()>');
  assert.equal(p.get('sonos-autoplay'), null);
});

test('polling preserves focused dropdown contents and edited selection', () => {
  const p = page();
  p.sandbox.renderSonos(snapshot());
  const select = p.get('sonos-destination');
  const options = select.children;
  p.document.activeElement = select;
  select.value = 'candidate';
  p.sandbox.renderSonos(snapshot({ groups: [] }));
  assert.equal(select.children, options);
  assert.equal(select.value, 'candidate');
  assert.equal(p.get('sonos-play').disabled, true);
});

test('retains persisted destination when discovery cannot see it', () => {
  const p = page();
  p.sandbox.renderSonos(snapshot({ groups: [], active_player_id: null, state: 'stopped' }));
  assert.equal(p.get('sonos-destination').value, 'player-1');
  assert.match(p.get('sonos-destination').children[1].textContent, /unavailable/);
  assert.equal(p.get('sonos-stop').disabled, true);
});

test('accepted POST stays queued and never fabricates playing state', async () => {
  const p = page();
  p.sandbox.renderSonos(snapshot());
  p.sandbox.fetch = async () => ({ ok: true, json: async () => ({ accepted: true }) });
  assert.equal(await p.sandbox.sendSonos({ action: 'play' }), true);
  assert.equal(p.get('sonos-status').textContent, 'buffering');
  assert.match(p.get('sonos-action-status').textContent, /queued/i);
});

test('failed POST shows its error and restores confirmed autoplay setting', async () => {
  const p = page('settings');
  p.sandbox.renderSonos(snapshot());
  p.get('sonos-autoplay').checked = true;
  p.sandbox.fetch = async () => ({ ok: false, json: async () => ({ error: 'Queue full' }) });
  assert.equal(await p.sandbox.sendSonos({ action: 'autoplay', enabled: true }), false);
  assert.equal(p.get('sonos-action-status').textContent, 'Queue full');
  assert.equal(p.get('sonos-autoplay').checked, false);
});

test('an old controller error cannot cancel a newly queued selection', async () => {
  const p = page();
  p.sandbox.renderSonos(snapshot({ last_error: 'Earlier attempt failed' }));
  p.sandbox.fetch = async () => ({ ok: true, json: async () => ({ accepted: true }) });
  assert.equal(await p.sandbox.sendSonos({ action: 'select', player_id: 'player-2' }), true);
  assert.match(p.get('sonos-action-status').textContent, /queued/i);
  assert.equal(p.get('sonos-select').disabled, true);
  assert.equal(p.get('sonos-play').disabled, true);
  p.sandbox.renderSonos(snapshot({ last_error: 'Earlier attempt failed' }));
  assert.match(p.get('sonos-action-status').textContent, /queued/i);
  p.sandbox.renderSonos(snapshot({ config: { player_id: 'player-2', autoplay: false } }));
  assert.equal(p.get('sonos-action-status').textContent, 'Setting saved.');
});

test('buffer choice waits for saved settings and preserves Stop', async () => {
  const p = page('settings');
  const initial = snapshot({ buffer_available: true, config: { player_id: 'player-1', autoplay: true, buffer_preset: 'med' } });
  p.sandbox.renderSonos(initial);
  assert.equal(p.get('sonos-buffer').value, 'med');
  assert.equal(p.get('sonos-buffer').disabled, false);
  p.get('sonos-buffer').value = 'high';
  p.sandbox.fetch = async () => ({ ok: true, json: async () => ({ accepted: true }) });
  assert.equal(await p.sandbox.sendSonos({ action: 'buffer', preset: 'high' }), true);
  p.sandbox.renderSonos(initial);
  assert.match(p.get('sonos-action-status').textContent, /queued/i);
  assert.equal(p.get('sonos-buffer').disabled, true);
  const playback = page();
  playback.sandbox.renderSonos(initial);
  assert.equal(playback.get('sonos-stop').disabled, false);
  assert.equal(p.get('sonos-play'), null);
  p.sandbox.renderSonos({ ...initial, config: { ...initial.config, buffer_preset: 'high' } });
  assert.equal(p.get('sonos-action-status').textContent, 'Setting saved.');
  assert.equal(p.get('sonos-buffer').value, 'high');
  assert.equal(p.get('sonos-autoplay').checked, true);
  assert.equal(p.get('sonos-status').textContent, 'buffering');
});

test('buffer failure restores confirmed choice and recognition disables presets', async () => {
  const p = page('settings');
  const initial = snapshot({ buffer_available: true, config: { player_id: 'player-1', autoplay: false, buffer_preset: 'low' } });
  p.sandbox.renderSonos(initial);
  p.get('sonos-buffer').value = 'high';
  p.sandbox.fetch = async () => ({ ok: false, json: async () => ({ error: 'Queue full' }) });
  assert.equal(await p.sandbox.sendSonos({ action: 'buffer', preset: 'high' }), false);
  assert.equal(p.get('sonos-buffer').value, 'low');
  assert.equal(p.get('sonos-action-status').textContent, 'Queue full');
  p.sandbox.renderSonos({ ...initial, buffer_available: false });
  assert.equal(p.get('sonos-buffer').disabled, true);
  assert.match(p.get('sonos-buffer-note').textContent, /recognition/i);
});

test('format confirms saved choice independently of active playback and buffer', async () => {
  const p = page('settings');
  const initial = snapshot({ active_format: 'mp3', buffer_available: true, config: { player_id: 'player-1', autoplay: false, buffer_preset: 'high', output_format: 'mp3' } });
  p.sandbox.renderSonos(initial);
  assert.equal(p.get('sonos-format').value, 'mp3');
  p.sandbox.fetch = async () => ({ ok: true, json: async () => ({ accepted: true }) });
  assert.equal(await p.sandbox.sendSonos({ action: 'format', format: 'flac' }), true);
  p.sandbox.renderSonos(initial);
  assert.match(p.get('sonos-action-status').textContent, /queued/i);
  p.sandbox.renderSonos({ ...initial, config: { ...initial.config, output_format: 'flac' } });
  assert.equal(p.get('sonos-action-status').textContent, 'Setting saved.');
  assert.match(p.get('sonos-format-note').textContent, /MP3.*next Play/i);
  assert.equal(p.get('sonos-buffer').value, 'high');
});

test('settings owns controls and both pages use one board-local script', () => {
  const main = fs.readFileSync('firmware/src/index.html', 'utf8');
  const settings = fs.readFileSync('firmware/src/settings.html', 'utf8');
  assert.match(main, /href="\/settings"/);
  assert.match(settings, /href="\/"/);
  for (const html of [main, settings]) assert.match(html, /src="\/app.js"/);
  assert.doesNotMatch(main, /id="sonos-(format|buffer|autoplay)"/);
  assert.doesNotMatch(settings, /id="sonos-(play|stop|destination)"/);
  const p = page('settings');
  p.sandbox.renderSonos(snapshot({ buffer_available: false, active_format: 'flac' }));
  assert.equal(p.get('sonos-format').disabled, false);
  assert.match(p.get('sonos-format-note').textContent, /recognition/);
});

test('recognition keeps FLAC recovery available when saved MP3 cannot run', async () => {
  const p = page('settings');
  const initial = snapshot({ buffer_available: false, active_format: 'flac', state: 'stopped', last_error: 'MP3 unavailable while recognition is enabled', config: { player_id: 'player-1', autoplay: false, buffer_preset: 'high', output_format: 'mp3' } });
  p.sandbox.renderSonos(initial);
  assert.equal(p.get('sonos-format').disabled, false);
  assert.equal(p.get('sonos-format').value, 'mp3');
  assert.equal(p.get('sonos-format-mp3').disabled, true);
  assert.match(p.get('sonos-format-note').textContent, /Active: FLAC.*select FLAC/i);
  p.sandbox.fetch = async () => ({ ok: true, json: async () => ({ accepted: true }) });
  assert.equal(await p.sandbox.sendSonos({ action: 'format', format: 'flac' }), true);
  p.sandbox.renderSonos({ ...initial, last_error: null, config: { ...initial.config, output_format: 'flac' } });
  assert.equal(p.get('sonos-format').value, 'flac');
  assert.equal(p.get('sonos-buffer').value, 'high');
  assert.equal(p.get('sonos-action-status').textContent, 'Setting saved.');
});

async function withLocalApi(handler, run) {
  const server = require('node:http').createServer(handler);
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const base = `http://127.0.0.1:${server.address().port}`;
  try {
    await run(base);
  } finally {
    server.closeAllConnections();
    await new Promise((resolve) => server.close(resolve));
  }
}

test('actual page waits for slow HTTP command acceptance beyond three seconds', async () => {
  let received = '';
  await withLocalApi((request, response) => {
    request.setEncoding('utf8');
    request.on('data', (chunk) => { received += chunk; });
    request.on('end', () => {
      const timer = setTimeout(() => {
        response.writeHead(202, { 'Content-Type': 'application/json' });
        response.end('{"accepted":true}');
      }, 3200);
      response.on('close', () => clearTimeout(timer));
    });
  }, async (base) => {
    const p = page();
    p.sandbox.renderSonos(snapshot({ state: 'playing' }));
    p.sandbox.fetch = (url, init) => fetch(new URL(url, base), init);
    assert.equal(await p.sandbox.sendSonos({ action: 'stop' }), true);
    assert.deepEqual(JSON.parse(received), { action: 'stop' });
    assert.match(p.get('sonos-action-status').textContent, /queued/i);
    assert.equal(p.get('sonos-status').textContent, 'playing');
  });
});

test('actual HTTP abort reports unknown outcome and polling can confirm later state', async () => {
  await withLocalApi((request, response) => {
    if (request.method === 'GET') {
      response.writeHead(200, { 'Content-Type': 'application/json' });
      response.end(JSON.stringify(snapshot({ state: 'stopped', active_player_id: null })));
    }
    // The POST intentionally has no acceptance response before this unit's short abort.
  }, async (base) => {
    const p = page();
    let acceptanceDeadline = 0;
    p.sandbox.AbortSignal = { timeout(ms) {
      acceptanceDeadline = ms;
      return AbortSignal.timeout(100);
    } };
    p.sandbox.renderSonos(snapshot({ state: 'playing' }));
    p.sandbox.fetch = (url, init) => fetch(new URL(url, base), init);
    assert.equal(await p.sandbox.sendSonos({ action: 'stop' }), false);
    assert.ok(acceptanceDeadline >= 7000, 'guarded send needs five seconds plus acceptance margin');
    assert.match(p.get('sonos-action-status').textContent, /outcome unknown.*check status/i);
    p.sandbox.AbortSignal = AbortSignal;
    await p.sandbox.refreshSonos();
    assert.equal(p.get('sonos-status').textContent, 'stopped');
    assert.equal(p.get('sonos-stop').disabled, true);
  });
});

test('Sonos is opt-in: the playback page hides its section until enabled and shows the stream for any player', () => {
  const p = page();
  p.sandbox.location = { protocol: 'http:', hostname: 'analog-streamer.local' };
  const player = p.get('player');
  let src = null; player.setAttribute = (k, v) => { if (k === 'src') src = v; }; player.getAttribute = (k) => (k === 'src' ? src : null);
  p.sandbox.renderSonos(snapshot({ config: { player_id: 'player-1', autoplay: false, enabled: false }, active_format: 'mp3' }));
  assert.equal(p.get('sonos-section').hidden, true);
  assert.equal(p.get('stream-link').textContent, 'http://analog-streamer.local:8000/stream.mp3');
  assert.equal(src, 'http://analog-streamer.local:8000/stream.mp3');
  p.sandbox.renderSonos(snapshot({ config: { player_id: 'player-1', autoplay: false, enabled: true }, active_format: 'flac' }));
  assert.equal(p.get('sonos-section').hidden, false);
  assert.equal(src, 'http://analog-streamer.local:8000/stream.flac');
  assert.equal(p.get('stream-link').textContent, 'http://analog-streamer.local:8000/stream.flac');
});

test('the settings page renders the Sonos switch from the saved flag and confirms an enable request', async () => {
  const p = page('settings');
  p.sandbox.renderSonos(snapshot({ config: { player_id: null, autoplay: false, enabled: false, buffer_preset: 'med', output_format: 'mp3' } }));
  assert.equal(p.get('sonos-enabled').checked, false);
  p.sandbox.fetch = async () => ({ ok: true, json: async () => ({ accepted: true }) });
  assert.equal(await p.sandbox.sendSonos({ action: 'enable', enabled: true }), true);
  assert.equal(p.get('sonos-enabled').checked, true, 'pending request shows as on');
  p.sandbox.renderSonos(snapshot({ config: { player_id: null, autoplay: false, enabled: true, buffer_preset: 'med', output_format: 'mp3' } }));
  assert.equal(p.get('sonos-action-status').textContent, 'Setting saved.');
});

test('the status line reports audio from the meter and hides history while recognition is off', async () => {
  const p = page();
  const state = { state: 'quiet', shazam_enabled: false, level_dbfs: -23.4, audio_present: true, rate_limited_until: null, now: null, history: [] };
  p.sandbox.fetch = async () => ({ json: async () => state });
  await p.sandbox.refresh();
  assert.equal(p.get('status').textContent, 'Song recognition is off.');
  assert.equal(p.get('sign-word').textContent, 'On air');
  assert.equal(p.get('sign-level').textContent, '\u221223.4');
  assert.equal(p.get('history-section').hidden, true);
  assert.equal(p.get('idle').hidden, true);
  state.audio_present = false; state.level_dbfs = -75; state.shazam_enabled = true;
  await p.sandbox.refresh();
  assert.equal(p.get('status').textContent, 'Song recognition: quiet');
  assert.equal(p.get('sign-word').textContent, 'Standing by');
  assert.equal(p.get('history-section').hidden, false);
});

test('the system page renders firmware, slots, memory, capture, listeners and network as text with units', () => {
  const p = page('system');
  const metrics = {
    build_elf_sha256: '9f0c4899a33fa045' + 'a'.repeat(48), boot_token: '8dabe006' + 'b'.repeat(24), served_device_us: 3_725_000_000,
    settings: { active_format: 'mp3', recognition_enabled: false }, main_stack_free_bytes: 9000, recognizer_stack_free_bytes: 20480, http_stack_free_bytes: 5120,
    capture: { read_frames: 12345678, queue_overflows: 8, software_dropped_frames: 0, read_errors: 0, restarts: 0, discontinuities: 0,
      internal_free: 24231, internal_largest: 22528, internal_min_sum: 20000, psram_free: 2728872, psram_largest: 2359296 },
    encoder: { encoded_frames: 416, resets: 0, encode_max_us: 30805 },
    listeners: [{ state: 'writing', media_age_us: 52445, skips: 1, frames_skipped: 180 }, { state: 'idle' }],
    listener_loss: { metrics_stack_free_bytes: 1832 },
    last_listener_departure: { listener_stack_free_bytes: 1964, stats: { elapsed_us: 569617, frames_sent: 52, skips: 0 } },
    network: { generation: 2, connected: true, disconnects: 0 },
  };
  const ota = { running: 'ota_1', boot: 'ota_1', running_state: 'pending_verify', validated: false, enabled: true, setting: 'on', update_slot: 'ota_0', update_slot_bytes: 2031616 };
  p.sandbox.renderSystem(metrics, ota, { gain_db: 24, max_db: 24, step_db: 3 });
  assert.equal(p.get('system-image').textContent, '9f0c4899a33fa045…');
  assert.equal(p.get('system-uptime').textContent, '1 h 2 min');
  assert.match(p.get('system-slot').textContent, /^ota_1 \(pending verify\); next update goes to ota_0, 1984\.0 KB$/);
  assert.match(p.get('system-ota').textContent, /^on: /);
  assert.equal(p.get('system-gain').textContent, '24 dB (0 to 24 in 3 dB steps)');
  assert.equal(p.get('system-format').textContent, 'MP3, recognition off');
  assert.equal(p.get('system-internal').textContent, '23.7 KB free, largest block 22.0 KB, window low 19.5 KB');
  assert.equal(p.get('system-stacks').textContent, 'main 9000 B · recognizer 20480 B · http 5120 B · metrics 1832 B · listener 1964 B');
  assert.equal(p.get('system-faults').textContent, '8 queue overflows · 0 dropped · 0 read errors · 0 restarts · 0 discontinuities');
  assert.equal(p.get('system-encoder').textContent, '416 frames this window · 0 resets · worst block 30.8 ms');
  assert.equal(p.get('system-listeners').children.length, 2);
  assert.equal(p.get('system-listeners').children[0].textContent, 'slot 1: writing · 52 ms behind live · 1 skips (180 frames)');
  assert.equal(p.get('system-listeners').children[1].textContent, 'slot 2: idle');
  assert.equal(p.get('system-departure').textContent, 'last departure: 0.6 s connected, 52 frames sent, 0 skips');
  assert.equal(p.get('system-network').textContent, 'connected · generation 2 · 0 disconnects since boot');
  // Missing endpoints degrade to question marks, never throw.
  p.sandbox.renderSystem({}, null, null);
  assert.equal(p.get('system-slot').textContent, '?');
  assert.equal(p.get('system-stacks').textContent, 'not reported yet');
});

test('the system page adds what the last lookup left of internal RAM once one has run', () => {
  const p = page('system');
  const metrics = { capture: { internal_free: 24231, internal_largest: 22528, internal_min_sum: 20000 },
    recognizer_lookups: 3, recognizer_internal_low_bytes: 30720, recognizer_internal_largest_bytes: 28672 };
  p.sandbox.renderSystem(metrics, null, null);
  assert.equal(p.get('system-internal').textContent,
    '23.7 KB free, largest block 22.0 KB, window low 19.5 KB; 3 lookups, the last left a low of 30.0 KB and a largest block of 28.0 KB');
  p.sandbox.renderSystem({ ...metrics, recognizer_lookups: null }, null, null);
  assert.equal(p.get('system-internal').textContent, '23.7 KB free, largest block 22.0 KB, window low 19.5 KB');
});

const health = (overrides = {}) => ({ mode: 'normal', boot_count: 7, consecutive_failures: 0, last_reset: 'software',
  last_failure: 'encoder_terminal', healthy_for_s: 412, capture: 'ok', encoder: 'healthy', network: 'up', ...overrides });

test('the system page shows the health record as text and keeps the safe-mode notice hidden in normal mode', () => {
  const p = page('system');
  p.sandbox.renderHealth(health());
  assert.equal(p.get('system-safe').hidden, true);
  assert.equal(p.get('system-mode').textContent, 'normal');
  assert.equal(p.get('system-boots').textContent, '7 since power-on · 0 failed in a row');
  assert.equal(p.get('system-last-reset').textContent, 'software');
  assert.equal(p.get('system-last-failure').textContent, 'encoder terminal');
  assert.equal(p.get('system-healthy').textContent, '6 min 52 s');
  assert.equal(p.get('system-subsystems').textContent, 'capture ok · encoder healthy · network up');
  p.sandbox.renderHealth(health({ last_failure: null, last_reset: 'power_on', boot_count: 1, healthy_for_s: 0 }));
  assert.equal(p.get('system-last-failure').textContent, 'none');
  assert.equal(p.get('system-last-reset').textContent, 'power on');
  // A board without the endpoint degrades to question marks, never throws.
  p.sandbox.renderHealth(null);
  assert.equal(p.get('system-mode').textContent, '?');
  assert.equal(p.get('system-safe').hidden, true);
});

test('safe mode leads with the failure and offers Resume', () => {
  const p = page('system');
  p.sandbox.renderHealth(health({ mode: 'safe', consecutive_failures: 3, last_reset: 'task_wdt', last_failure: 'capture_stalled',
    healthy_for_s: 0, capture: 'off', encoder: 'off' }));
  assert.equal(p.get('system-safe').hidden, false);
  assert.match(p.get('system-safe-reason').textContent, /^Normal operation stopped after 3 failed boots in a row\. Last failure: capture stalled; last reset: task wdt\./);
  assert.equal(p.get('system-resume').disabled, false);
  assert.equal(p.get('system-mode').textContent, 'safe');
  assert.equal(p.get('system-subsystems').textContent, 'capture off · encoder off · network up');
  const html = fs.readFileSync('firmware/src/system.html', 'utf8');
  assert.ok(html.indexOf('id="system-safe"') < html.indexOf('id="system-firmware-heading"'), 'the notice comes before the facts');
});

test('Resume posts the action once and reports the restart or the refusal', async () => {
  const p = page('system');
  p.sandbox.renderHealth(health({ mode: 'safe', consecutive_failures: 3 }));
  const requests = [];
  p.sandbox.fetch = async (url, options) => { requests.push([url, options.method, options.body]); return { ok: true, json: async () => ({ accepted: true }) }; };
  await p.sandbox.sendResume();
  assert.deepEqual(requests, [['/api/health', 'POST', '{"action":"resume"}']]);
  assert.equal(p.get('system-resume').disabled, true);
  assert.match(p.get('system-resume-status').textContent, /^Restarting/);
  await p.sandbox.sendResume();
  assert.equal(requests.length, 1, 'a disabled button sends nothing');
  // Still in safe mode on the next poll: the request stays pending.
  p.sandbox.renderHealth(health({ mode: 'safe', consecutive_failures: 3 }));
  assert.equal(p.get('system-resume').disabled, true);
  // Back in normal mode: the notice goes and the button is ready for another day.
  p.sandbox.renderHealth(health({ consecutive_failures: 2 }));
  assert.equal(p.get('system-safe').hidden, true);
  assert.equal(p.get('system-resume').disabled, false);
  assert.equal(p.get('system-resume-status').textContent, '');

  const refused = page('system');
  refused.sandbox.renderHealth(health({ mode: 'safe', consecutive_failures: 3 }));
  refused.sandbox.fetch = async () => ({ ok: false, json: async () => ({ error: 'Invalid health action' }) });
  await refused.sandbox.sendResume();
  assert.equal(refused.get('system-resume-status').textContent, 'Invalid health action');
  assert.equal(refused.get('system-resume').disabled, false);
});

test('the system page says whether updates are on, off or not chosen, that USB changes it, and never a token', () => {
  const slot = { running: 'ota_0', boot: 'ota_0', running_state: 'valid', validated: true, update_slot: 'ota_1', update_slot_bytes: 2031616 };
  const shown = (ota) => {
    const p = page('system');
    p.sandbox.renderSystem({}, ota, null);
    return p.get('system-ota').textContent;
  };
  const on = shown({ ...slot, enabled: true, setting: 'on' });
  const off = shown({ ...slot, enabled: false, setting: 'off' });
  const undecided = shown({ ...slot, enabled: false, setting: 'undecided' });
  assert.match(on, /^on: /);
  assert.match(off, /^off: /);
  assert.match(undecided, /^not chosen yet: /);
  for (const text of [on, off, undecided]) {
    assert.match(text, /over USB/);
    assert.match(text, /scripts\/improv-serial updates (on|off)/);
    assert.doesNotMatch(text, /cfg\.toml|firmware build|build file/);
  }
  // Updates on but nowhere to write: say so instead of promising an update.
  assert.match(shown({ ...slot, enabled: false, setting: 'on' }), /^on, but this board has no second slot/);
  assert.equal(shown(null), '?');
  // The page shows the setting's word only. Whatever else the answer holds is not rendered.
  const leaked = shown({ ...slot, enabled: true, setting: 'on', token: '00112233445566778899aabbccddeeff' });
  assert.doesNotMatch(leaked, /00112233/);
  // An answer without a known setting is shown as unknown, not as a guess.
  assert.equal(shown({ ...slot, enabled: true }), '?');
  assert.equal(shown({ ...slot, enabled: true, setting: 'toString' }), '?');
  // Browsers older than Object.hasOwn must still render the page.
  assert.doesNotMatch(fs.readFileSync('firmware/src/app.js', 'utf8'), /Object\.hasOwn\(/);
  const html = fs.readFileSync('firmware/src/system.html', 'utf8');
  assert.doesNotMatch(html + fs.readFileSync('firmware/src/app.js', 'utf8'), /in this firmware build|with the token\)/);
});

test('the system page refresh works in safe mode, where only health and updates answer', async () => {
  const p = page('system');
  const answers = { '/api/health': health({ mode: 'safe', consecutive_failures: 3 }),
    '/api/ota': { running: 'ota_0', boot: 'ota_0', running_state: 'valid', validated: true, enabled: true, update_slot: 'ota_1', update_slot_bytes: 2031616 } };
  p.sandbox.fetch = async (url) => (answers[url] ? { ok: true, json: async () => answers[url] } : { ok: false, json: async () => ({}) });
  await p.sandbox.refreshSystem();
  assert.match(p.get('system-status').textContent, /^updated /);
  assert.equal(p.get('system-safe').hidden, false);
  assert.match(p.get('system-slot').textContent, /^ota_0 \(valid, validated\)/);
  assert.equal(p.get('system-image').textContent, '?');
  // In normal mode a missing metrics answer is still an unreachable board, as before.
  answers['/api/health'] = health();
  await p.sandbox.refreshSystem();
  assert.equal(p.get('system-status').textContent, 'board unreachable, retrying…');
  assert.equal(p.get('system-mode').textContent, 'normal');
});

const sendspin = (overrides = {}) => ({ enabled: false, unpaired_access: true, state: 'off', detail: null, paired_servers: 0, session: null, ...overrides });
const session = (overrides = {}) => ({ paired: true, playback: true, source: true, streaming: false, synced: true, ...overrides });
const answer = (body, ok = true) => ({ ok, json: async () => body });

test('the pages carry the Music Assistant controls, disabled in the markup until the board answers', () => {
  const settings = fs.readFileSync('firmware/src/settings.html', 'utf8');
  assert.match(settings, /<h2 id="set-ma">Music Assistant<\/h2>/);
  assert.match(settings, /<label><input id="sendspin-enabled" type="checkbox" disabled> Offer LINE IN to Music Assistant<\/label>/);
  assert.match(settings, /<label><input id="sendspin-unpaired" type="checkbox" disabled> Allow without pairing<\/label>/);
  assert.match(settings, /id="sendspin-status" role="status"/);
  assert.match(settings, /class="error" id="sendspin-error" role="status"/);
  assert.match(settings, /Off by default\./);
  assert.doesNotMatch(settings, /token/i);
  const system = fs.readFileSync('firmware/src/system.html', 'utf8');
  assert.match(system, /<h2 id="system-sendspin-heading">Music Assistant<\/h2>/);
  for (const id of ['state', 'paired', 'session']) assert.match(system, new RegExp(`<dd id="system-sendspin-${id}"></dd>`));
  assert.match(system, /<a href="\/api\/sendspin">\/api\/sendspin<\/a>/);
});

test('the Music Assistant switches stay disabled until the first answer, then show what the board reports', async () => {
  const p = page('settings');
  const controls = ['sendspin-enabled', 'sendspin-unpaired'].map((id) => p.get(id));
  for (const control of controls) control.disabled = true;
  const urls = [];
  p.sandbox.fetch = async (url) => { urls.push(url); return answer({}, false); };
  await p.sandbox.refreshSendspin();
  assert.deepEqual(urls, ['/api/sendspin']);
  assert.deepEqual(controls.map((c) => c.disabled), [true, true]);
  p.sandbox.fetch = async () => answer(sendspin({ enabled: true, unpaired_access: false, state: 'listening' }));
  await p.sandbox.refreshSendspin();
  assert.deepEqual(controls.map((c) => c.disabled), [false, false]);
  assert.deepEqual(controls.map((c) => c.checked), [true, false]);
  assert.equal(p.get('sendspin-status').textContent, 'waiting for Music Assistant');
  // A board that stops answering takes the switches away again and says so.
  p.sandbox.fetch = async () => { throw new Error('offline'); };
  await p.sandbox.refreshSendspin();
  assert.deepEqual(controls.map((c) => c.disabled), [true, true]);
  assert.equal(p.get('sendspin-status').textContent, 'no answer, retrying…');
});

test('pairing stays editable while the Music Assistant input is off, as Sonos autoplay does', () => {
  const p = page('settings');
  p.sandbox.renderSendspin(sendspin({ enabled: false, unpaired_access: true }));
  assert.equal(p.get('sendspin-enabled').checked, false);
  assert.equal(p.get('sendspin-unpaired').checked, true);
  assert.equal(p.get('sendspin-unpaired').disabled, false);
  assert.equal(p.get('sendspin-status').textContent, 'off');
});

test('turning the Music Assistant input on posts only that field and shows the returned state', async () => {
  const p = page('settings');
  p.sandbox.renderSendspin(sendspin());
  const requests = [];
  let respond;
  p.sandbox.fetch = (url, options) => { requests.push([url, options.method, options.body]); return new Promise((resolve) => { respond = resolve; }); };
  p.get('sendspin-enabled').checked = true;
  const sent = p.get('sendspin-enabled').listeners.change();
  assert.deepEqual(requests, [['/api/sendspin', 'POST', '{"enabled":true}']]);
  assert.equal(p.get('sendspin-enabled').disabled, true, 'disabled while the request is in flight');
  // A poll must not start, and a second change must not send, while the request is in flight.
  await p.sandbox.refreshSendspin();
  await p.sandbox.sendSendspin({ enabled: false });
  assert.equal(requests.length, 1);
  respond(answer(sendspin({ enabled: true, state: 'listening' })));
  await sent;
  assert.equal(p.get('sendspin-enabled').checked, true);
  assert.equal(p.get('sendspin-enabled').disabled, false);
  assert.equal(p.get('sendspin-status').textContent, 'waiting for Music Assistant');
  assert.equal(p.get('sendspin-error').textContent, '');
});

test('requiring pairing posts only that field, and an older poll cannot undo the answer', async () => {
  const p = page('settings');
  p.sandbox.renderSendspin(sendspin({ enabled: true, state: 'listening' }));
  let poll;
  p.sandbox.fetch = () => new Promise((resolve) => { poll = resolve; });
  const polled = p.sandbox.refreshSendspin();
  const requests = [];
  p.sandbox.fetch = async (url, options) => { requests.push([url, options.method, options.body]); return answer(sendspin({ enabled: true, unpaired_access: false, state: 'listening' })); };
  p.get('sendspin-unpaired').checked = false;
  await p.get('sendspin-unpaired').listeners.change();
  assert.deepEqual(requests, [['/api/sendspin', 'POST', '{"unpaired_access":false}']]);
  assert.equal(p.get('sendspin-unpaired').checked, false);
  poll(answer(sendspin({ enabled: true, unpaired_access: true, state: 'listening' })));
  await polled;
  assert.equal(p.get('sendspin-unpaired').checked, false);
});

test('a refused Music Assistant change restores the switch and shows the board\'s error', async () => {
  const p = page('settings');
  p.sandbox.renderSendspin(sendspin());
  p.sandbox.fetch = async () => answer({ error: 'Settings store full' }, false);
  p.get('sendspin-enabled').checked = true;
  await p.get('sendspin-enabled').listeners.change();
  assert.equal(p.get('sendspin-enabled').checked, false);
  assert.equal(p.get('sendspin-enabled').disabled, false);
  assert.equal(p.get('sendspin-error').textContent, 'Settings store full');
  assert.equal(p.get('sendspin-status').textContent, 'off');
  // A poll leaves the error in place; the next accepted change clears it.
  p.sandbox.renderSendspin(sendspin());
  assert.equal(p.get('sendspin-error').textContent, 'Settings store full');
  p.sandbox.fetch = async () => answer(sendspin({ enabled: true, state: 'listening' }));
  await p.sandbox.sendSendspin({ enabled: true });
  assert.equal(p.get('sendspin-error').textContent, '');
  // No answer at all still restores the switch and says something.
  p.sandbox.fetch = async () => { throw new Error(''); };
  p.get('sendspin-enabled').checked = false;
  await p.get('sendspin-enabled').listeners.change();
  assert.equal(p.get('sendspin-enabled').checked, true);
  assert.equal(p.get('sendspin-error').textContent, 'Music Assistant request failed.');
});

test('every Music Assistant state reads in plain words', () => {
  const p = page('settings');
  const shown = (status) => { p.sandbox.renderSendspin(sendspin({ enabled: true, ...status })); return p.get('sendspin-status').textContent; };
  assert.equal(shown({ enabled: false, state: 'off' }), 'off');
  assert.equal(shown({ state: 'listening' }), 'waiting for Music Assistant');
  assert.equal(shown({ state: 'connecting', session: session({ source: false }) }), 'connecting');
  assert.equal(shown({ state: 'connected', session: session() }), 'connected, waiting for Music Assistant to start it');
  assert.equal(shown({ state: 'connected', session: session({ source: false }) }), 'connected, not yet approved in Music Assistant');
  assert.equal(shown({ state: 'streaming', session: session({ streaming: true }) }), 'sending audio');
  assert.equal(shown({ state: 'fault', detail: 'port 8927 in use' }), 'cannot run: port 8927 in use');
  assert.equal(shown({ state: 'fault', detail: null }), 'cannot run');
  // A state this page does not know is shown as unknown, not as a guess.
  assert.equal(shown({ state: 'toString' }), '?');
});

test('the system page shows the Music Assistant state, pairings and session as text', () => {
  const p = page('system');
  const shown = (status) => { p.sandbox.renderSendspin(status); return ['state', 'paired', 'session'].map((id) => p.get(`system-sendspin-${id}`).textContent); };
  assert.deepEqual(shown(sendspin()), ['off', '0', 'none']);
  assert.deepEqual(shown(sendspin({ enabled: true, state: 'streaming', paired_servers: 2, session: session({ streaming: true }) })), ['sending audio', '2', 'paired, sending audio']);
  assert.deepEqual(shown(sendspin({ enabled: true, state: 'connected', session: session({ paired: false }) })), ['connected, waiting for Music Assistant to start it', '0', 'unpaired access, connected']);
  assert.deepEqual(shown(sendspin({ enabled: true, state: 'connected', paired_servers: 1, session: session({ source: false }) })),
    ['connected, not yet approved in Music Assistant', '1', 'paired, not yet approved']);
  assert.deepEqual(shown(null), ['?', '?', '?']);
});

test('the system page refresh reads /api/sendspin and survives a board without it', async () => {
  const p = page('system');
  const answers = { '/api/health': health(), '/api/metrics': {}, '/api/sendspin': sendspin({ enabled: true, state: 'listening', paired_servers: 1 }) };
  p.sandbox.fetch = async (url) => (answers[url] ? answer(answers[url]) : answer({}, false));
  await p.sandbox.refreshSystem();
  assert.match(p.get('system-status').textContent, /^updated /);
  assert.equal(p.get('system-sendspin-state').textContent, 'waiting for Music Assistant');
  assert.equal(p.get('system-sendspin-paired').textContent, '1');
  assert.equal(p.get('system-sendspin-session').textContent, 'none');
  // Safe mode serves no such route: the facts read unknown and the rest of the page still updates.
  delete answers['/api/sendspin'];
  delete answers['/api/metrics'];
  answers['/api/health'] = health({ mode: 'safe', consecutive_failures: 3 });
  await p.sandbox.refreshSystem();
  assert.match(p.get('system-status').textContent, /^updated /);
  assert.equal(p.get('system-sendspin-state').textContent, '?');
  assert.equal(p.get('system-mode').textContent, 'safe');
});
