# The picture stream can fail to start and nothing says so

Checked 2026-12-20 against a mock whose imaging port refuses connections
(`src-tauri/tests/streaming_arm.rs`). Not checked against a telescope.

## Symptom

The live picture never starts, or stops, with no error anywhere.

## Why

Asking for the stream (`begin_streaming`) puts a message in a queue for the
imaging connection and returns. It reports a failure only when that queue is
gone. Whether the imaging connection is up, and whether the telescope took the
request, is not part of the answer.

With the imaging port refusing connections:

- `connect_telescope` answers `{"success": true}` and emits
  `telescope:connected`. The telescope is marked connected.
- `telescope_start_recording`, whose whole job is to arm the stream, answers
  `{"success": true}`.
- `imaging_start` answers success and emits `imaging:started`.
- `get_telescope_status` says `connected: true` and has no field about the
  stream.
- No event reports a failure.

The one place that knows is `SeestarClient::is_imaging_connected()`, which is
false throughout, and ESC shows it nowhere.

## Fixed 2026-12-20

- The status has `imagingConnected`, from `is_imaging_connected()`. The
  picture area shows a notice when a connected telescope reports it false.
- `telescope_start_recording`, `imaging_start` and `telescope_set_view_mode`
  still succeed (the request is queued, and the connection may be on its way
  up just after connecting) and carry `streamWarning` when the imaging
  connection is down. The frontend logs it when a view is started.

The lists above describe what was so before.

## Still open

- A stream that started and then stalled: the connection is up and no frame
  arrives. A frame age in the status would catch it.
- `connect_telescope` itself says nothing about the imaging connection; the
  first status poll after it does.
