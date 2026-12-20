# Status shape drift: fields the frontend reads and never gets

Found while recording the contract corpus (`tests/contract/`). Nothing here
is fixed; the tests pin the behaviour described so a fix shows up as a change
to the corpus.

## 1. Six status fields are never sent

The status poller (`src/hooks/useTelescopeStatusPoller.ts`) copies these from
the answer to `get_telescope_status` into the store. No backend sends them:
`TelescopeStatus` in `src-tauri/src/telescope/status.rs` has no such fields,
and both backends build their answer from it.

| Field the poller reads | Sent by web | Sent by desktop | What the backend sends instead |
| ---------------------- | ----------- | --------------- | ------------------------------ |
| `alt`                  | no          | no              | nothing                        |
| `az`                   | no          | no              | nothing                        |
| `tracking`             | no          | no              | `isTracking`                   |
| `slewing`              | no          | no              | `isGoto`                       |
| `parked`               | no          | no              | nothing                        |
| `gainMode`             | no          | no              | nothing                        |

The same six were also meant to arrive in the `telescope:status` event
(`src/services/tauriEvents.ts`), but nothing in the backend emits that event:
`emit_telescope_status` in `src-tauri/src/events.rs` has no caller. So in the
store they are always `undefined`.

What depends on them:

- `src/components/GotoProgressOverlay.tsx` reads `slewing`. Because it is
  never true, the overlay's first effect takes "slewing has stopped", sets
  the progress to 100 and calls `onComplete` as soon as it is shown. The
  progress calculation below it is never reached.
- `src/components/TelescopeHeader.tsx` shows `AUTO` for the gain when
  `gainMode` is `auto` and there is no gain value. It shows `--` instead.
- `alt`, `az`, `tracking` and `parked` are stored (`src/hooks/useTelescope.ts`
  copies them too) and no component was found that shows them.

Every field the backend does send is read by the poller.

## 2. A telescope that is known but not connected

| Backend | Answer                                                                                |
| ------- | ------------------------------------------------------------------------------------- |
| desktop | resolves with a status whose `connected` is `false`                                   |
| web     | HTTP 400, `{ "success": false, "error": "Telescope not connected", "code": "error" }` |

The poller sets `connected` only from an answer. In the browser the request
fails, the poller's `catch` runs and only slows the polling down, so the
store keeps the last status it had: a telescope that dropped off still shows
as connected, with its last temperature, battery and position.

The desktop command also tries one `get_view_state` on a telescope marked
disconnected that still has a client, and marks it connected again if that
works. The web path has no such step. (The web server has its own reconnect
handling elsewhere; whether the two add up to the same behaviour was not
checked.)

## 3. An unknown telescope

Both fail, with different words: `Telescope not found` on the desktop,
`Telescope t1 not found` on the web. The poller ignores the message.

## Where this is pinned

- `tests/contract/get_telescope_status.json`: the recorded answers.
- `tests/contract/allowed-differences.json`: items 2 and 3 as allowed
  differences between the backends, and the six fields of item 1.
- `src-tauri/tests/contract_test.rs` and
  `src/hooks/__tests__/statusContract.test.ts`: the checks.
