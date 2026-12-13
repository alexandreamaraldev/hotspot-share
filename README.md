# hotspot-share

Share this computer's internet connection through a Wi-Fi hotspot—for example,
an iPhone connected over USB. Works on Windows (Mobile Hotspot) and Linux
(NetworkManager).

No external commands are spawned: Windows uses WinRT
(`Windows.Networking.NetworkOperators`) and the IP Helper API (`iphlpapi`);
Linux talks to NetworkManager over the system D-Bus (via
[jeepney](https://jeepney.readthedocs.io/)) and to `nl80211` over generic
netlink to count clients.

## Requirements

- Python 3.11+ and [uv](https://docs.astral.sh/uv/)
- **Windows:** Mobile Hotspot support
- **Linux:** NetworkManager running, and a Wi-Fi adapter that supports AP mode
  (`iw list` shows `AP` under “Supported interface modes”). Your user needs
  NetworkManager permission to add connections (polkit; the default for
  local desktop sessions).

## Setup

```powershell
Copy-Item .env.example .env
# Edit .env, then:
uv run hotspot-share start
```

`.env` is ignored by Git, so your hotspot password is never committed.

## Commands

```bash
uv run hotspot-share list     # Wi-Fi adapters (transmitters) and connections (sources)
uv run hotspot-share start
uv run hotspot-share stop
uv run hotspot-share status   # default command
uv run hotspot-share driver   # is the iPhone USB driver installed?
uv run hotspot-share driver --install   # Windows: download it from Apple and install
uv run hotspot-share --version
uv run hotspot-share --help
```

`list`, `status`, `stop`, and `driver` work without a `.env` file. Only `start` requires
`HOTSPOT_SSID` and `HOTSPOT_PASSWORD`.

## Choosing the transmitter and the source

| Role | What it is | `.env` | Flag | Default |
| --- | --- | --- | --- | --- |
| Transmitter | Wi-Fi adapter that broadcasts the hotspot | `HOTSPOT_INTERFACE` | `-i`, `--interface` | first Wi-Fi adapter |
| Source (receiver) | Connection whose internet is shared | `HOTSPOT_SOURCE` | `-s`, `--source` | current internet connection |

Run `uv run hotspot-share list` to see the candidates; the default ones are
marked with `*`. Names are case-insensitive. Flags override `.env`:

```bash
uv run hotspot-share start --source "Ethernet 3" --interface "Wi-Fi 2"
```

If a name doesn't match exactly one candidate, the error lists the available ones.

**Windows:** a transmitter matches the adapter name (`Wi-Fi 2`), its
description or its GUID; a source matches the connection profile name, the
adapter name or its GUID. The source must have internet access.

**Linux:** the transmitter is the device name (`wlan1`). NetworkManager's
shared mode NATs through the default route, so the source must be the primary
connection (the one marked `*`) and must not use the transmitter's device; to
share another connection, give it a lower `ipv4.route-metric`. Starting the
hotspot recreates the dedicated `hotspot-share` NetworkManager profile so
changes to its SSID and password take effect.

## iPhone over USB

To share an iPhone's connection over USB, turn on **Personal Hotspot** on the
iPhone, plug it in and tap **Trust**. It then appears as a source in `list`.
Windows names that connection `Ethernet` (or `Ethernet 2`, ...), so `list` shows
the name you gave the phone instead, with the adapter after `via` and `[iPhone]`
marking Apple's adapter:

```
* Pedro's iPhone  via Ethernet [iPhone]  (connected)  [521b86ef-...]
```

The name is read from the phone through Apple's background service
(`127.0.0.1:27015`) and matched to the adapter by USB serial number, so it also
works with several phones plugged in. If the service is not running, or the
serial cannot be matched, the line keeps the Windows name. `--source` accepts the
phone's name, the connection name (`Ethernet`), the adapter name or its GUID. A
phone's Wi-Fi hotspot profile usually has the same name as the phone; the USB
connection wins.

**Windows** needs Apple's driver (*Apple Mobile Device Support*, the
"Apple Mobile Device Ethernet" adapter). Without it the iPhone shows up only as
a camera and no source appears. `hotspot-share driver` reports whether it is
installed; `hotspot-share driver --install` installs it:

1. downloads `AppleMobileDeviceSupport64.msi` **directly from Apple's CDN**
   (`swcdn.apple.com`). The installer is never redistributed by this project;
2. rejects it unless it matches the SHA-256 pinned in
   `platforms/windows/iphone.py` **and** carries a valid Authenticode
   signature from *Apple Inc.* (`WinVerifyTrust`); the file is kept locked
   against writes from verification until the install finishes;
3. runs `msiexec` through a UAC prompt with `INSTALL_DRIVERS=1 ADDLOCAL=ALL`;
   approve it to continue. Apple's package skips its drivers on Windows 10+
   unless `INSTALL_DRIVERS` is set, so a plain install (or one done by iTunes)
   can leave the product registered without the Ethernet driver; `driver`
   detects that case and `driver --install` adds the missing drivers.

`driver` counts the driver as installed when the product is registered **and**
its USB and Ethernet packages (`appleusb`, `netaapl64`) are staged in the
Windows driver store, so it also recognizes newer Apple Mobile Device Support
builds (20.x) installed by Apple's own installer or iTunes, which no longer have
the `MobileDrivers` feature. Windows Installer will not downgrade such a build:
`driver --install --force` then reports it instead of failing with an opaque
code.

Already installed? It does nothing unless you pass `--force`. Apple's license
terms apply to the installed software. Only x64 Windows is supported; on ARM64
install the *Apple Devices* app from the Microsoft Store instead.

**Linux** downloads nothing: the `ipheth` kernel module and `usbmuxd` from your
distribution are enough. `hotspot-share driver` reports which one is missing.

## Development

```bash
uv sync
uv run pytest
```

After changing dependencies, refresh the pinned export (CI checks it):

```bash
uv lock
uv export -o requirements.txt
```

## Releasing

1. Bump `[project].version` in `pyproject.toml`, then run `uv lock` and
   `uv export -o requirements.txt`.
2. If Apple pulled the pinned iPhone driver (`driver --install` reports it),
   update `DRIVER_URL`, `DRIVER_SHA256` and `DRIVER_VERSION` in
   `src/hotspot_share/platforms/windows/iphone.py` from the
   `Apple.AppleMobileDeviceSupport` winget manifest
   (`winget show Apple.AppleMobileDeviceSupport`).
3. Commit, then tag with the same version: `git tag v0.2.0 && git push --tags`.

The release workflow runs the tests, refuses tags that don't match the
`pyproject.toml` version, builds `hotspot-share.exe`, smoke-tests it, and
publishes it with a SHA-256 checksum.

## Building

The project uses [PyInstaller](https://pyinstaller.org/) to generate a standalone Windows executable.

```bash
uv sync
uv run pyinstaller --clean --noconfirm packaging/hotspot-share.spec
```

The executable is generated at `dist/hotspot-share.exe`. Place the `.env` file
alongside it (use `.env.example` as a template).
