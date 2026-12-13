//! Read the name of the iPhones plugged in over USB.
//!
//! The name the owner gave the phone lives on the phone: usbmuxd tunnels to
//! the phone's `lockdownd`, which answers `GetValue DeviceName` even before the
//! computer is trusted. On Windows, usbmuxd listens on `127.0.0.1:27015`; on
//! Linux it listens on a Unix socket at `/var/run/usbmuxd`. Everything is best
//! effort: any failure just means "no names".

use std::io::{self, Cursor, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use plist::{Dictionary, Value};

use crate::phones::clean_name;

pub const USBMUXD_ADDRESS: ([u8; 4], u16) = ([127, 0, 0, 1], 27015);
#[cfg(unix)]
pub const USBMUXD_PATH: &str = "/var/run/usbmuxd";
pub const LOCKDOWN_PORT: u16 = 62078;
pub const TIMEOUT: Duration = Duration::from_secs(2);
const MAX_MESSAGE: u32 = 1024 * 1024;
const USBMUX_VERSION_PLIST: u32 = 1;
const USBMUX_TYPE_PLIST: u32 = 8;
const LABEL: &str = "hotspot-share";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Normalized, see [`normalize_serial`].
    pub serial: String,
    pub name: String,
}

/// Windows writes `0000810100012D54...`, usbmuxd `00008101-00012D54...`.
pub fn normalize_serial(serial: &str) -> String {
    serial.replace('-', "").trim().to_uppercase()
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn to_xml(dictionary: Dictionary) -> io::Result<Vec<u8>> {
    let mut body = Vec::new();
    Value::Dictionary(dictionary)
        .to_writer_xml(&mut body)
        .map_err(io::Error::other)?;
    Ok(body)
}

fn parse(body: &[u8]) -> io::Result<Dictionary> {
    // usbmuxd answers in XML, lockdownd may answer in binary: from_reader takes both.
    Value::from_reader(Cursor::new(body))
        .map_err(io::Error::other)?
        .into_dictionary()
        .ok_or_else(|| invalid("plist is not a dictionary"))
}

fn read_body<R: Read>(reader: &mut R, length: u32) -> io::Result<Vec<u8>> {
    let mut body = vec![0; length as usize];
    reader.read_exact(&mut body)?;
    Ok(body)
}

fn mux<S: Read + Write>(connection: &mut S, mut request: Dictionary) -> io::Result<Dictionary> {
    request.insert("ClientVersionString".into(), LABEL.into());
    request.insert("ProgName".into(), LABEL.into());
    let body = to_xml(request)?;
    let mut packet = Vec::with_capacity(16 + body.len());
    let length = u32::try_from(16 + body.len()).map_err(|_| invalid("request too large"))?;
    for field in [length, USBMUX_VERSION_PLIST, USBMUX_TYPE_PLIST, 1] {
        packet.extend_from_slice(&field.to_le_bytes());
    }
    packet.extend_from_slice(&body);
    connection.write_all(&packet)?;

    let mut header = [0; 16];
    connection.read_exact(&mut header)?;
    let length = u32::from_le_bytes(header[..4].try_into().expect("4 bytes"));
    if !(16..=MAX_MESSAGE).contains(&length) {
        return Err(invalid("bad usbmuxd packet"));
    }
    parse(&read_body(connection, length - 16)?)
}

fn lockdown<S: Read + Write>(
    connection: &mut S,
    mut request: Dictionary,
) -> io::Result<Dictionary> {
    request.insert("Label".into(), LABEL.into());
    let body = to_xml(request)?;
    let length = u32::try_from(body.len()).map_err(|_| invalid("request too large"))?;
    connection.write_all(&[&length.to_be_bytes()[..], &body].concat())?;

    let mut header = [0; 4];
    connection.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header);
    if length > MAX_MESSAGE {
        return Err(invalid("bad lockdown message"));
    }
    parse(&read_body(connection, length)?)
}

fn connect_tcp(address: SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
    let connection = TcpStream::connect_timeout(&address, timeout)?;
    connection.set_read_timeout(Some(timeout))?;
    connection.set_write_timeout(Some(timeout))?;
    Ok(connection)
}

