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
SSID: MyHotspot
Transmitter: Wi-Fi
Connected clients: 0 / 8
```

One small executable, no runtime to install. Windows uses WinRT
(`Windows.Networking.NetworkOperators`) and the IP Helper API (`iphlpapi`);
Linux talks to NetworkManager over the system D-Bus and to `nl80211` over
generic netlink to count clients. No external commands are spawned, except
`msiexec` to install Apple's iPhone driver and `curl` for `update` on Linux.

## Quick start

1. Get the program from the
   [releases](https://github.com/alexandreamaraldev/hotspot-share/releases):
   `hotspot-share.exe` on Windows, `hotspot-share-linux-x86_64` on Linux (a
   static binary for any distribution; `chmod +x` it first). Each has a
   `.sha256` next to it.
2. Install it, from the folder you downloaded it to:

   ```powershell
   .\hotspot-share.exe install          # Windows: asks for administrator rights
   ```

   ```bash
   sudo ./hotspot-share-linux-x86_64 install   # Linux
   ```

   It asks for the hotspot name and a password (8 to 63 characters, typed
   twice) and saves them for you. Then open a new terminal.
3. `hotspot-share list` to see what can be shared, then `hotspot-share start`.

You can also skip the install and run the downloaded file directly (a
portable copy): put a `.env` next to it, copied from `.env.example`.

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
| `install` | Copy the program to a real folder, put it on `PATH` and save the hotspot name and password (`--user`: just for you) |
| `update` | Replace the program with the latest GitHub release |
| `uninstall` | Turn the hotspot off and remove the program |

Also `help` and `version` (or `--help` and `--version`). `list`, `status`,
`stop` and `driver` work without settings; only `start` needs `HOTSPOT_SSID`
and `HOTSPOT_PASSWORD`. If you mistype a command or an option in a terminal
(`hotspot-share lst`), it suggests the closest one and runs it if you answer
`y`; in a script the suggestion is only part of the error message.

## Installing, updating and uninstalling

`hotspot-share install` installs for every user of the computer:

| | Program | On `PATH` |
| --- | --- | --- |
| Windows | `C:\Program Files\hotspot-share\hotspot-share.exe` (asks for administrator rights) | added to the system `PATH` |
| Linux | `/usr/local/bin/hotspot-share` (run it with `sudo`) | already there |

`install --user` installs just for you, without administrator rights:
`%LOCALAPPDATA%\Programs\hotspot-share` (added to your `PATH`) on Windows,
`~/.local/bin` on Linux. Only the copy and the `PATH` change need
administrator rights; nothing else runs elevated, and using the hotspot never
does.

Settings (the hotspot name and password) are per user, never next to a shared
program:

| | Settings file |
| --- | --- |
| Windows | `%APPDATA%\hotspot-share\.env` |
| Linux | `~/.config/hotspot-share/.env` (`$XDG_CONFIG_HOME` if set), readable only by you |

`install` keeps an existing settings file, copies a `.env` found next to the
downloaded program, or asks for the name and password (the password is not
shown while you type). Without a terminal it only says where the file goes.
A `.env` next to the executable still wins, so a portable copy keeps working.
Variables already set in the environment win over both.

`hotspot-share update` asks GitHub for the latest release, downloads the
executable built for your system (`hotspot-share.exe`, or
`hotspot-share-linux-x86_64`), checks it against the `.sha256` published
with it and swaps it in. It never installs an older or equal version. On
Linux it downloads with `curl`. An install for every user asks for
administrator rights on Windows; on Linux run `sudo hotspot-share update`.

`hotspot-share uninstall` asks before removing the program, then turns the
hotspot off (on Linux it also deletes the `hotspot-share` profile saved in
NetworkManager). An installed copy is removed with its folder and `PATH`
entry (asking for administrator rights, or `sudo` on Linux). The settings
file, which holds the hotspot name and password, is deleted only if you say
yes:

```bash
hotspot-share uninstall          # asks twice: the program, then the settings
hotspot-share uninstall --yes    # no questions, keeps the settings
hotspot-share uninstall --yes --purge   # no questions, deletes the settings too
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
| `The Wi-Fi adapter is not ready; trying again...` (Windows) | Some adapters need a restart before broadcasting again after `stop`. `start` waits and retries on its own, usually for 15 to 25 seconds. If it still fails, turn Wi-Fi off and on or reconnect the adapter. |
| `Mobile Hotspot is unavailable for ...` | Windows refuses to tether that connection (some carrier-managed connections). |
| `... is not the default route` (Linux) | NetworkManager shares through the default route; see the Linux note above. |

## Development

Written in Rust; the toolchain is pinned in `rust-toolchain.toml` and rustup
installs it on first use.

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo run -- list
```

Debug builds read the repository's `.env`; release builds read the one next
to the executable, then the per-user settings file. `install`, `update` and
`uninstall` refuse to run from a debug build.

Everything that talks to the operating system sits behind a trait and is
faked in the tests (WinRT, NetworkManager, the Windows registry, `cfgmgr32`,
Apple's `usbmuxd`, sysfs, nl80211, GitHub), so the logic of both platforms is
tested on either one. CI also runs the Linux binary against a real
NetworkManager. Android is covered with real adapter descriptions and USB IDs,
and was checked by hand with a phone.

```
src/
  cli.rs, backend.rs, models.rs     command line, the backend contract, shared data
  config.rs, selection.rs           .env and --interface/--source matching
  phones.rs, usbmux.rs              what is a phone; reading an iPhone's name
  http.rs, selfupdate.rs            downloads; update and uninstall
  install.rs                        install (elevated step, settings prompts)
  platforms/windows/                backend (against the Os trait), winrt, network (iphlpapi), path (PATH in the registry),
                                    pnp (registry, cfgmgr32), phones, iphone (driver installer),
                                    native (msi, wintrust, WinHTTP, UAC)
  platforms/linux/                  backend, networkmanager (D-Bus via zbus), nl80211, sysfs
```

One test downloads the real iPhone installer from Apple and checks its hash
and signature; it is skipped unless asked for:

```bash
cargo test -- --ignored real_driver
```

## Releasing

1. Bump `[package].version` in `Cargo.toml`, then run `cargo update -w`.
2. If Apple pulled the pinned iPhone driver (`driver --install` reports it),
   update `DRIVER_URL`, `DRIVER_SHA256` and `DRIVER_VERSION` in
   `src/platforms/windows/iphone.rs` from the
   `Apple.AppleMobileDeviceSupport` winget manifest
   (`winget show Apple.AppleMobileDeviceSupport`).
3. Commit, then tag with the same version: `git tag v1.0.0 && git push --tags`.

The release workflow runs the tests, refuses tags that don't match the
`Cargo.toml` version, builds `hotspot-share.exe` (static C runtime) and
`hotspot-share-linux-x86_64` (static, musl), smoke-tests both and publishes
them with SHA-256 checksums. Tags with a `-` (`v1.1.0-rc.1`) are published as
pre-releases and are never marked latest, so `update` ignores them.

## Building

```bash
cargo build --release
```

The executable is `target/release/hotspot-share.exe` (or `hotspot-share`).
Run `target/release/hotspot-share install`, or place a `.env` alongside it
(use `.env.example` as a template).

## License

GPL-3.0: see [LICENSE](LICENSE). You may use, study, change and share it; a
modified version you distribute must stay under the same license, with its
source code available.
