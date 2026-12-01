# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Confirmed by Doctor Biz on 2026-11-30.

- **The owner.** The person who set the board up, at home or in an office. They open the page now and then from a phone or a laptop on the same network: to see what is playing, to start or stop the Sonos, to change a setting.
- **Public installers.** People who flashed the board from the web installer. They have no help from us, so the page must explain itself.

## Product Purpose

Linecast is a small board that takes an analog source on its 3.5 mm LINE IN (a turntable, a tape deck, a phone) and puts it on the network. It streams the audio as FLAC or MP3 to any player that takes a URL, plays it on a Sonos speaker, and names the song with Shazam. Success is a record that plays in another room without anyone thinking about the board.

## Positioning

The whole product is one board the size of a playing card. There is no app, no account and no server: the board serves its own page, its own stream and its own setup.

## Operating Context

- The page is served by the ESP32 itself, over plain HTTP on the local network, at the board's address or at `linecast-<MAC>.local`.
- Three pages exist: Playback (`/`), Settings (`/settings`) and System (`/system`).
- The board has one HTTP worker and little RAM. Pages poll JSON endpoints (`/api/state`, `/api/sonos`, `/api/health`, `/api/ota`).
- Wi-Fi and the update choice are set over USB, not on the page.
- After repeated failures the board serves only the System page (safe mode).

## Capabilities and Constraints

- Shows the current song (title, artist, album, cover art, Shazam link), the input level, and a history of recent songs. Recognition can be switched off in a build; the page must still make sense then.
- Plays the stream in the browser and gives its URL.
- Sonos: discover, choose a destination, play, stop; format (FLAC or MP3), start-up buffer, automatic playback, input gain.
- System: health, restart history, memory and capture counters, and the update setting. The page has no upload control; updates are pushed with `scripts/ota-push`.
- The page may load assets from the internet (confirmed 2026-11-30). It must stay usable when they do not load.
- Every byte of HTML, CSS and JavaScript lives in the firmware image, which is 82 % of its flash slot. Keep the pages small.
- Song fields are written as text, never as HTML.

## Brand Commitments

- The product name is **Linecast** (Doctor Biz, 2026-11-30): on the pages, in the board's network name (`linecast-<MAC>.local`), in what it reports over USB and in the stream's name. The repository, the crates and the firmware file are still called `esp-shazam`; renaming those is not decided.
- No logo or other brand asset exists.

## Evidence on Hand

- Real pages: `firmware/src/index.html`, `settings.html`, `system.html`, `style.css`, `app.js`.
- Real behaviour tests: `test/sonos-web.test.cjs`.
- Two running boards. No screenshots, testimonials or marketing copy exist; do not invent any.

## Product Principles

1. The music comes first: what is playing and whether it is reaching the speaker.
2. The page explains itself to someone who has never seen it.
3. The board is honest about its state, including when it is degraded.
4. Nothing on the page costs the audio path anything.
