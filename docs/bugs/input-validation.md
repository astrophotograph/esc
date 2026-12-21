# Inputs to the mount and the focuser

Three defects were listed in the test plan. Two were fixed when the commands
moved into the command core and the guard; one remains; a fourth was found
while writing the tests. State as of 2026-12-20.

## 1. A goto with a missing or malformed coordinate slewed to RA 0, Dec 0 — fixed

The web handler used to default RA and Dec to 0.0. `goto_target` now requires
both (`src-tauri/src/core/motion.rs`): a missing or non-numeric coordinate is
`invalid_params` and nothing is sent. The guard's range rule refuses values
off the sky. Tests: `core::tests` in `src-tauri/src/core/mod.rs`,
`src-tauri/tests/core_guard.rs`.

## 2. Jog speed and duration were cast with no limit — fixed

The guard clamps them (`JogLimits`, `src-tauri/src/guard/ranges.rs`). Tests:
`src-tauri/tests/core_guard.rs`, `src-tauri/tests/guard_e2e.rs`.

## 3. Two focus steps at once lose one — open

`telescope_focus_increment` reads the focuser position and then writes
position + increment (`src-tauri/src/core/camera.rs`). Two steps of 10 from
1000, asked for together, both read 1000 and both write 1010; the focuser ends
at 1010, not 1020. Pinned by `two_steps_at_once_lose_one` in
`src-tauri/tests/focus_increment.rs`.

Likely in practice: a double click, or two browser tabs.

Suggested direction: one step at a time per telescope (a lock held across the
read and the write), or a relative move if the telescope has one.

## 4. A focus step never worked against a real telescope — fixed 2026-12-20

Found while writing the tests. A Seestar answers `get_focuser_position` with
the bare number (`"result": 1517`, as in the recorded `s50_fw670_a` session).
The step command looked for `result.step`, found nothing, and answered
"Focuser position unknown; not moving" every time. It now reads either form.
Test: `a_step_from_the_position_a_real_telescope_reports`.

Still open beside it: the frontend's `getFocuserPosition`
(`src/hooks/useTelescope.ts`) reads `result.position` from
`telescope_get_focuser_position`, which answers `{success, response: 1517}`,
so it gets nothing. Not changed.
