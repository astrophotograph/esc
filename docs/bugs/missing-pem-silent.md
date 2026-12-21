# A telescope that wants a key, and no key configured

Checked 2026-12-20 against a scripted mock (`src-tauri/tests/unauthenticated.rs`).
Not checked against a telescope.

## What was feared

Firmware 7.18 and later only serves a control connection that has completed a
signed handshake. With no interop key (`SEESTAR_INTEROP_PEM`, or the setting),
the worry was a connection that looks healthy and ignores every command, all
night.

## What happens today

That no longer happens. `scopinator-seestar` 0.10 asks for a challenge
(`get_verify_str`), and when the telescope gives one and then stays silent to
a marked request, the connection fails at once:

- `connect_telescope` fails after about 3 seconds with code `device` and
  `Connection timeout: this telescope's firmware requires client
  verification: configure an interop key (SeestarConfig::interop_key)`.
  On the web API that is HTTP 500 with the same text in `error`.
- No command is sent after the failed handshake.
- A later `goto_target` or `imaging_start` answers `not_connected`; nothing
  reaches the telescope.
- `get_telescope_status` answers `connected: false`.

So the person is told, in the answer to Connect, that a key is needed.

## What was still wrong

1. **The telescope stays marked "connecting".** `connect_telescope` sets the
   entry to `Connecting` before it tries and does not set it back when the
   attempt fails (`src-tauri/src/core/connection.rs`). This is so for every
   failed connect, not only this one. A second attempt is not blocked, and the
   status poll says `connected: false`, so the harm is a telescope list that
   shows "connecting" for ever. The test pins it.
2. **The message names a library setting.** "configure an interop key
   (SeestarConfig::interop_key)" does not say where in ESC the key goes.
3. **The status has no reason.** `connected: false` looks the same for "off",
   "out of range" and "needs a key". Only the answer to Connect carries it.
4. **The log line before the attempt is a warning** ("no interop PEM
   configured — commands will fail on firmware 7.18+") and nothing more.

## A different case that still looks connected

A relay or simulator that swallows `get_verify_str` is taken for old firmware
(the library says so in its log). If it then answers nothing, the connect
succeeds and the first status poll marks it disconnected
(`src-tauri/tests/status_lifecycle.rs`). A telescope that answers every
request with an error is shown as connected with every field empty.

## Fixed 2026-12-20

- Points 1 and 2. A failed connect now sets the entry to `Error(reason)`, so
  the streams answer with the reason and not "still connecting". The reason
  for a missing key reads: "This telescope's firmware needs an interop key
  and none is configured. Set the Seestar Interop PEM path in Settings (or
  SEESTAR_INTEROP_PEM) and connect again."

## Still open

- Point 3: the status carries no reason for `connected: false`.
- Point 4: the warning in the log before the attempt.
