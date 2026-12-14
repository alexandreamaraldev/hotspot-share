//! Count associated Wi-Fi stations through nl80211 generic netlink (replaces `iw`).

use std::io;

pub const NLMSG_ERROR: u16 = 2;
pub const NLMSG_DONE: u16 = 3;
pub const NLM_F_REQUEST: u16 = 0x001;
pub const NLM_F_DUMP: u16 = 0x300;

pub const GENL_ID_CTRL: u16 = 0x10;
pub const CTRL_CMD_GETFAMILY: u8 = 3;
pub const CTRL_ATTR_FAMILY_ID: u16 = 1;
pub const CTRL_ATTR_FAMILY_NAME: u16 = 2;

pub const NL80211_CMD_GET_STATION: u8 = 17;
pub const NL80211_ATTR_IFINDEX: u16 = 3;

/// Strips NLA_F_NESTED / NLA_F_NET_BYTEORDER.
const NLA_TYPE_MASK: u16 = 0x3FFF;
pub const NLMSGHDR_LEN: usize = 16;
pub const GENLMSGHDR_LEN: usize = 4;
const NLATTR_LEN: usize = 4;

fn align(length: usize) -> usize {
    (length + 3) & !3
}

fn u16_at(data: &[u8], offset: usize) -> u16 {
    u16::from_ne_bytes([data[offset], data[offset + 1]])
}

fn u32_at(data: &[u8], offset: usize) -> u32 {
    u32::from_ne_bytes(data[offset..offset + 4].try_into().expect("4 bytes"))
}

pub fn pack_attr(attr_type: u16, payload: &[u8]) -> Vec<u8> {
    let length = NLATTR_LEN + payload.len();
    let mut attr = Vec::with_capacity(align(length));
    attr.extend_from_slice(&(length as u16).to_ne_bytes());
    attr.extend_from_slice(&attr_type.to_ne_bytes());
    attr.extend_from_slice(payload);
    attr.resize(align(length), 0);
    attr
}

/// Attributes by type; the last one wins on duplicates.
pub fn parse_attrs(data: &[u8]) -> Vec<(u16, &[u8])> {
    let mut attrs = Vec::new();
    let mut offset = 0;
    while offset + NLATTR_LEN <= data.len() {
        let length = u16_at(data, offset) as usize;
        if length < NLATTR_LEN || offset + length > data.len() {
            break;
        }
        attrs.push((
            u16_at(data, offset + 2) & NLA_TYPE_MASK,
            &data[offset + NLATTR_LEN..offset + length],
        ));
        offset += align(length);
    }
    attrs
}

pub fn attr(attrs: &[(u16, &[u8])], wanted: u16) -> Option<Vec<u8>> {
    attrs
        .iter()
        .rev()
        .find(|(kind, _)| *kind == wanted)
        .map(|(_, payload)| payload.to_vec())
}

pub fn pack_message(msg_type: u16, flags: u16, seq: u32, command: u8, attrs: &[u8]) -> Vec<u8> {
    let length = NLMSGHDR_LEN + GENLMSGHDR_LEN + attrs.len();
    let mut message = Vec::with_capacity(length);
    message.extend_from_slice(&(length as u32).to_ne_bytes());
    message.extend_from_slice(&msg_type.to_ne_bytes());
    message.extend_from_slice(&flags.to_ne_bytes());
    message.extend_from_slice(&seq.to_ne_bytes());
    message.extend_from_slice(&0u32.to_ne_bytes()); // pid
    message.extend_from_slice(&[command, 1, 0, 0]); // cmd, version, reserved
    message.extend_from_slice(attrs);
    message
}

/// `(type, flags, seq, payload)` for every netlink message in `data`.
pub fn parse_messages(data: &[u8]) -> Vec<(u16, u16, u32, &[u8])> {
    let mut messages = Vec::new();
    let mut offset = 0;
    while offset + NLMSGHDR_LEN <= data.len() {
        let length = u32_at(data, offset) as usize;
        if length < NLMSGHDR_LEN || offset + length > data.len() {
            break;
        }
        messages.push((
            u16_at(data, offset + 4),
            u16_at(data, offset + 6),
            u32_at(data, offset + 8),
            &data[offset + NLMSGHDR_LEN..offset + length],
        ));
        offset += align(length);
    }
    messages
}

