---
version: 1
slug: "firmware-src-index-html"
primary_target: "firmware/src/index.html"
related_targets: ["firmware/src/settings.html","firmware/src/system.html"]
---

# Surface brief: the board's web pages (Playback, Settings, System)

Scope: `firmware/src/index.html`, `settings.html`, `system.html`, `style.css`, `app.js`. Visitor mode: Operate.

Audience and job: the owner, and people who installed from the public page, on a phone or laptop on the same network. In order: is sound getting through, play it somewhere, what is the song. Wrong outcomes named by Doctor Biz: a toy or gadget page, a sales page, hidden technical detail.

Constraints: served by the ESP32; small files; element ids and text that `test/sonos-web.test.cjs` reads stay; the display face loads from the internet without blocking and the page works without it.

## Direction contract

THESIS: A studio door sign that tells the truth. The page opens on one plate whose colour is the answer to "is sound getting through"; it refuses the smart-home grid of equal status cards.

OWN-WORLD: Flat enamel sign plates on a painted wall. Wall #ECEDE6 (dark #111714), ink #16201B, plate green #1E4B3A, plate red #C3271D, amber #E5A01A. Condensed DIN-style caps (Barlow Condensed 600/700) for signs, headings, tabs and buttons; the system face for reading; tabular figures everywhere. Plates are flat with a 3px inset line, 6px corners, no glow, no gradient. A small square lamp marks each signal stage.

STORY: The visitor sees at once whether audio is arriving, follows the path line in, stream, Sonos to find where it stops, presses Play or opens the stream, and then reads the song.

FIRST VIEWPORT: Ink bar with A2STREAM and three tabs. Full-width sign plate: STANDING BY in green, ON AIR in red, NO ANSWER in amber; the level in dBFS at the right (under the word on a phone); a two-minute level line with the quiet threshold dashed; the status sentence. Under it one strip of three stages with lamps. Then Play on Sonos, with Play as the one filled button.

FORM: Broadcast studio signage, candidate 7 of 7 on the grounded list. Signature move: the sign plate. Motion: the plate and lamps change colour over 0.6 s ease-out; nothing else moves. seed:6af7d13fe793c9c6

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance

Unresolved: whether the board's network name and USB identity also become A2STREAM.
