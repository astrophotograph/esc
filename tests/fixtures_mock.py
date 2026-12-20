"""The ``mock_scope`` fixture: a mock Seestar on loopback for bridge tests.

It runs ``python/testing/mock_telescope.py`` (``ControlServer`` and
``ImagingServer``) on ports the operating system picks, so tests talk the real
wire protocol to a real socket without any hardware.

Contract (other test files rely on this exact shape):

* fixture name ``mock_scope``, function-scoped, async;
* it yields a :class:`MockScope` with ``.host``, ``.control_port``,
  ``.imaging_port`` and ``.session`` (the loaded ``Session``), plus ``.state``
  (the mock's ``TelescopeState``);
* by default it replays a small synthetic session written to ``tmp_path`` by
  :func:`write_synthetic_session`. To replay a captured session instead,
  parametrize indirectly with its directory::

      @pytest.mark.parametrize("mock_scope", [Path("sessions/mine")], indirect=True)

* both servers and every client connection are closed on teardown.
"""

from __future__ import annotations

import asyncio
import json
import struct
from collections.abc import AsyncIterator
from dataclasses import dataclass
from pathlib import Path

import numpy as np
import pytest
import pytest_asyncio
from testing.mock_telescope import ControlServer, ImagingServer, TelescopeState
from testing.session import ControlEntry, Session, SessionManifest

FRAME_WIDTH = 32
FRAME_HEIGHT = 24
PREVIEW_FRAME_ID = 21
PREVIEW_FRAME_COUNT = 3

DEVICE_STATE = {
    "device": {"name": "Seestar S50", "firmware_ver_string": "6.45", "sn": "mock0001"},
    "setting": {"heater_enable": False, "isp_gain": 80, "manual_exp": False},
    "mount": {"move_type": "none", "tracking": True, "equ_mode": False},
    "pi_status": {
        "temp": 31.5,
        "battery_capacity": 77,
        "charger_status": "Discharging",
        "charge_online": False,
    },
    "balance_sensor": {"data": {"x": 0.01, "y": 0.02, "z": 0.99, "angle": 1.2}},
}
EQU_COORD = {"ra": 5.5, "dec": -5.25}
FOCUSER_POSITION = 1605


def frame_header(size: int, frame_id: int, width: int, height: int) -> bytes:
    """An 80-byte imaging header as the Seestar sends it on port 4800."""
    head = struct.pack(">HHHIHHBBHH", 0, 0, 0, size, 0, 0, 0, frame_id, width, height)
    return head.ljust(80, b"\x00")


def preview_payload(index: int) -> bytes:
    """A 16-bit RGB frame, different for each index."""
    rng = np.random.default_rng(index)
    frame = rng.integers(500, 4000, size=(FRAME_HEIGHT, FRAME_WIDTH, 3), dtype=np.uint16)
    frame[4:8, 4:8] = 60000 - index * 1000
    return frame.tobytes()


def write_synthetic_session(session_dir: Path) -> Session:
    """Write a small session: four control replies and three preview frames."""
    replies: list[tuple[str, object]] = [
        ("get_device_state", DEVICE_STATE),
        (
            "get_view_state",
            {"View": {"state": "working", "mode": "star", "stage": "ContinuousExposure"}},
        ),
        ("get_focuser_position", FOCUSER_POSITION),
        ("scope_get_equ_coord", EQU_COORD),
    ]
    control: list[ControlEntry] = []
    for i, (method, result) in enumerate(replies):
        request = {"id": i + 1, "method": method}
        reply = {
            "jsonrpc": "2.0",
            "Timestamp": f"{100 + i}.0",
            "method": method,
            "result": result,
            "code": 0,
            "id": i + 1,
        }
        control.append(
            ControlEntry(timestamp=float(i), direction="client", raw=json.dumps(request))
        )
        control.append(
            ControlEntry(timestamp=i + 0.1, direction="telescope", raw=json.dumps(reply))
        )

    frames = []
    for i in range(PREVIEW_FRAME_COUNT):
        payload = preview_payload(i)
        header = frame_header(len(payload), PREVIEW_FRAME_ID, FRAME_WIDTH, FRAME_HEIGHT)
        frames.append((header, payload, PREVIEW_FRAME_ID))

    manifest = SessionManifest(
        capture_date="2026-01-01T00:00:00Z",
        telescope_model="Seestar S50 (synthetic)",
        firmware_version="6.45",
        frame_count=len(frames),
        preview_frame_count=len(frames),
        control_message_count=len(control),
        duration_seconds=4.0,
    )
    return Session.create(session_dir, manifest, control, frames)


@dataclass
class MockScope:
    """What ``mock_scope`` yields."""

    host: str
    control_port: int
    imaging_port: int
    session: Session
    state: TelescopeState


def _port(server: ControlServer | ImagingServer) -> int:
    assert server._server is not None
    return int(server._server.sockets[0].getsockname()[1])


@pytest_asyncio.fixture
async def mock_scope(request: pytest.FixtureRequest, tmp_path: Path) -> AsyncIterator[MockScope]:
    """A mock Seestar on 127.0.0.1; see the module docstring for the contract."""
    session_dir = getattr(request, "param", None)
    if session_dir is None:
        session = write_synthetic_session(tmp_path / "mock_session")
    else:
        session = Session.load(Path(session_dir))

    state = TelescopeState()
    stream_event = asyncio.Event()
    stack_event = asyncio.Event()
    control = ControlServer(session, state, stream_event, stack_event)
    imaging = ImagingServer(session, state, stream_event, stack_event)
    await control.start("127.0.0.1", 0)
    await imaging.start("127.0.0.1", 0)
    try:
        yield MockScope("127.0.0.1", _port(control), _port(imaging), session, state)
    finally:
        await control.stop()
        await imaging.stop()