/// A connected `AF_NETLINK`/`NETLINK_GENERIC` socket.
pub trait NetlinkSocket {
    fn send(&mut self, data: &[u8]) -> io::Result<()>;
    fn recv(&mut self) -> io::Result<Vec<u8>>;
}

/// Request/response helper over a generic netlink socket.
pub struct GenericNetlink<S: NetlinkSocket> {
    socket: S,
    seq: u32,
}

impl<S: NetlinkSocket> GenericNetlink<S> {
    pub fn new(socket: S) -> Self {
        Self { socket, seq: 0 }
    }

    /// Send one request and return the generic-netlink attribute payloads received.
    pub fn request(
        &mut self,
        msg_type: u16,
        command: u8,
        attrs: &[u8],
        dump: bool,
    ) -> io::Result<Vec<Vec<u8>>> {
        self.seq += 1;
        let flags = NLM_F_REQUEST | if dump { NLM_F_DUMP } else { 0 };
        self.socket
            .send(&pack_message(msg_type, flags, self.seq, command, attrs))?;

        let mut replies = Vec::new();
        loop {
            let data = self.socket.recv()?;
            if data.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "netlink socket closed",
                ));
            }
            for (reply_type, _flags, seq, payload) in parse_messages(&data) {
                if seq != self.seq {
                    continue;
                }
                match reply_type {
                    NLMSG_DONE => return Ok(replies),
                    NLMSG_ERROR => {
                        let code = payload
                            .get(..4)
                            .map_or(0, |b| i32::from_ne_bytes(b.try_into().expect("4 bytes")));
                        return if code == 0 {
                            Ok(replies)
                        } else {
                            Err(io::Error::from_raw_os_error(-code))
                        };
                    }
                    _ => {
                        replies.push(payload.get(GENLMSGHDR_LEN..).unwrap_or_default().to_vec());
                        if !dump {
                            return Ok(replies);
                        }
                    }
                }
            }
        }
    }

    pub fn family_id(&mut self, name: &str) -> io::Result<u16> {
        let mut family = name.as_bytes().to_vec();
        family.push(0);
        let replies = self.request(
            GENL_ID_CTRL,
            CTRL_CMD_GETFAMILY,
            &pack_attr(CTRL_ATTR_FAMILY_NAME, &family),
            false,
        )?;
        replies
            .first()
            .and_then(|payload| attr(&parse_attrs(payload), CTRL_ATTR_FAMILY_ID))
            .filter(|id| id.len() >= 2)
            .map(|id| u16::from_ne_bytes([id[0], id[1]]))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("generic netlink family {name} not found"),
                )
            })
    }

    pub fn into_socket(self) -> S {
        self.socket
    }
}

/// Number of stations associated with interface `ifindex` (`iw dev X station dump`).
pub fn station_count_on<S: NetlinkSocket>(socket: S, ifindex: u32) -> io::Result<usize> {
    let mut netlink = GenericNetlink::new(socket);
    let family = netlink.family_id("nl80211")?;
    let stations = netlink.request(
        family,
        NL80211_CMD_GET_STATION,
        &pack_attr(NL80211_ATTR_IFINDEX, &ifindex.to_ne_bytes()),
        true,
    )?;
    Ok(stations.len())
}

#[cfg(target_os = "linux")]
pub use socket::station_count;

#[cfg(target_os = "linux")]
mod socket {
    use std::ffi::CString;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    use super::{NetlinkSocket, station_count_on};

    const NETLINK_GENERIC: i32 = 16;
    const RECV_SIZE: usize = 64 * 1024;

    pub struct Socket(OwnedFd);

