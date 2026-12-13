# light-controller

Standalone Rust CLI for controlling **MSI Mystic Light 761-byte USB HID** motherboard RGB controllers (`VID 0x0DB0`, `PID 0x0076`, e.g. **MAG X870 TOMAHAWK WIFI / MS-7E51**) directly via Windows HID APIs—no MSI Center or background service required.

## Build & Install

```powershell
cargo build --release
# Optional: install into ~/.cargo/bin so `light-controller` works from any terminal
cargo install --path .
```

Binary output: `target\release\light-controller.exe`

## Configuration

Config is stored at the platform-standard path (`%APPDATA%\light-controller\config\config.toml` on Windows) and can be overridden with `--config <PATH>` or `LIGHT_CONTROLLER_CONFIG`.

Precedence is always: **CLI flags → `config.toml` → built-in defaults**.

```powershell
# Generate starter config (defaults to zone = "jargb1", leds = 77, fps = 60)
light-controller config init

# Inspect, validate, or locate your config
light-controller config path
light-controller config show
light-controller config validate
```

Example `config.toml`:

```toml
[device]
vid = 0x0DB0
pid = 0x0076

[defaults]
zone = "jargb1"
leds = 77
brightness = 100
speed = 1
mode = "steady"

[animate]
effect = "rainbow"
fps = 60
speed = 1.0

[presets.chill]
type = "set"
color = "ice"
mode = "breathing"
brightness = 60
speed = 0

[presets.cyberpunk]
type = "direct"
colors = ["#ff0066", "#00ffff"]

[presets.rainbow]
type = "animate"
effect = "rainbow"
fps = 60
speed = 1.0

[mqtt]
device_id = "pc-lights"
name = "Light Base PC"
broker_host = "192.168.1.10"
broker_port = 1883
password = "" # or set LIGHT_CONTROLLER_MQTT_PASSWORD
```

## Home Assistant (MQTT)

`light-controller mqtt` registers a single Home Assistant **MQTT JSON Light** entity (On/Off, smooth 256-step brightness slider, RGB color wheel, and an effect dropdown backed by `[presets.*]`) using **Device-Based MQTT Discovery**:

- Discovery topic: `homeassistant/device/<device_id>/config` (retained)
- Availability topic: `home/<device_id>/availability` (`online` / LWT `offline`)
- Command topic: `home/<device_id>/light/set`
- State topic: `home/<device_id>/light/state` (retained)

On startup, `light-controller mqtt` automatically restores the last applied state from `%LOCALAPPDATA%\light-controller\data\state.json`, so rebooting the PC immediately resumes your color, brightness, or running animation.

```powershell
# Preview the exact discovery JSON & topic without connecting
light-controller mqtt --print-discovery

# Start the Home Assistant MQTT bridge
light-controller mqtt
```

## Usage

```powershell
# Inspect controller, BIOS EZ LED state, and all active headers
light-controller status

# Run named presets from config.toml
light-controller preset              # list all presets
light-controller preset chill
light-controller preset cyberpunk
light-controller preset rainbow

# Solid colors & hardware effects (persists in hardware with zero background daemon)
light-controller set cyan
light-controller set "#ff3300" --brightness 80
light-controller set purple --mode breathing --speed 1
light-controller set red --mode wave --rainbow
light-controller off

# Per-LED static gradient via Direct mode (Report 0x51)
light-controller direct "#ff0066" "#00ffff"

# Live software animations (Ctrl-C to stop)
light-controller animate
light-controller animate wave --colors cyan purple
light-controller animate pulse --colors "#ff2288"
light-controller animate chase --colors cyan "#080018"

# Find out which physical header your case/fans are plugged into
light-controller probe-zones
```

## Notes

- For **be quiet! Light Base** cases, hold the case LED button for **3 seconds** until the lights flash to switch the case hub into motherboard sync mode.
- Colors accept named presets (`red`, `green`, `blue`, `cyan`, `purple`, `pink`, `magenta`, `orange`, `yellow`, `white`, `warmwhite`, `ice`, `mint`, `off`), `#RRGGBB`, `#RGB`, or `R,G,B`.
- Stopping competing RGB services (`Mystic_Light_Service`, `LightKeeperService`, `SignalRgb.Service`) prevents background USB HID collisions during high-FPS animations.
