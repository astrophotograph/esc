# Contract corpus

What each backend answers to a command of the frontend, recorded as it is
today. The files pin behaviour; they do not say it is right. Known problems
are written up under `docs/bugs/`.

There are two backends, both Rust: the web server (`POST /api/<command>`) and
the desktop app (Tauri commands). The earlier Python backend is no longer
shipped and is not covered.

## `<command>.json`

```json
{
  "command": "get_telescope_status",
  "request": { "telescopeId": "t1" },
  "cases": [
    {
      "name": "connected_s50_fw670_a",
      "telescope": { "state": "connected", "session": "s50_fw670_a" },
      "expect": {
        "web": { "status": 200, "body": {} },
        "tauri": { "ok": {} }
      }
    }
  ]
}
```

- `request`: the arguments the frontend sends, the same for every case.
- `telescope.state`: `connected` (to a mock telescope that replays `session`,
  a directory of `src-tauri/tests/fixtures/sessions/`), `disconnected` (known
  to the backend, not connected) or `absent` (not known).
- `expect.web`: the HTTP status and JSON body.
- `expect.tauri`: `{ "ok": value }` or `{ "err": message }`, which is what
  the frontend's `invoke` resolves or rejects with.

## `allowed-differences.json`

- `between_backends`: the cases where web and desktop give the frontend a
  different value or error, each with what differs and what follows from it.
  A case that differs and is not listed fails the test, and so does a listed
  case that no longer differs.
- `frontend_reads_but_no_backend_sends`: per command, the fields the frontend
  reads from the answer that no backend sends.

## Who reads it

- `src-tauri/tests/contract_test.rs` asks both backends and compares with
  `expect`. Record again after an intended change with
  `CONTRACT_UPDATE=1 cargo test --test contract_test`, and read the diff.
- `src/hooks/__tests__/statusContract.test.ts` feeds the recorded status to
  the frontend's poller and checks that the fields it reads and does not get
  are exactly the listed ones.

## Limits

The recorded sessions hold no reply to `scope_get_equ_coord`, so `ra` and
`dec` are null in every connected case, and none has storage or balance
sensor data, so `freeMb`, `totalMb` and `balanceSensor` are null too.
