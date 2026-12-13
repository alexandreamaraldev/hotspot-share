from __future__ import annotations

import errno
import struct

import pytest

from hotspot_share.platforms.linux import nl80211 as nl

FAMILY = 0x1C


class FakeNetlinkSocket:
    """Answers CTRL_CMD_GETFAMILY and NL80211_CMD_GET_STATION dumps."""

    def __init__(self, stations: int, *, station_error: int = 0, chunks: int = 1) -> None:
        self.stations = stations
        self.station_error = station_error
        self.chunks = chunks
        self.sent: list[bytes] = []
        self.pending: list[bytes] = []
        self.closed = False

    def send(self, data: bytes) -> int:
        self.sent.append(data)
        ((msg_type, seq, payload),) = nl.parse_messages(data)
        command = payload[0]
        attrs = nl.parse_attrs(payload[nl.GENLMSGHDR.size:])
        if msg_type == nl.GENL_ID_CTRL and command == nl.CTRL_CMD_GETFAMILY:
            assert attrs[nl.CTRL_ATTR_FAMILY_NAME] == b"nl80211\0"
            reply = nl.pack_attr(nl.CTRL_ATTR_FAMILY_NAME, b"nl80211\0") + nl.pack_attr(
                nl.CTRL_ATTR_FAMILY_ID, struct.pack("=H", FAMILY)
            )
            self.pending.append(nl.pack_message(nl.GENL_ID_CTRL, 0, seq, 1, reply))
        elif msg_type == FAMILY and command == nl.NL80211_CMD_GET_STATION:
            assert struct.unpack("=I", attrs[nl.NL80211_ATTR_IFINDEX]) == (7,)
            if self.station_error:
                error = struct.pack("=i", -self.station_error) + data[: nl.NLMSGHDR.size]
                self.pending.append(nl.NLMSGHDR.pack(nl.NLMSGHDR.size + len(error), nl.NLMSG_ERROR, 0, seq, 0) + error)
                return len(data)
            stations = [
                nl.pack_message(FAMILY, 0x2, seq, command, nl.pack_attr(6, b"\xaa" * 6))
                for _ in range(self.stations)
            ]
            done = nl.NLMSGHDR.pack(nl.NLMSGHDR.size + 4, nl.NLMSG_DONE, 0x2, seq, 0) + b"\0" * 4
            per_chunk = max(1, -(-len(stations) // self.chunks))
            for index in range(0, len(stations), per_chunk):
                self.pending.append(b"".join(stations[index : index + per_chunk]))
            self.pending.append(done)
        else:  # pragma: no cover
            raise AssertionError((msg_type, command))
        return len(data)

    def recv(self, size: int) -> bytes:
        return self.pending.pop(0)

    def close(self) -> None:
        self.closed = True


def count(sock: FakeNetlinkSocket) -> int:
    return nl.station_count("wlan0", open_socket=lambda: sock, ifindex=lambda name: 7)


@pytest.mark.parametrize("stations", [0, 1, 5])
def test_station_count(stations: int) -> None:
    sock = FakeNetlinkSocket(stations)
    assert count(sock) == stations
    assert sock.closed


def test_station_dump_spanning_several_reads() -> None:
    assert count(FakeNetlinkSocket(6, chunks=3)) == 6


def test_station_dump_uses_dump_flag() -> None:
    sock = FakeNetlinkSocket(0)
    count(sock)
    _len, _type, flags, _seq, _pid = nl.NLMSGHDR.unpack_from(sock.sent[1])
    assert flags & nl.NLM_F_DUMP == nl.NLM_F_DUMP


def test_netlink_error_is_raised_as_oserror() -> None:
    sock = FakeNetlinkSocket(0, station_error=errno.ENODEV)
    with pytest.raises(OSError) as error:
        count(sock)
    assert error.value.errno == errno.ENODEV
    assert sock.closed


def test_attributes_round_trip_with_padding() -> None:
    data = nl.pack_attr(1, b"abc") + nl.pack_attr(2 | 0x8000, b"")
    assert len(data) % 4 == 0
    assert nl.parse_attrs(data) == {1: b"abc", 2: b""}


def test_parse_messages_stops_on_truncated_header() -> None:
    message = nl.pack_message(FAMILY, 0, 1, 1, b"")
    assert len(list(nl.parse_messages(message + b"\x01\x00"))) == 1
