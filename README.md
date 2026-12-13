# hotspot-share

Share this computer's internet connection through a Wi-Fi hotspot, from the
command line. The connection you share can be anything the computer is online
through: a cable, another Wi-Fi network, or **a phone plugged in over USB**
(iPhone or Android). Works on Windows (Mobile Hotspot) and Linux
(NetworkManager).

```
$ hotspot-share list
Transmitters (Wi-Fi adapters, HOTSPOT_INTERFACE / --interface):
 * Wi-Fi  Realtek 8852BE Wireless LAN WiFi 6 PCI-E NIC  [04204130-...]

Sources (upstream connections, HOTSPOT_SOURCE / --source):
 * My iPhone  via Ethernet [iPhone]  (connected)  [521b86ef-...]
   Pixel 6  via Ethernet 2 [Android]  (connected)  [7c1f02aa-...]

$ hotspot-share start
State: ON
SSID: alexandre
Transmitter: Wi-Fi
Connected clients: 0 / 8
```

No external commands are spawned: Windows uses WinRT
(`Windows.Networking.NetworkOperators`) and the IP Helper API (`iphlpapi`);
Linux talks to NetworkManager over the system D-Bus (via
[jeepney](https://jeepney.readthedocs.io/)) and to `nl80211` over generic
netlink to count clients.

## Quick start

1. Get the program: download `hotspot-share.exe` from the
   [releases](https://github.com/alexandreamaraldev/hotspot-share/releases)
   (Windows), or clone the repository and use [uv](https://docs.astral.sh/uv/)
   (`uv run hotspot-share ...`, Python 3.11+).
2. Create a `.env` next to it (copy `.env.example`) with the hotspot name and a
   password of at least 8 characters:

   ```powershell
   Copy-Item .env.example .env   # then edit HOTSPOT_SSID and HOTSPOT_PASSWORD
   ```

   `.env` is ignored by Git, so your password is never committed.
3. `hotspot-share list` to see what can be shared, then `hotspot-share start`.

### Requirements

- **Windows:** Mobile Hotspot support (Windows 10 or later).
- **Linux:** NetworkManager running, and a Wi-Fi adapter that supports AP mode
  (`iw list` shows `AP` under “Supported interface modes”). Your user needs
  NetworkManager permission to add connections (polkit; the default for
  local desktop sessions).

## Commands

| Command | What it does |
| --- | --- |
| `list` | Wi-Fi adapters (transmitters) and connections (sources) |
| `start` | Turn the hotspot on |
| `stop` | Turn it off |
| `status` | State, SSID, transmitter and connected clients (default command) |
| `driver` | Is what a phone needs to tether over USB present? (iPhone and Android) |
| `driver --install` | Windows: download and install Apple's iPhone driver (`--force` reinstalls) |
| `update` | Replace the program with the latest GitHub release (1.0.0 and later) |
| `uninstall` | Turn the hotspot off and remove the program (1.0.0 and later) |

Also `--version` and `--help`. `list`, `status`, `stop` and `driver` work
without a `.env`; only `start` needs `HOTSPOT_SSID` and `HOTSPOT_PASSWORD`.

## Updating and uninstalling

`hotspot-share update` asks GitHub for the latest release, downloads the
executable built for your system (`hotspot-share.exe`, or
`hotspot-share-linux-x86_64`), checks it against the `.sha256` published
with it and swaps it in. It never installs an older or equal version. On
Linux it downloads with `curl`; in a root-owned folder such as
`/usr/local/bin` run it with `sudo`.

`hotspot-share uninstall` asks before removing the program, then turns the
hotspot off (on Linux it also deletes the `hotspot-share` profile saved in
NetworkManager). The `.env` next to it, which holds the hotspot name and
password, is deleted only if you say yes:

```bash
hotspot-share uninstall          # asks twice: the program, then .env
hotspot-share uninstall --yes    # no questions, keeps .env
hotspot-share uninstall --yes --purge   # no questions, deletes .env too
```

Apple's iPhone driver is not removed (other programs may use it): remove
it from Settings > Apps > Installed apps. A copy installed with winget is
left to winget: use `winget upgrade` / `winget uninstall` instead.

## Choosing the transmitter and the source

| Role | What it is | `.env` | Flag | Default |
| --- | --- | --- | --- | --- |
| Transmitter | Wi-Fi adapter that broadcasts the hotspot | `HOTSPOT_INTERFACE` | `-i`, `--interface` | first Wi-Fi adapter |
| Source (receiver) | Connection whose internet is shared | `HOTSPOT_SOURCE` | `-s`, `--source` | current internet connection |

The default candidates are marked with `*` in `list`. Names are
case-insensitive, and flags override `.env`:

```bash
hotspot-share start --source "Ethernet 3" --interface "Wi-Fi 2"
```

If a name doesn't match exactly one candidate, the error lists the available ones.

**Windows:** a transmitter matches the adapter name (`Wi-Fi 2`), its
description or its GUID. A source matches the connection profile name, the
adapter name, its GUID or, for a phone, the phone's name (see below). The
source must have internet access.

**Linux:** the transmitter is the device name (`wlan1`). The source must not
use the transmitter's device. If the chosen source is not the current default
route, the backend temporarily lowers its `ipv4.route-metric` via
`Device.Reapply` while the hotspot is running, restoring it on `stop`. No
elevated privileges beyond the normal NetworkManager polkit policy are needed.
Starting the hotspot recreates the dedicated `hotspot-share` NetworkManager
profile so changes to its SSID and password take effect.

## Sharing a phone's connection over USB

Plug the phone in, turn its tethering on, and it appears in `list` as a source.
Windows calls that connection `Ethernet`, `Ethernet 2`, ... whatever the phone,
so `list` recognizes the phone from its driver and shows what it can:

```
* My iPhone  via Ethernet [iPhone]  (connected)
  Pixel 6  via Ethernet 2 [Android]  (connected)
```

The first column is the phone's name, `via` is the adapter, and `[iPhone]` /
`[Android]` says what kind of phone it is. If the name cannot be read, the
connection's own name is shown instead. `--source` accepts the phone's name:
a phone's Wi-Fi hotspot profile is usually named after the phone too, and the
USB connection wins when both exist.

### iPhone

Turn on **Personal Hotspot**, plug the iPhone in and tap **Trust**.

- **Name:** the name you gave the phone, read from the phone through Apple's
  background service (`127.0.0.1:27015` on Windows, `/var/run/usbmuxd` on
  Linux) and matched to its adapter by USB serial number, so it also works
  with several iPhones plugged in. Nothing is guessed: if a serial cannot be
  matched among several phones, the connection keeps its OS-assigned name.
- **Windows needs Apple's driver** (*Apple Mobile Device Support*, which creates
  the "Apple Mobile Device Ethernet" adapter). Without it the iPhone shows up
  only as a camera and no source appears. `hotspot-share driver` tells whether
  it is installed; `hotspot-share driver --install` installs it:

  1. downloads `AppleMobileDeviceSupport64.msi` **directly from Apple's CDN**
     (`swcdn.apple.com`). The installer is never redistributed by this project;
  2. rejects it unless it matches the SHA-256 pinned in
     `platforms/windows/iphone.py` **and** carries a valid Authenticode
     signature from *Apple Inc.*; the file is kept locked against writes from
     verification until the install finishes;
  3. runs `msiexec` through a UAC prompt with `INSTALL_DRIVERS=1 ADDLOCAL=ALL`;
     approve it to continue. Apple's package skips its drivers on Windows 10+
     unless `INSTALL_DRIVERS` is set, so a plain install (or one done by
     iTunes) can leave the product registered without the Ethernet driver.

  The driver counts as installed when the product is registered **and** its USB
  and Ethernet packages (`appleusb`, `netaapl64`) are staged in the Windows
  driver store, which also recognizes newer builds (20.x) installed by Apple's
  own installer or iTunes. Windows Installer will not downgrade such a build:
  `driver --install --force` then says so. Already installed? Nothing happens
  unless you pass `--force`. Apple's license terms apply to the installed
  software. Only x64 Windows is supported; on ARM64 install the *Apple Devices*
  app from the Microsoft Store instead.
- **Linux** downloads nothing: the `ipheth` kernel module and `usbmuxd` from
  your distribution are enough. `driver` reports which one is missing. When
  `usbmuxd` is running, the phone's real name is shown in `list`, just like on
  Windows.

### Android

Turn on **USB tethering** (usually *Settings > Network & internet > Hotspot &
tethering*) after plugging the phone in. USB tethering is RNDIS, and no download
is needed: Windows ships the driver (`netrndis.inf`) and Linux the `rndis_host`
module.

- **Name:** the product name the phone reports over USB (`Pixel 6`, ...). Some
  makers report something generic such as `SAMSUNG_Android`; the kind label
  `[Android]` is shown either way.
- `hotspot-share driver` shows the driver status and the phones connected, or
  how to connect one:

  ```
  Android USB driver (RNDIS, built into Windows): installed - Pixel 6 connected as Ethernet 2
  ```

Android phones are recognized by their RNDIS adapter. A phone that offers
tethering in another mode (NCM, ECM) still works as a source, it just isn't
labelled.

## Troubleshooting

| Message or symptom | Likely cause |
| --- | --- |
| `No internet connection found to share` | Nothing is online, or the phone's tethering is off. Turn on Personal Hotspot (iPhone) or USB tethering (Android), then `list`. |
| iPhone is not in `list` | Not trusted, the cable only charges, or Apple's driver is missing: `hotspot-share driver`. |
| Android is not in `list` | USB tethering is off (it turns itself off when the cable is unplugged), or the cable only charges. |
| `Source '...' has no internet access` | The chosen connection is up but offline. |
| `Mobile Hotspot is unavailable for ...` | Windows refuses to tether that connection (some carrier-managed connections). |
| `... is not the default route` (Linux) | NetworkManager shares through the default route; see the Linux note above. |

## Development

```bash
uv sync
uv run pytest
```

Everything that talks to the operating system is faked in the tests (WinRT,
NetworkManager, the Windows registry, `cfgmgr32`, Apple's `usbmuxd`, sysfs), so
they run anywhere; the few tests that call real Windows APIs are skipped on
other systems. Android is covered with real adapter descriptions and USB IDs
rather than a phone.

```
src/hotspot_share/
  cli.py, backends.py, models.py   command line, the backend contract, shared data
  phones.py, usbmux.py             what is a phone; reading an iPhone's name
  platforms/windows/               backend, network (iphlpapi), pnp (registry, cfgmgr32),
                                   phones, iphone (driver installer), authenticode, elevation
  platforms/linux/                 backend, networkmanager (D-Bus), nl80211, kernel, phones, iphone
```

After changing dependencies, refresh the pinned export (CI checks it):

```bash
uv lock
uv export -o requirements.txt
```

### Rust port

`rust/` is a rewrite in Rust that will replace the Python package and
PyInstaller in 1.0.0. It keeps the same commands, flags, `.env` keys and
messages, so both builds can be compared side by side.

| | Windows | Linux |
|---|---|---|
| `list`, `start`, `stop`, `status` | ported (WinRT and iphlpapi through the `windows` crate) | ported (NetworkManager over D-Bus with `zbus`, nl80211 netlink) |
| phones in `list`, `driver` | ported (cfgmgr32, msi.dll, wintrust, WinHTTP, UAC) | ported (sysfs, kernel modules, usbmuxd) |

Until 1.0.0 the stable release is still the Python build; the Rust one ships
as GitHub pre-releases (`v1.0.0-alpha.N`, then `v1.0.0-rc.N`) with a Windows
exe and a static Linux binary (`hotspot-share-linux-x86_64`, musl, runs on any
distribution).

The Windows logic in `platforms/windows/backend.rs` only talks to the system
through the `Os` trait, implemented by `winrt.rs` with the real APIs and by
fakes in the tests, so it is tested on every platform. Linux follows the same
pattern: `platforms/linux/backend.rs` uses the `NetworkManager` and `Host`
traits, implemented by zbus/nl80211/sysfs on Linux and by an in-memory
NetworkManager in the tests. The iPhone installer
works the same way (`iphone.rs` against the `Http` and `Steps` traits,
`native.rs` for the real calls). One test downloads the real installer from
Apple and checks its hash and signature; it is skipped unless asked for:

```bash
cargo test -- --ignored real_driver
```

```bash
cd rust
cargo test
cargo clippy --all-targets -- -D warnings
cargo run -- list
```

The toolchain is pinned in `rust/rust-toolchain.toml`; rustup installs it on
first use. Debug builds read the repository's `.env`, release builds the one
next to the executable.

## Releasing

1. Bump `[project].version` in `pyproject.toml`, then run `uv lock` and
   `uv export -o requirements.txt`.
2. If Apple pulled the pinned iPhone driver (`driver --install` reports it),
   update `DRIVER_URL`, `DRIVER_SHA256` and `DRIVER_VERSION` in
   `src/hotspot_share/platforms/windows/iphone.py` from the
   `Apple.AppleMobileDeviceSupport` winget manifest
   (`winget show Apple.AppleMobileDeviceSupport`).
3. Commit, then tag with the same version: `git tag v0.3.0 && git push --tags`.

The release workflow runs the tests, refuses tags that don't match the
`pyproject.toml` version, builds `hotspot-share.exe`, smoke-tests it, and
publishes it with a SHA-256 checksum.

Pre-release tags (with a `-`, e.g. `v1.0.0-alpha.1`) build the Rust port
instead: bump `[package].version` in `rust/Cargo.toml` (then `cargo update -w`
in `rust/`), commit and tag. They are published as GitHub pre-releases and
never marked latest.

## Building

The project uses [PyInstaller](https://pyinstaller.org/) to generate a standalone Windows executable.

```bash
uv sync
uv run pyinstaller --clean --noconfirm packaging/hotspot-share.spec
```

The executable is generated at `dist/hotspot-share.exe`. Place the `.env` file
alongside it (use `.env.example` as a template).
