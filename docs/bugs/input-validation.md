# Inputs to the mount and the focuser

Three defects were listed in the test plan. Two were fixed when the commands
moved into the command core and the guard; the third, and a fourth found
while writing the tests, were fixed afterwards. State as of 2026-12-20.

## 1. A goto with a missing or malformed coordinate slewed to RA 0, Dec 0 — fixed

The web handler used to default RA and Dec to 0.0. `goto_target` now requires
both (`src-tauri/src/core/motion.rs`): a missing or non-numeric coordinate is
`invalid_params` and nothing is sent. The guard's range rule refuses values
off the sky. Tests: `core::tests` in `src-tauri/src/core/mod.rs`,
`src-tauri/tests/core_guard.rs`.

## 2. Jog speed and duration were cast with no limit — fixed

The guard clamps them (`JogLimits`, `src-tauri/src/guard/ranges.rs`). Tests:
`src-tauri/tests/core_guard.rs`, `src-tauri/tests/guard_e2e.rs`.

## 3. Two focus steps at once lost one — fixed 2026-12-20

`telescope_focus_increment` reads the focuser position and then writes
position + increment (`src-tauri/src/core/camera.rs`). Two steps of 10 from
1000, asked for together, both read 1000 and both wrote 1010; the focuser ended
at 1010, not 1020 (`src-tauri/tests/focus_increment.rs`).

Likely in practice: a double click, or two browser tabs.

Fix: one step at a time per telescope. A lock per telescope
(`AppState::focus_steps`) is held across the read and the write; steps on
different telescopes do not wait for each other. Tests:
`two_steps_at_once_take_turns`, `steps_on_two_telescopes_do_not_wait_for_each_other`.
The description above is of the behaviour before the fix.

## 4. A focus step never worked against a real telescope — fixed 2026-12-20

Found while writing the tests. A Seestar answers `get_focuser_position` with
the bare number (`"result": 1517`, as in the recorded `s50_fw670_a` session).
The step command looked for `result.step`, found nothing, and answered
"Focuser position unknown; not moving" every time. It now reads either form.
Test: `a_step_from_the_position_a_real_telescope_reports`.

Beside it, also fixed: the frontend's `getFocuserPosition`
(`src/hooks/useTelescope.ts`) reads `result.position` from
`telescope_get_focuser_position`, which answered `{success, response: 1517}`.
The answer now also has `position`.
