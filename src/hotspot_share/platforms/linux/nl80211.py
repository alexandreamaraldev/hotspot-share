"""Count associated Wi-Fi stations through nl80211 generic netlink (replaces ``iw``)."""

from __future__ import annotations

import os
import socket
import struct
from collections.abc import Callable, Iterator

NETLINK_GENERIC = 16

NLMSG_ERROR = 2
NLMSG_DONE = 3
NLM_F_REQUEST = 0x001
NLM_F_DUMP = 0x300

GENL_ID_CTRL = 0x10
CTRL_CMD_GETFAMILY = 3
CTRL_ATTR_FAMILY_ID = 1
CTRL_ATTR_FAMILY_NAME = 2

NL80211_CMD_GET_STATION = 17
NL80211_ATTR_IFINDEX = 3

NLA_TYPE_MASK = 0x3FFF  # strips NLA_F_NESTED / NLA_F_NET_BYTEORDER

NLMSGHDR = struct.Struct("=IHHII")  # len, type, flags, seq, pid
GENLMSGHDR = struct.Struct("=BBH")  # cmd, version, reserved
NLATTR = struct.Struct("=HH")  # len, type
RECV_SIZE = 64 * 1024


def _align(length: int) -> int:
    return (length + 3) & ~3


def pack_attr(attr_type: int, payload: bytes) -> bytes:
    length = NLATTR.size + len(payload)
    return NLATTR.pack(length, attr_type) + payload + b"\0" * (_align(length) - length)


def parse_attrs(data: bytes) -> dict[int, bytes]:
    attrs: dict[int, bytes] = {}
    offset = 0
    while offset + NLATTR.size <= len(data):
        length, attr_type = NLATTR.unpack_from(data, offset)
        if length < NLATTR.size:
            break
        attrs[attr_type & NLA_TYPE_MASK] = data[offset + NLATTR.size : offset + length]
        offset += _align(length)
    return attrs


def pack_message(msg_type: int, flags: int, seq: int, command: int, attrs: bytes, version: int = 1) -> bytes:
    body = GENLMSGHDR.pack(command, version, 0) + attrs
    return NLMSGHDR.pack(NLMSGHDR.size + len(body), msg_type, flags, seq, 0) + body


def parse_messages(data: bytes) -> Iterator[tuple[int, int, bytes]]:
    """Yield ``(type, seq, payload)`` for every netlink message in ``data``."""
    offset = 0
    while offset + NLMSGHDR.size <= len(data):
        length, msg_type, _flags, seq, _pid = NLMSGHDR.unpack_from(data, offset)
        if length < NLMSGHDR.size:
            break
        yield msg_type, seq, data[offset + NLMSGHDR.size : offset + length]
        offset += _align(length)


class GenericNetlink:
    """Request/response helper over an ``AF_NETLINK``/``NETLINK_GENERIC`` socket."""

    def __init__(self, sock) -> None:
        self._sock = sock
        self._seq = 0

    def request(self, msg_type: int, command: int, attrs: bytes, *, dump: bool) -> list[bytes]:
        """Send one request and return the generic-netlink attribute payloads received."""
        self._seq += 1
        flags = NLM_F_REQUEST | (NLM_F_DUMP if dump else 0)
        self._sock.send(pack_message(msg_type, flags, self._seq, command, attrs))

        replies: list[bytes] = []
        while True:
            for reply_type, seq, payload in parse_messages(self._sock.recv(RECV_SIZE)):
                if seq != self._seq:
                    continue
                if reply_type == NLMSG_DONE:
                    return replies
                if reply_type == NLMSG_ERROR:
                    (code,) = struct.unpack_from("=i", payload)
                    if code:
                        raise OSError(-code, os.strerror(-code))
                    return replies
                replies.append(payload[GENLMSGHDR.size :])
                if not dump:
                    return replies

    def family_id(self, name: str) -> int:
        (payload,) = self.request(
            GENL_ID_CTRL,
            CTRL_CMD_GETFAMILY,
            pack_attr(CTRL_ATTR_FAMILY_NAME, name.encode() + b"\0"),
            dump=False,
        )
        (family,) = struct.unpack_from("=H", parse_attrs(payload)[CTRL_ATTR_FAMILY_ID])
        return family


def _open_socket():
    sock = socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, NETLINK_GENERIC)
    sock.settimeout(5)
    sock.bind((0, 0))
    return sock


def station_count(
    interface: str,
    *,
    open_socket: Callable[[], object] = _open_socket,
    ifindex: Callable[[str], int] = lambda name: socket.if_nametoindex(name),
) -> int:
    """Return the number of stations associated with ``interface`` (``iw dev X station dump``)."""
    index = ifindex(interface)
    sock = open_socket()
    try:
        netlink = GenericNetlink(sock)
        family = netlink.family_id("nl80211")
        stations = netlink.request(
            family,
            NL80211_CMD_GET_STATION,
            pack_attr(NL80211_ATTR_IFINDEX, struct.pack("=I", index)),
            dump=True,
        )
    finally:
        sock.close()
    return len(stations)
