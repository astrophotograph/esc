"""
Pytest configuration and fixtures.

No test talks to a real telescope unless it is marked ``hardware`` and a host is
given: ``TELESCOPE_HOST=<ip> uv run pytest -m hardware`` (or
``--telescope-host=<ip>``). Hardware tests are deselected by default.
"""
import os
import pathlib
import sys

import pytest

# Ensure the python/ source directory is on the path for all tests
sys.path.insert(0, str(pathlib.Path(__file__).parent.parent / "python"))
# Also add the repo root so web_api can be imported as part of the 'python' package
sys.path.insert(0, str(pathlib.Path(__file__).parent.parent))

from tests.fixtures_mock import mock_scope  # noqa: E402, F401


def pytest_addoption(parser):
    """Add command line options for hardware tests."""
    parser.addoption(
        "--telescope-host",
        action="store",
        default=os.environ.get("TELESCOPE_HOST"),
        help="IP address of a real telescope, for tests marked 'hardware' (no default)",
    )
    parser.addoption(
        "--telescope-port",
        action="store",
        default=int(os.environ.get("TELESCOPE_PORT", "4700")),
        type=int,
        help="Telescope port (default: 4700)",
    )


@pytest.fixture
def telescope_host(request) -> str:
    """Host of the real telescope; the test is skipped when none was given."""
    host = request.config.getoption("--telescope-host")
    if not host:
        pytest.skip("no real telescope given: set TELESCOPE_HOST or --telescope-host")
    return host


@pytest.fixture
def telescope_port(request) -> int:
    """Port of the real telescope."""
    return request.config.getoption("--telescope-port")
