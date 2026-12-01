# Wi-Fi setup over USB

The board gets its Wi-Fi settings over its USB serial port, with Improv Serial. Nothing about
Wi-Fi is compiled into the firmware. This page says how to set a board up, how to repair one
whose network stopped working, and what the board does in each case. The same port carries
the choice about over-the-air updates: see "Over-the-air updates" below.

No board has run this code yet. The hardware checks are at the end.

## Set up a board

Use the micro-USB port marked UART. A browser installer comes later (plan Task 6); until then
use the host tool.

1. Put the network name on line 1 of a file and the password on line 2. Leave line 2 out for
   an open network. Run `chmod 600` on the file.
2. Run `scripts/improv-serial provision --port /dev/ttyUSB0 --credentials-file FILE`.
3. The tool prints `provisioned url=http://<address>`. Open that address.

`IMPROV_SSID` and `IMPROV_PASSWORD` in the environment work in place of the file. The tool
never takes credentials as arguments and never prints them.

Other commands: `state`, `info`, `scan` and `updates`. `scripts/improv-serial --help` lists
the options.

**Opening the port resets this board.** Its USB bridge pulses the reset line. Every command
therefore waits for the boot before it asks anything. Do not run the tool during an audio
test.

The network must be 2.4 GHz, open or WPA2-Personal.

## What the board does

| Board | Behaviour |
| --- | --- |
| No stored settings | Setup mode. Wi-Fi radio on for trials and scans, Improv Serial on the UART. No codec, capture, stream, Sonos or recognizer. It waits as long as it takes. |
| Stored settings that work | Joins the network, then starts the runtime. Improv Serial keeps answering. |
| Stored settings that stopped working | Waits 15 s for the network, then starts the runtime offline and retries every 5 s. Improv Serial answers the whole time. After 10 minutes without an address the supervisor restarts the board; that restart is not counted as a failure. |
| Repeated failed boots (safe mode) | Setup first if no settings are stored. Then safe mode: Wi-Fi, mDNS, the System page, updates (if they are on) and Improv Serial. |

New settings are tried before they replace anything. The board saves them only after it has
joined the network and holds an address. A wrong password leaves the old settings in place and
the client reads "unable to connect".

**Changing settings on a running board restarts it.** The runtime cannot lend its radio to a
trial. The board answers "provisioning", keeps the new settings in memory that survives a
restart, restarts, tries them once, and reports the result. This takes about 10 s for a good
password and up to about 25 s for a bad one. If power is lost during that restart, the new
settings are gone and the old ones still apply: send them again.

`GET /api/health` reports `"provisioned": true` or `false`, and `"mode": "setup"` while the
board waits without settings. Improv Serial's "current state" reports the same fact.

## Over-the-air updates

The person who holds the USB cable chooses whether the board accepts firmware over the network.
Each board has its own update token. No token is shared between boards, and a public image
holds none.

| Setting | Meaning |
| --- | --- |
| `undecided` | Nobody has chosen. The board refuses uploads. |
| `off` | The board refuses uploads. |
| `on` | `POST /api/ota` needs the board's token in the `X-Ota-Token` header. |

The commands:

- `scripts/improv-serial updates show` prints `updates=undecided`, `updates=off` or `updates=on`.
  It never prints a token.
- `scripts/improv-serial updates on --token-file PATH` turns updates on. The board makes a new
  random token and returns it once. The tool writes it to PATH with mode 600 and prints
  `updates=on token_file=PATH`. It never prints the token. PATH must not exist; `--force`
  replaces it.
- `scripts/improv-serial updates off` turns updates off. The board forgets its token.
- `scripts/ota-push HOST IMAGE --token-file PATH` pushes an image with that token.

What to know:

- **Turning updates on always makes a new token.** The earlier token stops working at once. If
  you lose the token file, run `updates on` again.
- **The token is shown once.** If the tool reports that the token was not saved, or that the
  setting may have changed, run `updates show` and then `updates on` again.
- **No restart.** The commands work in setup mode, in the runtime and in safe mode. The board
  writes one short record to flash, as it does for the input gain.
- **An upload that has begun finishes.** `updates off` refuses the next upload.
- **Only USB changes the setting.** No HTTP request can change it or read the token.
  `GET /api/ota` reports `"setting"` (`undecided`, `off` or `on`) and `"enabled"`. The System
  page shows the same words.
- **Keep the token file off the command line.** `scripts/ota-push` reads the token from
  `--token-file`, else from `OTA_TOKEN`, else from `ota_token` in `firmware/cfg.toml`. It takes
  no token argument and prints none.

Opening the port with the host tool resets this board (see above). The commands themselves
restart nothing: a client that opens the port without a reset, such as the browser installer,
changes the setting on a running board.

**A UART capture taken while `updates on` runs holds the token.** The reply travels on the
same wire as the log. Log lines never hold it.

### Boards built at the workstation