#[cfg(unix)]
fn connect_unix(
    path: &std::path::Path,
    timeout: Duration,
) -> io::Result<std::os::unix::net::UnixStream> {
    let stream = std::os::unix::net::UnixStream::connect(path)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    Ok(stream)
}

fn dictionary(pairs: &[(&str, Value)]) -> Dictionary {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect()
}

fn lookup_name_with<S, F>(device_id: u64, connect: &F) -> io::Result<Option<String>>
where
    S: Read + Write,
    F: Fn() -> io::Result<S>,
{
    let mut connection = connect()?;
    // PortNumber is big-endian on the wire: usbmuxd expects htons(port).
    let port = u16::from_ne_bytes(LOCKDOWN_PORT.to_be_bytes());
    let reply = mux(
        &mut connection,
        dictionary(&[
            ("MessageType", "Connect".into()),
            ("DeviceID", device_id.into()),
            ("PortNumber", u64::from(port).into()),
        ]),
    )?;
    if reply.get("Number").and_then(Value::as_unsigned_integer) != Some(0) {
        return Ok(None);
    }
    let answer = lockdown(
        &mut connection,
        dictionary(&[("Request", "GetValue".into()), ("Key", "DeviceName".into())]),
    )?;
    Ok(answer
        .get("Value")
        .and_then(Value::as_string)
        .and_then(clean_name))
}

fn usb_device(device: &Value) -> Option<(u64, String)> {
    let device = device.as_dictionary()?;
    let properties = device.get("Properties").and_then(Value::as_dictionary);
    let connection_type = properties
        .and_then(|p| p.get("ConnectionType"))
        .and_then(Value::as_string);
    if connection_type.is_some_and(|kind| kind != "USB") {
        return None;
    }
    let id = device.get("DeviceID")?.as_unsigned_integer()?;
    let serial = properties?.get("SerialNumber")?.as_string()?;
    Some((id, serial.to_owned()))
}

fn connected_devices_with<S, F>(connect: F) -> Vec<Device>
where
    S: Read + Write,
    F: Fn() -> io::Result<S>,
{
    let devices = connect()
        .and_then(|mut c| mux(&mut c, dictionary(&[("MessageType", "ListDevices".into())])))
        .ok()
        .and_then(|reply| reply.get("DeviceList").and_then(Value::as_array).cloned())
        .unwrap_or_default();

    devices
        .iter()
        .filter_map(usb_device)
        .filter_map(|(id, serial)| {
            let name = lookup_name_with(id, &connect).ok()??;
            Some(Device {
                serial: normalize_serial(&serial),
                name,
            })
        })
        .collect()
}

/// The devices connected over USB with their names; empty when usbmuxd is not running.
/// Used on Windows, where usbmuxd listens on TCP.
pub fn connected_devices_at(address: SocketAddr, timeout: Duration) -> Vec<Device> {
    connected_devices_with(move || connect_tcp(address, timeout))
}

/// [`connected_devices_at`] the local Windows usbmuxd.
#[cfg(windows)]
pub fn connected_devices() -> Vec<Device> {
    connected_devices_at(USBMUXD_ADDRESS.into(), TIMEOUT)
}

/// The devices connected over USB with their names; empty when usbmuxd is not running.
/// Used on Linux, where usbmuxd listens on a Unix domain socket.
#[cfg(unix)]
pub fn connected_devices_unix_at(path: &std::path::Path, timeout: Duration) -> Vec<Device> {
    connected_devices_with(move || connect_unix(path, timeout))
}

