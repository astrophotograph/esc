# Status shape drift: fields the frontend read and never got

Found while recording the contract corpus (`tests/contract/`), and fixed
since. This is the record of what was wrong and what was done.

## 1. Six status fields were never sent

The status poller (`src/hooks/useTelescopeStatusPoller.ts`) copied `alt`,
`az`, `tracking`, `slewing`, `parked` and `gainMode` from the answer to
`get_telescope_status` into the store. No backend sent them, and the
`telescope:status` event that was also meant to carry them has no emitter
(`emit_telescope_status` in `src-tauri/src/events.rs` has no caller), so in
the store they were always `undefined`.

What followed:

- `src/components/GotoProgressOverlay.tsx` reads `slewing`. Starting a goto
  sets it to true in the store, and the next status poll, at most two
  seconds later, overwrote it with `undefined`: the overlay then took the
  slew to be over and closed itself.
- `src/components/TelescopeHeader.tsx` shows `AUTO` for the gain when
  `gainMode` is `auto` and there is no gain value. It showed `--`.

What was done:

| Field       | Now                                                                                                |
| ----------- | -------------------------------------------------------------------------------------------------- |
| `slewing`   | the poller fills it from `isGoto`                                                                  |
| `tracking`  | the poller fills it from `isTracking`                                                              |
| `parked`    | sent by the backend: the view state is `Parked` or `Parking`                                       |
| `gainMode`  | sent by the backend: `manual` with a gain; `auto` with none and `manual_exp` false; otherwise null |
| `alt`, `az` | no longer read. Nothing sends them and nothing shows them.                                         |

The overlay also ignores a "not slewing" status for the first five seconds:
a status read just before the mount starts to move would otherwise close it.

## 2. A telescope that is known but not connected

The desktop answered with a status whose `connected` is `false`; the web
server answered HTTP 400 `Telescope not connected`. The poller sets
`connected` only from an answer, so in the browser a telescope that dropped
off kept showing as connected, with its last temperature, battery and
position.

Both backends now call one function, `telescope_status` in
`src-tauri/src/telescope/status.rs`, and answer `connected: false`. The web
server also gained the desktop's probe: a telescope marked disconnected that
still has a client is asked for its view state once, and marked connected
again if it answers.

One difference is kept on purpose. When every status command fails, the
desktop marks the telescope disconnected; the web server answers
`connected: false` and leaves the entry alone, because its streams refuse a
telescope marked disconnected and nothing may be polling the status to bring
it back. That branch has no test: the mock telescope cannot go silent.

## 3. An unknown telescope

Both fail, and now with the same words, `Telescope not found`.

## Where this is pinned

- `tests/contract/get_telescope_status.json`: the recorded answers.
- `tests/contract/allowed-differences.json`: empty now.
- `src-tauri/tests/contract_test.rs` and
  `src/hooks/__tests__/statusContract.test.ts`: the checks.
