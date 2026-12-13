use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use clap::ValueEnum;
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::color::Rgb;
use crate::msi::{MAX_LEDS_PER_HEADER, MSI_PID, MSI_VID, Mode, ZoneTarget};

const DEFAULT_MQTT_PORT: u16 = 1883;
const DEFAULT_MQTT_NAME: &str = "Light Base PC";
const DEFAULT_DISCOVERY_PREFIX: &str = "homeassistant";
const TOPIC_RESERVED_CHARS: [char; 3] = ['/', '+', '#'];
pub const MQTT_PASSWORD_ENV: &str = "LIGHT_CONTROLLER_MQTT_PASSWORD";

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Animation {
    /// Smoothly cycling full-spectrum rainbow across the strip
    Rainbow,
    /// Two-color (or multi-color) flowing wave
    Wave,
    /// Smooth sine-wave breathing pulse
    Pulse,
    /// Glowing comet/chase travelling along the strip
    Chase,
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("could not determine platform config directory")]
    NoConfigDir,

    #[error("failed to read config file '{}': {source}", path.display())]
    Read { path: PathBuf, source: io::Error },

    #[error("failed to parse config file '{}': {source}", path.display())]
    Parse {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },

    #[error("invalid config in '{}': {message}", path.display())]
    Validation { path: PathBuf, message: String },

    #[error("config file already exists at '{}' (pass --force to overwrite)", path.display())]
    AlreadyExists { path: PathBuf },

    #[error("failed to write config file '{}': {source}", path.display())]
    Write { path: PathBuf, source: io::Error },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub device: DeviceConfig,
    pub defaults: DefaultsConfig,
    pub animate: AnimateConfig,
    pub mqtt: Option<MqttConfig>,
    pub presets: BTreeMap<String, Preset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MqttConfig {
    /// Used as MQTT client ID, broker username, and topic namespace (`home/<device_id>/#`).
    pub device_id: String,

    /// Friendly device name displayed in Home Assistant.
    #[serde(default = "default_mqtt_name")]
    pub name: String,

    /// Mosquitto / MQTT broker hostname or IP.
    pub broker_host: String,

    /// MQTT broker TCP port (default: 1883).
    #[serde(default = "default_mqtt_port")]
    pub broker_port: u16,

    /// Broker password (can be left empty if `LIGHT_CONTROLLER_MQTT_PASSWORD` env var is set).
    #[serde(default)]
    pub password: String,

    /// Home Assistant MQTT discovery prefix (default: "homeassistant").
    #[serde(default = "default_discovery_prefix")]
    pub discovery_prefix: String,
}

impl MqttConfig {
    pub fn discovery_topic(&self) -> String {
        format!("{}/device/{}/config", self.discovery_prefix, self.device_id)
    }

    pub fn availability_topic(&self) -> String {
        format!("home/{}/availability", self.device_id)
    }

    pub fn command_topic(&self) -> String {
        format!("home/{}/light/set", self.device_id)
    }

    pub fn state_topic(&self) -> String {
        format!("home/{}/light/state", self.device_id)
    }

    /// Returns `LIGHT_CONTROLLER_MQTT_PASSWORD` if set and non-empty, otherwise `self.password`.
    pub fn resolved_password(&self) -> String {
        if let Ok(env_pw) = env::var(MQTT_PASSWORD_ENV)
            && !env_pw.trim().is_empty()
        {
            return env_pw;
        }
        self.password.clone()
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.device_id.trim().is_empty() {
            return Err("mqtt.device_id must not be empty".to_string());
        }
        if self.device_id.contains(TOPIC_RESERVED_CHARS) {
            return Err(format!(
                "mqtt.device_id must not contain any of {TOPIC_RESERVED_CHARS:?}"
            ));
        }
        if self.name.trim().is_empty() {
            return Err("mqtt.name must not be empty".to_string());
        }
        if self.broker_host.trim().is_empty() {
            return Err("mqtt.broker_host must not be empty".to_string());
        }
        if self.discovery_prefix.trim().is_empty()
            || self.discovery_prefix.contains(TOPIC_RESERVED_CHARS)
        {
            return Err(format!(
                "mqtt.discovery_prefix must be non-empty and not contain {TOPIC_RESERVED_CHARS:?}"
            ));
        }
        Ok(())
    }

    /// Additional runtime check when connecting to the broker (requires a password).
    pub fn validate_for_connect(&self) -> Result<(), String> {
        self.validate()?;
        if self.resolved_password().trim().is_empty() {
            return Err(format!(
                "mqtt.password is empty (set it in config.toml or via {MQTT_PASSWORD_ENV})"
            ));
        }
        Ok(())
    }
}

fn default_mqtt_port() -> u16 {
    DEFAULT_MQTT_PORT
}

fn default_mqtt_name() -> String {
    DEFAULT_MQTT_NAME.to_string()
}