A build with `ota_token` set in `firmware/cfg.toml` seeds its board. A board with no stored
update setting adopts that token on its first boot and stores it. So a board that ran earlier
firmware, which compiled the token in, keeps taking `scripts/ota-push HOST IMAGE` with the
same token and no USB step.

After that first boot the stored setting is the only authority. A later build's `ota_token`
is ignored, whether it differs or is empty. `updates off` and `updates on` over USB replace an
adopted token like any other.

An adopted token may be any text of up to 1024 bytes without control characters (a tab is
allowed). A token the
board makes is 32 lowercase hexadecimal characters from 16 random bytes.

### Where the setting lives

One record: NVS namespace `ota_setup`, key `config`, a string of hexadecimal text, written by
the same no-erase path as the Wi-Fi record. A stored value that is not a valid record reads as
`undecided`, with a warning in the log; the boot goes on. Such a board adopts no build token:
the value may be a choice that this firmware cannot read. Set it over USB. The same holds if
the namespace cannot be opened. NVS is not encrypted on this board:
someone with the board can read the token. The token travels over plain HTTP on the local
network.

The two commands are this firmware's own. Their ids are `0xE0` (read) and `0xE1` (set), far
from the ids the Improv standard uses (`0x01` to `0x07`). A standard Improv client never sends
them and sees no change. `core/src/improv.rs` gives the byte layouts.

## The board's name

Each board is `esp-shazam-<its station MAC address in lowercase hex>`, for example
`esp-shazam-a1b2c3d4e5f6.local`. `scripts/improv-serial info` prints the name. The setup reply
carries the address as a plain IP URL, so setup does not depend on mDNS.

`esp-shazam.local` no longer exists. Scripts that default to it need the board's address or
its new name as their HOST argument.

## Moving an existing board to this firmware

A board that ran a firmware with compiled-in Wi-Fi settings can take this firmware over the
air: `scripts/ota-push HOST IMAGE`. No USB step is needed.

- The earlier firmware left its network name and password in the Wi-Fi driver's own storage.
  On its first boot without a stored record, this firmware tries them once. If they connect,
  it saves them as the stored record. The next boot removes the driver's copy.
- If they do not connect, or the driver holds none, an image that arrived over the air
  restarts at once. It is still pending, so the bootloader returns to the earlier image and
  the board comes back on its old network.
- A board flashed over USB has no pending image. Without settings that connect it waits for
  `scripts/improv-serial provision`.

Delete `wifi_ssid`, `wifi_pass` and `hostname` from your `firmware/cfg.toml`. The build
ignores them, but they no longer belong there.

The Wi-Fi driver no longer saves settings of its own. On its first boot this firmware
replaces the old driver-saved copy with an empty one.

The firmware's own log never prints a network name or a password. ESP-IDF's Wi-Fi library
does print the network name on the UART at every connection (`wifi:connected with <name>`),
trials included; it did so before this change too. It never prints the password.

## Where the settings live

One record: NVS namespace `wifi_setup`, key `config`, a string of hexadecimal text. The write
never erases first. A rejected write keeps the old record. A restart during a write leaves the
old record or the whole new one. `firmware/src/wifi_config.rs` cites the ESP-IDF source this
rests on. NVS is not encrypted on this board: someone with the board can read the password.
Access to the USB port is authority to change the Wi-Fi settings.

## The serial line

- 115200 baud, on the console UART, shared with the log.
- Each reply is a newline, the frame, a newline, written in one piece. Log lines never split
  a frame. `firmware/src/serial.rs` says why and what the limit is.
- Log lines end in `\n` since this firmware. They ended in `\r\n` before. Lines from the ROM
  and the bootloader still end in `\r\n`.

## Hardware checks still to run

None of this has run on a board. Plan Task 7 owns the full acceptance; the short list:

1. `scripts/flash --example provisioning-store --monitor` ends with `RESULT PASS`.
2. A fresh board answers `scripts/improv-serial state` with `state=ready`, and
   `curl http://<address>/api/health` shows `"provisioned":true` after `provision`.
3. A wrong password reports "unable to connect" and the board still joins the old network.
4. With the access point off, `state` answers `state=provisioned` with no address, during
   the first 15 s and after.
5. `provision` on a running board restarts it once and reports the new address.
6. The System page still shows a pending over-the-air image as pending while the board waits
   in setup mode.

The update choice has not run on a board either:

7. A board on earlier firmware takes this firmware with `scripts/ota-push HOST IMAGE` and no
   USB. Afterwards `GET /api/ota` shows `"setting":"on"` and a second push with the same token
   works.
8. `scripts/improv-serial updates off`, then a push: the tool stops before the upload with
   "updates are off".
9. `scripts/improv-serial updates on --token-file PATH`, then a push with the old token fails
   with 401 and a push with `--token-file PATH` works.
10. A UART log of a boot and a push holds neither token.
