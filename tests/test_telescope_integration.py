"""
Integration tests for the telescope bridge: connection, status and imaging.

They run against the mock telescope from ``tests/fixtures_mock.py`` on loopback.
The tests at the bottom marked ``hardware`` need a real telescope and are
deselected by default:

    TELESCOPE_HOST=<ip> uv run pytest -m hardware tests/test_telescope_integration.py
"""

import asyncio
import io
import json
import struct
from collections.abc import AsyncIterator
from pathlib import Path

import pytest
import pytest_asyncio
from PIL import Image
from telescope.discovery import discover_telescopes
from telescope.seestar_bridge import SeestarBridge, _run_async, create_bridge
from testing.mock_telescope import ControlServer, TelescopeState

from tests.fixtures_mock import (
    DEVICE_STATE,
    EQU_COORD,
    FRAME_HEIGHT,
    FRAME_WIDTH,
    PREVIEW_FRAME_ID,
    MockScope,
    write_synthetic_session,
)


def make_bridge(scope: MockScope) -> SeestarBridge:
    return SeestarBridge(scope.host, scope.control_port, scope.imaging_port)


async def next_frame(bridge: SeestarBridge, via_run_async: bool = False) -> bytes | None:
    """Ask for a frame until one arrives (the mock sends one every 0.5 s)."""
    for _ in range(40):
        if via_run_async:
            frame = await _run_async(bridge, "get_next_frame")
        else:
            frame = await bridge.get_next_frame()
        if frame is not None:
            return frame
        await asyncio.sleep(0.1)
    return None


@pytest_asyncio.fixture
async def bridge(mock_scope: MockScope) -> AsyncIterator[SeestarBridge]:
    """A bridge connected to the mock telescope."""
    bridge = make_bridge(mock_scope)
    result = await bridge.connect()
    assert result["success"], result.get("error")
    try:
        yield bridge
    finally:
        await bridge.disconnect()


class TestMockScopeFixture:
    """The fixture contract that other test files rely on."""

    async def test_yields_ports_and_session(self, mock_scope: MockScope) -> None:
        assert mock_scope.host == "127.0.0.1"
        assert mock_scope.control_port > 0
        assert mock_scope.imaging_port > 0
        assert mock_scope.control_port != mock_scope.imaging_port
        assert mock_scope.session.get_responses_for_method("get_device_state")

    async def test_bridge_connects_through_it(self, mock_scope: MockScope) -> None:
        bridge = SeestarBridge(mock_scope.host, mock_scope.control_port, mock_scope.imaging_port)
        result = await bridge.connect()
        try:
            assert result["success"], result.get("error")
            assert mock_scope.state.client_connected
            assert mock_scope.state.imaging_connected
        finally:
            await bridge.disconnect()

    async def test_stop_drops_connected_clients(self, tmp_path: Path) -> None:
        """Teardown must not wait for a client that never hangs up."""
        session = write_synthetic_session(tmp_path / "own")
        server = ControlServer(session, TelescopeState(), asyncio.Event(), asyncio.Event())
        await server.start("127.0.0.1", 0)
        assert server._server is not None
        port = server._server.sockets[0].getsockname()[1]
        reader, writer = await asyncio.open_connection("127.0.0.1", port)
        writer.write(b'{"id": 1, "method": "get_device_state"}\r\n')
        assert json.loads(await reader.readline())["id"] == 1

        await asyncio.wait_for(server.stop(), timeout=5)

        assert await asyncio.wait_for(reader.read(), timeout=5) == b""
        writer.close()
        with pytest.raises(ConnectionRefusedError):
            await asyncio.open_connection("127.0.0.1", port)

    async def test_begin_streaming_on_imaging_port_starts_frames(
        self, mock_scope: MockScope
    ) -> None:
        """scopinator sends begin_streaming on the imaging port, not the control port."""
        reader, writer = await asyncio.open_connection(mock_scope.host, mock_scope.imaging_port)
        try:
            writer.write(b'{"id": 21, "method": "begin_streaming"}\r\n')
            header = await asyncio.wait_for(reader.readexactly(80), timeout=5)
        finally:
            writer.close()

        size, frame_id, width, height = struct.unpack(">6xI4xxBHH", header[:20])
        assert (frame_id, width, height) == (PREVIEW_FRAME_ID, FRAME_WIDTH, FRAME_HEIGHT)
        assert size == FRAME_WIDTH * FRAME_HEIGHT * 6
        assert mock_scope.state.is_streaming


