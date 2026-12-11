# hotspot-share

Share this computer's internet connection through a Wi-Fi hotspot—for example,
an iPhone connected over USB. Works on Windows (Mobile Hotspot) and Linux
(NetworkManager).

## Requirements

- Python 3.11+ and [uv](https://docs.astral.sh/uv/)
- **Windows:** Mobile Hotspot support
- **Linux:** NetworkManager (`nmcli`) and a Wi-Fi adapter that supports AP mode
  (`iw list` shows `AP` under “Supported interface modes”)

## Setup

```powershell
Copy-Item .env.example .env
# Edit .env, then:
uv run hotspot.py start
```

`.env` is ignored by Git, so your hotspot password is never committed.

## Commands

```bash
uv run hotspot.py list     # show the Wi-Fi cards found
uv run hotspot.py start
uv run hotspot.py stop
uv run hotspot.py status
uv run hotspot.py --help
```

`list`, `status`, and `stop` work without a `.env` file. Only `start` requires
`HOTSPOT_SSID` and `HOTSPOT_PASSWORD`.

## Choosing the Wi-Fi card

1. Run `uv run hotspot.py list` to see the card names (e.g. `wlan0`, `wlan1`).
2. Set the one you want in `.env`:

   ```env
   HOTSPOT_INTERFACE=wlan1
   ```

3. Run `uv run hotspot.py start`. If the name doesn't exist, the script lists the available cards.

Without `HOTSPOT_INTERFACE`, the first Wi-Fi card is used. You can also set it for a single run:
`HOTSPOT_INTERFACE=wlan1 uv run hotspot.py start`.

**Windows:** the Mobile Hotspot API doesn't let you pick the card; Windows chooses it itself,
so `HOTSPOT_INTERFACE` is ignored there. To force a specific card, disable the others in Device Manager.

**Linux:** starting the hotspot recreates the dedicated `hotspot-share`
NetworkManager profile so changes to its SSID and password take effect.

## Building

The project uses [PyInstaller](https://pyinstaller.org/) to generate a standalone Windows executable.

### 1. Install dependencies

```bash
uv sync --all-groups
```

### 2. Build the executable

```bash
uv run pyinstaller --clean --noconfirm packaging/hotspot-share.spec
```

### 3. Output

The executable will be generated in:

```text
dist/hotspot-share.exe
```

The PyInstaller configuration is maintained in `packaging/hotspot-share.spec`.

The `.env` file must be placed alongside the executable. Use `.env.example` as a template and configure your hotspot credentials before running the application.