/// [`connected_devices_unix_at`] the local Linux usbmuxd.
#[cfg(unix)]
pub fn connected_devices_unix() -> Vec<Device> {
    connected_devices_unix_at(std::path::Path::new(USBMUXD_PATH), TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::net::TcpListener;
    use std::thread;

    fn read_plist<S: Read>(connection: &mut S, length: u32) -> Dictionary {
        parse(&read_body(connection, length).unwrap()).unwrap()
    }

    fn mux_reply<S: Write>(connection: &mut S, payload: Dictionary) {
        let body = to_xml(payload).unwrap();
        let mut packet = Vec::new();
        for field in [16 + body.len() as u32, 1, 8, 1] {
            packet.extend_from_slice(&field.to_le_bytes());
        }
        packet.extend_from_slice(&body);
        connection.write_all(&packet).unwrap();
    }

    fn handle<S: Read + Write>(
        connection: &mut S,
        devices: &[Value],
        names: &HashMap<u64, Value>,
        connect_result: u64,
    ) -> io::Result<()> {
        let mut header = [0; 16];
        connection.read_exact(&mut header)?;
        let length = u32::from_le_bytes(header[..4].try_into().unwrap());
        let request = read_plist(connection, length - 16);
        if request.get("MessageType").and_then(Value::as_string) == Some("ListDevices") {
            mux_reply(
                connection,
                dictionary(&[("DeviceList", Value::Array(devices.to_vec()))]),
            );
            return Ok(());
        }
        let expected_port = u64::from(u16::from_ne_bytes(LOCKDOWN_PORT.to_be_bytes()));
        assert_eq!(
            request
                .get("PortNumber")
                .and_then(Value::as_unsigned_integer),
            Some(expected_port)
        );
        mux_reply(
            connection,
            dictionary(&[
                ("MessageType", "Result".into()),
                ("Number", connect_result.into()),
            ]),
        );
        if connect_result != 0 {
            return Ok(());
        }
        let mut size = [0; 4];
        connection.read_exact(&mut size)?;
        let asked = read_plist(connection, u32::from_be_bytes(size));
        assert_eq!(
            asked.get("Key").and_then(Value::as_string),
            Some("DeviceName")
        );
        let id = request
            .get("DeviceID")
            .and_then(Value::as_unsigned_integer)
            .unwrap();
        // binary plist: the XML flavour cannot carry control characters
        let mut body = Vec::new();
        Value::Dictionary(dictionary(&[
            ("Request", "GetValue".into()),
            ("Value", names[&id].clone()),
        ]))
        .to_writer_binary(&mut body)
        .unwrap();
        connection.write_all(&(body.len() as u32).to_be_bytes())?;
        connection.write_all(&body)
    }

    /// A fake usbmuxd + lockdownd on a local TCP port, serving until the test ends.
    fn daemon(devices: Vec<Value>, names: &[(u64, Value)], connect_result: u64) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let names: HashMap<u64, Value> = names.iter().cloned().collect();
        thread::spawn(move || {
            for connection in listener.incoming() {
                let Ok(mut connection) = connection else {
                    return;
                };
                let _ = handle(&mut connection, &devices, &names, connect_result);
            }
        });
        address
    }

    fn usb(device_id: u64, serial: &str) -> Value {
        Value::Dictionary(dictionary(&[
            ("DeviceID", device_id.into()),
            (
                "Properties",
                Value::Dictionary(dictionary(&[
                    ("ConnectionType", "USB".into()),
                    ("SerialNumber", serial.into()),
                ])),
            ),
        ]))
    }

    const SERIAL: &str = "00008101-00012D542E28801E";

    fn devices(address: SocketAddr) -> Vec<Device> {
        connected_devices_at(address, Duration::from_secs(2))
    }

    #[test]
    fn reads_the_name_the_owner_gave_the_phone() {
        let address = daemon(
            vec![usb(3, SERIAL)],
            &[(3, " -..- / ...- .. -.. . --- ...".into())],
            0,
        );
        assert_eq!(
            devices(address),
            [Device {
                serial: "0000810100012D542E28801E".into(),
                name: "-..- / ...- .. -.. . --- ...".into()
            }]
        );
    }

    #[test]
    fn name_is_stripped_of_control_characters() {
        let address = daemon(
            vec![usb(1, SERIAL)],
            &[(1, "\x1b[31mAlice\x07's\niPhone".into())],
            0,
        );
        assert_eq!(devices(address)[0].name, "[31mAlice'siPhone");
    }

    #[test]
    fn each_phone_keeps_its_own_name() {
        let address = daemon(
            vec![usb(1, "AAAA-1111"), usb(2, "BBBB-2222")],
            &[(1, "Alice".into()), (2, "Bob".into())],
            0,
        );
        assert_eq!(
            devices(address),
            [
                Device {
                    serial: "AAAA1111".into(),
                    name: "Alice".into()
                },
                Device {
                    serial: "BBBB2222".into(),
                    name: "Bob".into()
                },
            ]
        );
    }

    #[test]
    fn serials_compare_without_dashes_and_case() {
        assert_eq!(
            normalize_serial("00008101-00012d542e28801e"),
            "0000810100012D542E28801E"
        );
    }

    #[test]
    fn network_devices_are_ignored() {
        let wifi = Value::Dictionary(dictionary(&[
            ("DeviceID", 9u64.into()),
            (
                "Properties",
                Value::Dictionary(dictionary(&[("ConnectionType", "Network".into())])),
            ),
        ]));
        assert_eq!(devices(daemon(vec![wifi], &[], 0)), []);
    }

    #[test]
    fn refused_connection_gives_no_name() {
        assert_eq!(
            devices(daemon(vec![usb(1, SERIAL)], &[(1, "x".into())], 3)),
            []
        );
    }

    #[test]
    fn non_string_name_is_dropped() {
        assert_eq!(
            devices(daemon(vec![usb(1, SERIAL)], &[(1, 42u64.into())], 0)),
            []
        );
    }

    #[test]
    fn no_daemon_means_no_names() {
        let address = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap(); // closed right away
        assert_eq!(
            connected_devices_at(address, Duration::from_millis(500)),
            []
        );
    }

    #[cfg(unix)]
    mod unix_tests {
        use super::*;
        use std::os::unix::net::UnixListener;

        /// A fake usbmuxd on a temporary Unix socket, serving until the test ends.
        fn unix_daemon(
            socket_path: &std::path::Path,
            devices: Vec<Value>,
            names: Vec<(u64, Value)>,
            connect_result: u64,
        ) {
            let listener = UnixListener::bind(socket_path).unwrap();
            let names: HashMap<u64, Value> = names.into_iter().collect();
            thread::spawn(move || {
                for connection in listener.incoming() {
                    let Ok(mut connection) = connection else {
                        return;
                    };
                    let _ = handle(&mut connection, &devices, &names, connect_result);
                }
            });
        }

        fn temp_socket(tag: &str) -> std::path::PathBuf {
            std::env::temp_dir().join(format!(
                "hotspot-share-usbmuxd-test-{}-{tag}",
                std::process::id()
            ))
        }

        #[test]
        fn reads_iphone_name_through_unix_socket() {
            let path = temp_socket("name");
            let _ = std::fs::remove_file(&path);
            unix_daemon(
                &path,
                vec![usb(1, SERIAL)],
                vec![(1, "Alexandre's iPhone".into())],
                0,
            );
            let devices = connected_devices_unix_at(&path, Duration::from_secs(2));
            assert_eq!(
                devices,
                [Device {
                    serial: "0000810100012D542E28801E".into(),
                    name: "Alexandre's iPhone".into(),
                }]
            );
            let _ = std::fs::remove_file(&path);
        }

        #[test]
        fn unix_no_socket_means_no_names() {
            let path = temp_socket("missing");
            let _ = std::fs::remove_file(&path);
            assert_eq!(
                connected_devices_unix_at(&path, Duration::from_millis(500)),
                []
            );
        }

        #[test]
        fn unix_multiple_phones() {
            let path = temp_socket("multi");
            let _ = std::fs::remove_file(&path);
            unix_daemon(
                &path,
                vec![usb(1, "AAAA-1111"), usb(2, "BBBB-2222")],
                vec![(1, "Alice".into()), (2, "Bob".into())],
                0,
            );
            let devices = connected_devices_unix_at(&path, Duration::from_secs(2));
            assert_eq!(
                devices,
                [
                    Device {
                        serial: "AAAA1111".into(),
                        name: "Alice".into()
                    },
                    Device {
                        serial: "BBBB2222".into(),
                        name: "Bob".into()
                    },
                ]
            );
            let _ = std::fs::remove_file(&path);
        }
    }
}