class TestTelescopeBridge:
    """Connection and basic operations."""

    def test_create_bridge(self) -> None:
        bridge = create_bridge("127.0.0.1", 4700)

        assert bridge.host == "127.0.0.1"
        assert bridge.port == 4700
        assert bridge.imaging_port == 4800
        assert bridge.client is None  # Not connected yet

    async def test_connect_to_telescope(self, mock_scope: MockScope) -> None:
        bridge = make_bridge(mock_scope)

        result = await bridge.connect()
        try:
            assert result["success"], result.get("error")
            assert "message" in result
            assert result["state"]["result"]["View"]["mode"] == "star"
            assert bridge.client is not None
            assert bridge.imaging_client is not None
        finally:
            disconnected = await bridge.disconnect()

        assert disconnected["success"]
        assert bridge.client is None
        assert bridge.imaging_client is None

    async def test_connect_refused_reports_failure(self) -> None:
        """Nothing listens on the port: connect must say so, not raise."""
        # A port that was just free on loopback and has no listener.
        probe = await asyncio.start_server(lambda r, w: None, "127.0.0.1", 0)
        port = probe.sockets[0].getsockname()[1]
        probe.close()
        await probe.wait_closed()

        bridge = SeestarBridge("127.0.0.1", port, port)
        result = await asyncio.wait_for(bridge.connect(), timeout=30)
        try:
            assert result["success"] is False
            assert result["error"]
        finally:
            await bridge.disconnect()

    async def test_get_status_before_connect(self) -> None:
        bridge = create_bridge("127.0.0.1", 4700)

        assert await bridge.get_status() == {"success": False, "error": "Not connected"}

    async def test_get_status_after_connect(self, bridge: SeestarBridge) -> None:
        status = await bridge.get_status()

        assert status["success"], status.get("error")
        state = status["state"]
        pi_status = DEVICE_STATE["pi_status"]
        assert state["battery"] == pi_status["battery_capacity"]
        assert state["cur_temp"] == pi_status["temp"]
        # The Seestar reports right ascension in hours; the bridge gives degrees.
        assert state["ra"] == pytest.approx(EQU_COORD["ra"] * 15.0)
        assert state["dec"] == pytest.approx(EQU_COORD["dec"])

    async def test_connect_disconnect_cycle(self, mock_scope: MockScope) -> None:
        bridge = make_bridge(mock_scope)

        for cycle in range(3):
            result = await bridge.connect()
            assert result["success"], f"connect failed on cycle {cycle + 1}: {result}"
            assert mock_scope.state.client_connected

            result = await bridge.disconnect()
            assert result["success"], f"disconnect failed on cycle {cycle + 1}: {result}"
            assert bridge.client is None


class TestTelescopeImaging:
    """Frames from the imaging port."""

    async def test_no_frame_before_connect(self) -> None:
        bridge = create_bridge("127.0.0.1", 4700)

        assert await bridge.get_next_frame() is None

    async def test_get_single_frame(self, bridge: SeestarBridge, mock_scope: MockScope) -> None:
        frame = await next_frame(bridge)

        assert frame is not None, "no frame from the mock telescope"
        assert frame[:2] == b"\xff\xd8", "frame should start like a JPEG"
        assert frame[-2:] == b"\xff\xd9", "frame should end like a JPEG"
        # Asking for a frame is what turns the stream on.
        assert mock_scope.state.is_streaming

    async def test_frames_change_while_streaming(self, bridge: SeestarBridge) -> None:
        """The mock cycles through different frames, so a later JPEG differs."""
        first = await next_frame(bridge)
        assert first is not None

        for _ in range(30):
            await asyncio.sleep(0.1)
            frame = await next_frame(bridge)
            if frame is not None and frame != first:
                return
        pytest.fail("the frame never changed in 3 s of streaming")

    async def test_frame_is_a_readable_image(self, bridge: SeestarBridge) -> None:
        frame = await next_frame(bridge)
        assert frame is not None

        image = Image.open(io.BytesIO(frame))
        assert image.format == "JPEG"
        assert image.size == (FRAME_WIDTH, FRAME_HEIGHT)


class TestRunAsyncHelper:
    """The _run_async helper that calls bridge methods by name."""

    async def test_run_async_connect_and_disconnect(self, mock_scope: MockScope) -> None:
        bridge = make_bridge(mock_scope)

        result = await _run_async(bridge, "connect")
        assert result["success"], result.get("error")

        result = await _run_async(bridge, "disconnect")
        assert result["success"]

    async def test_run_async_get_next_frame(self, bridge: SeestarBridge) -> None:
        frame = await next_frame(bridge, via_run_async=True)

        assert frame is not None
        assert frame[:2] == b"\xff\xd8"


@pytest.mark.hardware
class TestRealTelescope:
    """Needs a real telescope: run with TELESCOPE_HOST set and ``-m hardware``."""

    async def test_discover_specific_telescope(self, telescope_host: str) -> None:
        telescopes = await discover_telescopes()

        hosts = [t["host"] for t in telescopes]
        assert telescope_host in hosts, f"{telescope_host} not in discovered hosts {hosts}"
        assert all(t["port"] > 0 for t in telescopes)

    async def test_connect_status_and_frame(self, telescope_host: str, telescope_port: int) -> None:
        bridge = create_bridge(telescope_host, telescope_port)

        result = await bridge.connect()
        assert result["success"], result.get("error")
        try:
            status = await bridge.get_status()
            assert status["success"], status.get("error")
            assert "state" in status

            frame = await next_frame(bridge)
            assert frame is not None, "no frame from the telescope"
            assert frame[:2] == b"\xff\xd8"
        finally:
            await bridge.disconnect()