fn default_discovery_prefix() -> String {
    DEFAULT_DISCOVERY_PREFIX.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceConfig {
    pub vid: u16,
    pub pid: u16,
}

impl Default for DeviceConfig {
    fn default() -> Self {
        Self {
            vid: MSI_VID,
            pid: MSI_PID,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DefaultsConfig {
    pub zone: ZoneTarget,
    pub leds: u8,
    pub brightness: u8,
    pub speed: u8,
    pub mode: Mode,
}

impl Default for DefaultsConfig {
    fn default() -> Self {
        Self {
            zone: ZoneTarget::Argb,
            leds: 77,
            brightness: 100,
            speed: 1,
            mode: Mode::Steady,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AnimateConfig {
    pub effect: Animation,
    pub fps: u32,
    pub speed: f32,
}

impl Default for AnimateConfig {
    fn default() -> Self {
        Self {
            effect: Animation::Rainbow,
            fps: 20,
            speed: 1.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Preset {
    Set {
        color: Rgb,
        #[serde(default)]
        mode: Option<Mode>,
        #[serde(default)]
        color2: Option<Rgb>,
        #[serde(default)]
        zone: Option<ZoneTarget>,
        #[serde(default)]
        brightness: Option<u8>,
        #[serde(default)]
        speed: Option<u8>,
        #[serde(default)]
        rainbow: bool,
        #[serde(default)]
        inward: bool,
        #[serde(default)]
        leds: Option<u8>,
    },
    Direct {
        colors: Vec<Rgb>,
        #[serde(default)]
        zone: Option<ZoneTarget>,
        #[serde(default)]
        leds: Option<u8>,
    },
    Animate {
        #[serde(default)]
        effect: Option<Animation>,
        #[serde(default)]
        colors: Vec<Rgb>,
        #[serde(default)]
        zone: Option<ZoneTarget>,
        #[serde(default)]
        speed: Option<f32>,
        #[serde(default)]
        brightness: Option<u8>,
        #[serde(default)]
        fps: Option<u32>,
        #[serde(default)]
        leds: Option<u8>,
        #[serde(default)]
        duration: Option<f32>,
    },
}

impl Config {
    /// Platform-standard config file location:
    /// Windows: `%APPDATA%\light-controller\config\config.toml`
    pub fn default_path() -> Result<PathBuf, ConfigError> {
        let dirs = ProjectDirs::from("", "", "light-controller").ok_or(ConfigError::NoConfigDir)?;
        Ok(dirs.config_dir().join("config.toml"))
    }

    /// Platform-standard local state file for resuming the last light state across reboots:
    /// Windows: `%LOCALAPPDATA%\light-controller\data\state.json`
    pub fn default_state_path() -> Result<PathBuf, ConfigError> {
        let dirs = ProjectDirs::from("", "", "light-controller").ok_or(ConfigError::NoConfigDir)?;
        Ok(dirs.data_local_dir().join("state.json"))
    }

    /// Resolve effective config path (explicit override or platform default).
    pub fn resolve_path(explicit: Option<&Path>) -> Result<PathBuf, ConfigError> {
        match explicit {
            Some(p) => Ok(p.to_path_buf()),
            None => Self::default_path(),
        }
    }

    /// Load config from `explicit` path if provided (erroring if missing),
    /// or from the default path if it exists, falling back to `Config::default()`.
    pub fn load(explicit: Option<&Path>) -> Result<(Self, Option<PathBuf>), ConfigError> {
        match explicit {
            Some(path) => {
                let cfg = Self::load_from_file(path)?;
                Ok((cfg, Some(path.to_path_buf())))
            }
            None => {
                let path = Self::default_path()?;
                if path.exists() {
                    let cfg = Self::load_from_file(&path)?;
                    Ok((cfg, Some(path)))
                } else {
                    Ok((Self::default(), None))
                }
            }
        }
    }

    pub fn load_from_file(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let cfg: Self = toml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source: Box::new(source),
        })?;
        cfg.validate(path)?;
        Ok(cfg)
    }

    pub fn validate(&self, path: &Path) -> Result<(), ConfigError> {
        let err = |msg: String| ConfigError::Validation {
            path: path.to_path_buf(),
            message: msg,
        };

        validate_leds(self.defaults.leds, "defaults.leds").map_err(&err)?;
        validate_brightness(self.defaults.brightness, "defaults.brightness").map_err(&err)?;
        validate_hw_speed(self.defaults.speed, "defaults.speed").map_err(&err)?;
        validate_fps(self.animate.fps, "animate.fps").map_err(&err)?;
        validate_anim_speed(self.animate.speed, "animate.speed").map_err(&err)?;

        if let Some(mqtt) = &self.mqtt {
            mqtt.validate().map_err(&err)?;
        }

        for (name, preset) in &self.presets {
            match preset {
                Preset::Set {
                    brightness,
                    speed,
                    leds,
                    ..
                } => {
                    if let Some(b) = brightness {
                        validate_brightness(*b, &format!("presets.{name}.brightness"))
                            .map_err(&err)?;
                    }
                    if let Some(s) = speed {
                        validate_hw_speed(*s, &format!("presets.{name}.speed")).map_err(&err)?;
                    }
                    if let Some(l) = leds {
                        validate_leds(*l, &format!("presets.{name}.leds")).map_err(&err)?;
                    }
                }
                Preset::Direct { colors, leds, .. } => {
                    if colors.is_empty() {
                        return Err(err(format!(
                            "presets.{name}.colors must contain at least one color"
                        )));
                    }
                    if let Some(l) = leds {
                        validate_leds(*l, &format!("presets.{name}.leds")).map_err(&err)?;
                    }
                }
                Preset::Animate {
                    speed,
                    brightness,
                    fps,
                    leds,
                    duration,
                    ..
                } => {
                    if let Some(s) = speed {
                        validate_anim_speed(*s, &format!("presets.{name}.speed")).map_err(&err)?;
                    }
                    if let Some(b) = brightness {
                        validate_brightness(*b, &format!("presets.{name}.brightness"))
                            .map_err(&err)?;
                    }
                    if let Some(f) = fps {
                        validate_fps(*f, &format!("presets.{name}.fps")).map_err(&err)?;
                    }
                    if let Some(l) = leds {
                        validate_leds(*l, &format!("presets.{name}.leds")).map_err(&err)?;
                    }
                    if let Some(d) = duration
                        && (!d.is_finite() || *d <= 0.0)
                    {
                        return Err(err(format!(
                            "presets.{name}.duration must be a positive finite number"
                        )));
                    }
                }
            }
        }

        Ok(())
    }

    /// Generate a clean, commented starter TOML template tailored to the given defaults.
    pub fn render_starter_toml(zone: ZoneTarget, leds: u8, fps: u32) -> String {
        let zone_str = toml::Value::try_from(zone)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "argb".to_string());

        format!(
            r##"# light-controller configuration
# CLI flags always override values set here.

[device]
vid = 0x{vid:04X}
pid = 0x{pid:04X}

[defaults]
# Target header: all, argb, jargb1, jargb2, jargb3, jaf, jrgb1, select-all
zone = "{zone_str}"
# LED count per ARGB header (1..120; Light Base 600 strip = 77)
leds = {leds}
# Brightness 0..100 (hardware modes step in 20% increments)
brightness = 100
# Hardware animation speed (0 = slow, 1 = medium, 2 = fast)
speed = 1
# Default hardware mode for `set`: steady, breathing, wave, flame, color-ring, lightning, recreation, meteor, off
mode = "steady"

[animate]
# Default software animation: rainbow, wave, pulse, chase
effect = "rainbow"
# Target FPS (1..60; single headers like jargb1 smoothly hit 60 FPS)
fps = {fps}
# Speed multiplier (> 0.0)
speed = 1.0

# Named presets — run with: light-controller preset <name>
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
fps = {fps}
speed = 1.0

# Uncomment to connect to Home Assistant via MQTT (`light-controller mqtt`):
# [mqtt]
# device_id = "pc-lights"        # also used as MQTT username & client ID
# name = "Light Base PC"         # friendly device name in Home Assistant
# broker_host = "192.168.1.10"
# broker_port = 1883
# password = ""                  # or set LIGHT_CONTROLLER_MQTT_PASSWORD env var
"##,
            vid = MSI_VID,
            pid = MSI_PID,
        )
    }

    /// Write starter config to `path`, creating parent directories as needed.
    pub fn write_starter(
        path: &Path,
        zone: ZoneTarget,
        leds: u8,
        fps: u32,
        force: bool,
    ) -> Result<(), ConfigError> {
        if path.exists() && !force {
            return Err(ConfigError::AlreadyExists {
                path: path.to_path_buf(),
            });
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ConfigError::Write {
                path: path.to_path_buf(),
                source,
            })?;
        }
        let content = Self::render_starter_toml(zone, leds, fps);
        // Sanity check that our own generated template parses & validates cleanly.
        let parsed: Self = toml::from_str(&content).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source: Box::new(source),
        })?;
        parsed.validate(path)?;

        fs::write(path, content).map_err(|source| ConfigError::Write {
            path: path.to_path_buf(),
            source,
        })
    }
}

fn validate_leds(leds: u8, field: &str) -> Result<(), String> {
    if (1..=MAX_LEDS_PER_HEADER).contains(&leds) {
        Ok(())
    } else {
        Err(format!("{field} must be between 1 and {MAX_LEDS_PER_HEADER} (got {leds})"))
    }
}

fn validate_brightness(brightness: u8, field: &str) -> Result<(), String> {
    if brightness <= 100 {
        Ok(())
    } else {
        Err(format!("{field} must be between 0 and 100 (got {brightness})"))
    }
}

fn validate_hw_speed(speed: u8, field: &str) -> Result<(), String> {
    if speed <= 2 {
        Ok(())
    } else {
        Err(format!("{field} must be 0, 1, or 2 (got {speed})"))
    }
}

fn validate_fps(fps: u32, field: &str) -> Result<(), String> {
    if (1..=60).contains(&fps) {
        Ok(())
    } else {
        Err(format!("{field} must be between 1 and 60 (got {fps})"))
    }
}

fn validate_anim_speed(speed: f32, field: &str) -> Result<(), String> {
    if speed.is_finite() && speed > 0.0 {
        Ok(())
    } else {
        Err(format!("{field} must be a positive finite number (got {speed})"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_template_parses_and_validates() {
        let toml_str = Config::render_starter_toml(ZoneTarget::Jargb1, 77, 60);
        let cfg: Config = toml::from_str(&toml_str).expect("starter TOML must parse");
        cfg.validate(Path::new("starter.toml"))
            .expect("starter TOML must validate");

        assert_eq!(cfg.device.vid, MSI_VID);
        assert_eq!(cfg.device.pid, MSI_PID);
        assert_eq!(cfg.defaults.zone, ZoneTarget::Jargb1);
        assert_eq!(cfg.defaults.leds, 77);
        assert_eq!(cfg.animate.fps, 60);
        assert_eq!(cfg.presets.len(), 3);
        assert!(cfg.presets.contains_key("chill"));
        assert!(cfg.presets.contains_key("cyberpunk"));
        assert!(cfg.presets.contains_key("rainbow"));
    }

    #[test]
    fn rejects_unknown_fields() {
        let bad = r#"
[defaults]
zone = "jargb1"
typo_field = 123
"#;
        assert!(toml::from_str::<Config>(bad).is_err());
    }

    #[test]
    fn validates_bounds() {
        let mut cfg = Config::default();
        cfg.defaults.leds = 0;
        assert!(cfg.validate(Path::new("test.toml")).is_err());

        let mut cfg = Config::default();
        cfg.defaults.brightness = 120;
        assert!(cfg.validate(Path::new("test.toml")).is_err());

        let mut cfg = Config::default();
        cfg.animate.fps = 120;
        assert!(cfg.validate(Path::new("test.toml")).is_err());

        let mut cfg = Config::default();
        cfg.presets.insert(
            "empty".into(),
            Preset::Direct {
                colors: vec![],
                zone: None,
                leds: None,
            },
        );
        assert!(cfg.validate(Path::new("test.toml")).is_err());
    }

    #[test]
    fn partial_config_uses_defaults() {
        let minimal = r#"
[defaults]
zone = "jargb1"
"#;
        let cfg: Config = toml::from_str(minimal).unwrap();
        cfg.validate(Path::new("min.toml")).unwrap();
        assert_eq!(cfg.defaults.zone, ZoneTarget::Jargb1);
        assert_eq!(cfg.defaults.leds, 77);
        assert_eq!(cfg.defaults.brightness, 100);
        assert_eq!(cfg.animate.fps, 20);
    }

    #[test]
    fn mqtt_config_parses_topics_and_validates() {
        let raw = r#"
[mqtt]
device_id = "pc-lights"
broker_host = "192.168.1.50"
password = "secret"
"#;
        let cfg: Config = toml::from_str(raw).unwrap();
        cfg.validate(Path::new("mqtt.toml")).unwrap();

        let mqtt = cfg.mqtt.expect("mqtt section present");
        assert_eq!(mqtt.broker_port, 1883);
        assert_eq!(mqtt.name, "Light Base PC");
        assert_eq!(mqtt.discovery_topic(), "homeassistant/device/pc-lights/config");
        assert_eq!(mqtt.availability_topic(), "home/pc-lights/availability");
        assert_eq!(mqtt.command_topic(), "home/pc-lights/light/set");
        assert_eq!(mqtt.state_topic(), "home/pc-lights/light/state");
        assert!(mqtt.validate_for_connect().is_ok());
    }

    #[test]
    fn mqtt_rejects_reserved_topic_chars() {
        for bad_id in ["pc/lights", "pc+lights", "pc#lights", "   "] {
            let raw = format!(
                "[mqtt]\ndevice_id = \"{bad_id}\"\nbroker_host = \"broker.local\"\npassword = \"pw\"\n"
            );
            let cfg: Config = toml::from_str(&raw).unwrap();
            assert!(
                cfg.validate(Path::new("bad.toml")).is_err(),
                "expected {bad_id:?} to fail validation"
            );
        }
    }
}