    fn check(result: i32) -> io::Result<i32> {
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(result)
        }
    }

    impl Socket {
        pub fn open() -> io::Result<Self> {
            // SAFETY: plain socket(2)/setsockopt(2)/bind(2) calls on a descriptor we own.
            unsafe {
                let fd = check(libc::socket(
                    libc::AF_NETLINK,
                    libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                    NETLINK_GENERIC,
                ))?;
                let socket = Socket(OwnedFd::from_raw_fd(fd));
                let timeout = libc::timeval {
                    tv_sec: 5,
                    tv_usec: 0,
                };
                check(libc::setsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_RCVTIMEO,
                    (&raw const timeout).cast(),
                    size_of::<libc::timeval>() as libc::socklen_t,
                ))?;
                let mut address: libc::sockaddr_nl = std::mem::zeroed();
                address.nl_family = libc::AF_NETLINK as libc::sa_family_t;
                check(libc::bind(
                    fd,
                    (&raw const address).cast(),
                    size_of::<libc::sockaddr_nl>() as libc::socklen_t,
                ))?;
                Ok(socket)
            }
        }
    }

    impl NetlinkSocket for Socket {
        fn send(&mut self, data: &[u8]) -> io::Result<()> {
            // SAFETY: `data` is valid for its length.
            let sent =
                unsafe { libc::send(self.0.as_raw_fd(), data.as_ptr().cast(), data.len(), 0) };
            if sent < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }

        fn recv(&mut self) -> io::Result<Vec<u8>> {
            let mut buffer = vec![0u8; RECV_SIZE];
            // SAFETY: `buffer` is valid for its length.
            let read = unsafe {
                libc::recv(
                    self.0.as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                    0,
                )
            };
            if read < 0 {
                return Err(io::Error::last_os_error());
            }
            buffer.truncate(read as usize);
            Ok(buffer)
        }
    }

    /// Stations associated with `interface`.
    pub fn station_count(interface: &str) -> io::Result<usize> {
        let name =
            CString::new(interface).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        // SAFETY: NUL-terminated name.
        let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
        if index == 0 {
            return Err(io::Error::last_os_error());
        }
        station_count_on(Socket::open()?, index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    const FAMILY: u16 = 0x1C;
    const ENODEV: i32 = 19;

    /// Answers CTRL_CMD_GETFAMILY and NL80211_CMD_GET_STATION dumps.
    struct FakeNetlinkSocket {
        stations: usize,
        station_error: i32,
        chunks: usize,
        sent: Vec<Vec<u8>>,
        pending: VecDeque<Vec<u8>>,
    }

    impl FakeNetlinkSocket {
        fn new(stations: usize) -> Self {
            FakeNetlinkSocket {
                stations,
                station_error: 0,
                chunks: 1,
                sent: Vec::new(),
                pending: VecDeque::new(),
            }
        }
    }

    fn header(length: usize, msg_type: u16, flags: u16, seq: u32) -> Vec<u8> {
        let mut header = Vec::new();
        header.extend_from_slice(&(length as u32).to_ne_bytes());
        header.extend_from_slice(&msg_type.to_ne_bytes());
        header.extend_from_slice(&flags.to_ne_bytes());
        header.extend_from_slice(&seq.to_ne_bytes());
        header.extend_from_slice(&0u32.to_ne_bytes());
        header
    }

    impl NetlinkSocket for FakeNetlinkSocket {
        fn send(&mut self, data: &[u8]) -> io::Result<()> {
            self.sent.push(data.to_vec());
            let messages = parse_messages(data);
            let [(msg_type, _, seq, payload)] = messages.as_slice() else {
                panic!("one message per send")
            };
            let (msg_type, seq) = (*msg_type, *seq);
            let command = payload[0];
            let attrs = parse_attrs(&payload[GENLMSGHDR_LEN..]);
            if msg_type == GENL_ID_CTRL && command == CTRL_CMD_GETFAMILY {
                assert_eq!(attr(&attrs, CTRL_ATTR_FAMILY_NAME).unwrap(), b"nl80211\0");
                let reply = [
                    pack_attr(CTRL_ATTR_FAMILY_NAME, b"nl80211\0"),
                    pack_attr(CTRL_ATTR_FAMILY_ID, &FAMILY.to_ne_bytes()),
                ]
                .concat();
                self.pending
                    .push_back(pack_message(GENL_ID_CTRL, 0, seq, 1, &reply));
            } else if msg_type == FAMILY && command == NL80211_CMD_GET_STATION {
                assert_eq!(
                    attr(&attrs, NL80211_ATTR_IFINDEX).unwrap(),
                    7u32.to_ne_bytes()
                );
                if self.station_error != 0 {
                    let mut error = (-self.station_error).to_ne_bytes().to_vec();
                    error.extend_from_slice(&data[..NLMSGHDR_LEN]);
                    let mut message = header(NLMSGHDR_LEN + error.len(), NLMSG_ERROR, 0, seq);
                    message.extend_from_slice(&error);
                    self.pending.push_back(message);
                    return Ok(());
                }
                let stations: Vec<Vec<u8>> = (0..self.stations)
                    .map(|_| pack_message(FAMILY, 0x2, seq, command, &pack_attr(6, &[0xaa; 6])))
                    .collect();
                let per_chunk = self.stations.div_ceil(self.chunks).max(1);
                for chunk in stations.chunks(per_chunk) {
                    self.pending.push_back(chunk.concat());
                }
                let mut done = header(NLMSGHDR_LEN + 4, NLMSG_DONE, 0x2, seq);
                done.extend_from_slice(&[0; 4]);
                self.pending.push_back(done);
            } else {
                panic!("unexpected request {msg_type} {command}");
            }
            Ok(())
        }

        fn recv(&mut self) -> io::Result<Vec<u8>> {
            Ok(self.pending.pop_front().expect("a reply is pending"))
        }
    }

    fn count(socket: FakeNetlinkSocket) -> io::Result<usize> {
        station_count_on(socket, 7)
    }

    #[test]
    fn station_count() {
        for stations in [0, 1, 5] {
            assert_eq!(count(FakeNetlinkSocket::new(stations)).unwrap(), stations);
        }
    }

    #[test]
    fn station_dump_spanning_several_reads() {
        assert_eq!(
            count(FakeNetlinkSocket {
                chunks: 3,
                ..FakeNetlinkSocket::new(6)
            })
            .unwrap(),
            6
        );
    }

    #[test]
    fn station_dump_uses_dump_flag() {
        let mut netlink = GenericNetlink::new(FakeNetlinkSocket::new(0));
        let family = netlink.family_id("nl80211").unwrap();
        netlink
            .request(
                family,
                NL80211_CMD_GET_STATION,
                &pack_attr(NL80211_ATTR_IFINDEX, &7u32.to_ne_bytes()),
                true,
            )
            .unwrap();
        let socket = netlink.into_socket();
        let flags = parse_messages(&socket.sent[1])[0].1;
        assert_eq!(flags & NLM_F_DUMP, NLM_F_DUMP);
    }

    #[test]
    fn netlink_error_is_an_os_error() {
        let error = count(FakeNetlinkSocket {
            station_error: ENODEV,
            ..FakeNetlinkSocket::new(0)
        })
        .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(ENODEV));
    }

    #[test]
    fn attributes_round_trip_with_padding() {
        let data = [pack_attr(1, b"abc"), pack_attr(2 | 0x8000, b"")].concat();
        assert_eq!(data.len() % 4, 0);
        assert_eq!(parse_attrs(&data), [(1, &b"abc"[..]), (2, &b""[..])]);
    }

    #[test]
    fn parse_messages_stops_on_truncated_header() {
        let message = [pack_message(FAMILY, 0, 1, 1, b""), vec![0x01, 0x00]].concat();
        assert_eq!(parse_messages(&message).len(), 1);
    }

    #[test]
    fn parse_messages_rejects_lengths_past_the_buffer() {
        let mut message = pack_message(FAMILY, 0, 1, 1, b"");
        message[0] = 200;
        assert!(parse_messages(&message).is_empty());
        assert!(parse_attrs(&[8, 0, 1, 0]).is_empty());
    }
}
