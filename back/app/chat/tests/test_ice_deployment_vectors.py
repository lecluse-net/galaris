"""Historical oracle for the production environment → native ICE vectors."""

from dataclasses import dataclass, field
from types import SimpleNamespace

import pytest

from app.chat import webrtc
from core.settings import Settings


@dataclass(frozen=True, slots=True)
class Vector:
    environment: dict[str, str] = field(repr=False)
    public: tuple[str, ...]
    backend: tuple[str, ...]
    available: bool
    credential: tuple[str, str] | None = field(default=None, repr=False)


_EXTERNAL_URLS = ("TURNS:relay.invalid:5349?transport=tcp", "stun:direct.invalid")
_VECTOR_KEYS = (
    "APP_ENV",
    "APP_HOST",
    "WEBRTC_TURN_MODE",
    "WEBRTC_TURN_HOST",
    "WEBRTC_TURN_PORT",
    "WEBRTC_TURN_RELAY_IP",
    "WEBRTC_TURN_RELAY_IP_RESOLVED",
    "WEBRTC_TURN_SHARED_SECRET",
    "WEBRTC_TURN_TTL_SECONDS",
    "WEBRTC_ICE_URLS",
)


@pytest.mark.parametrize(
    "name, vector",
    [
        pytest.param(
            "defaults",
            Vector({}, ("stun:localhost:3479",), ("stun:host.docker.internal:3479",), False),
            id="defaults",
        ),
        pytest.param(
            "embedded_ipv6",
            Vector(
                {
                    "APP_HOST": "https://[2001:db8::1]:8443/path",
                    "WEBRTC_TURN_HOST": " AuTo ",
                    "WEBRTC_TURN_PORT": "3479",
                    "WEBRTC_TURN_RELAY_IP": "192.0.2.7",
                    "WEBRTC_TURN_RELAY_IP_RESOLVED": "2001:db8::7",
                    "WEBRTC_TURN_SHARED_SECRET": " synthetic-turn-key ",
                    "WEBRTC_TURN_TTL_SECONDS": "60",
                },
                (
                    "stun:[2001:db8::1]:3479",
                    "turn:[2001:db8::1]:3479?transport=udp",
                    "turn:[2001:db8::1]:3479?transport=tcp",
                    "stun:[2001:db8::7]:3479",
                    "turn:[2001:db8::7]:3479?transport=udp",
                    "turn:[2001:db8::7]:3479?transport=tcp",
                ),
                (
                    "stun:host.docker.internal:3479",
                    "turn:host.docker.internal:3479?transport=udp",
                    "turn:host.docker.internal:3479?transport=tcp",
                ),
                True,
                ("1060:galaris:user:17", "PuAenwWLkFpOxv7ueHZMUIyxDxw="),
            ),
            id="embedded_ipv6",
        ),
        pytest.param(
            "external_tls",
            Vector(
                {
                    "APP_ENV": "DEV",
                    "WEBRTC_TURN_MODE": "external",
                    "WEBRTC_ICE_URLS": (
                        " TURNS:relay.invalid:5349?transport=tcp , stun:direct.invalid, "
                        "TURNS:relay.invalid:5349?transport=tcp "
                    ),
                    "WEBRTC_TURN_SHARED_SECRET": "synthetic-turn-key",
                    "WEBRTC_TURN_TTL_SECONDS": "86400",
                },
                _EXTERNAL_URLS,
                _EXTERNAL_URLS,
                True,
                ("87400:galaris:user:17", "eUTfgYzGYIUs14i+Z17WYIssb0U="),
            ),
            id="external_tls",
        ),
        pytest.param(
            "external_dev",
            Vector(
                {
                    "APP_ENV": "dev",
                    "WEBRTC_TURN_MODE": "external",
                    "WEBRTC_ICE_URLS": "stun:[2001:db8::17]",
                },
                ("stun:[2001:db8::17]",),
                ("stun:[2001:db8::17]",),
                True,
            ),
            id="external_dev",
        ),
        pytest.param(
            "disabled",
            Vector(
                {
                    "APP_ENV": "dev",
                    "WEBRTC_TURN_MODE": "disabled",
                    "WEBRTC_ICE_URLS": "not-an-ice-url",
                    "WEBRTC_TURN_RELAY_IP_RESOLVED": "not-an-address",
                    "WEBRTC_TURN_SHARED_SECRET": "unused-synthetic-key",
                },
                (),
                (),
                False,
            ),
            id="disabled",
        ),
    ],
)
def test_historical_deployment_vector(
    name: str, vector: Vector, monkeypatch: pytest.MonkeyPatch
) -> None:
    for key in _VECTOR_KEYS:
        monkeypatch.delenv(key, raising=False)
    for key, value in vector.environment.items():
        monkeypatch.setenv(key, value)
    monkeypatch.setattr(
        webrtc,
        "settings",
        Settings(_env_file=None, ENCRYPTION_MASTER_KEY="fixture-" * 5),
    )
    monkeypatch.setattr(webrtc, "time", SimpleNamespace(time=lambda: 1_000))

    assert webrtc.browser_call_network_available() == vector.available
    browser = webrtc.browser_ice_servers("user:17")
    peer = webrtc.browser_rtc_configuration("user:17").iceServers or []
    for servers, expected in ((browser, vector.public), (peer, vector.backend)):
        assert tuple(server.urls[0] for server in servers) == expected
        for server in servers:
            turn = server.urls[0].partition(":")[0].lower() in ("turn", "turns")
            if (server.username, server.credential) != (
                vector.credential if turn and vector.credential else (None, None)
            ):
                pytest.fail("unexpected ICE credential", pytrace=False)

    if name == "embedded_ipv6":
        public = "a=candidate:relay 1 UDP 2122260223 2001:db8::2 55950 typ relay"
        alias = (
            "a=candidate:15e0ada5a9b2c1397a1acf9b471d424a "
            "1 UDP 2122260223 2001:db8::7 55950 typ relay"
        )
        answer = webrtc.browser_answer_with_embedded_relay_alias(f"v=0\r\n{public}\r\n")
        assert answer.splitlines() == ["v=0", alias, public]
        assert webrtc.browser_answer_network_available(answer)
        assert webrtc.browser_answer_with_embedded_relay_alias(answer) == answer
