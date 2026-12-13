use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use rumqttc::v5::{
    Client, Event, MqttOptions,
    mqttbytes::{
        QoS,
        v5::{LastWill, Packet},
    },
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::color::Rgb;
use crate::config::{Animation, Config, MqttConfig, Preset};
use crate::effects::{build_gradient, render_animation_frame, resolve_palette};
use crate::msi::{Mode, MysticLightController, Zone, ZoneTarget};

const QOS: QoS = QoS::AtLeastOnce;
const REQUEST_QUEUE_CAPACITY: usize = 32;
const KEEP_ALIVE: Duration = Duration::from_secs(40);
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(100);
const MIN_RECONNECT_DELAY: Duration = Duration::from_secs(2);
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum MqttError {
    #[error("missing [mqtt] section in config.toml (add [mqtt] with device_id, broker_host, and password)")]
    NotConfigured,

    #[error("invalid [mqtt] configuration: {0}")]
    InvalidConfig(String),

    #[error("HID controller error: {0}")]
    Hardware(#[from] io::Error),

    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl From<Rgb> for HaColor {
    fn from(c: Rgb) -> Self {
        Self {
            r: c.r,
            g: c.g,
            b: c.b,
        }
    }
}

impl From<HaColor> for Rgb {
    fn from(c: HaColor) -> Self {
        Self::new(c.r, c.g, c.b)
    }
}

/// Incoming JSON payload from Home Assistant (`home/<device_id>/light/set`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HaLightCommand {
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub brightness: Option<u8>,
    #[serde(default)]
    pub color: Option<HaColor>,
    #[serde(default)]
    pub effect: Option<String>,
}

/// Outgoing JSON state payload published to Home Assistant (`home/<device_id>/light/state`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HaLightState {
    pub state: String,
    pub color_mode: String,
    pub brightness: u8,
    pub color: HaColor,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
}

/// Persisted logical light state (saved locally so the PC resumes its last mode/color on boot).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightState {
    pub is_on: bool,
    pub brightness: u8,
    pub color: Rgb,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
}

impl Default for LightState {
    fn default() -> Self {
        Self {
            is_on: true,
            brightness: 255,
            color: Rgb::CYAN,
            effect: None,
        }
    }
}

impl LightState {
    pub fn to_ha_state(&self) -> HaLightState {
        HaLightState {
            state: if self.is_on { "ON" } else { "OFF" }.to_string(),
            color_mode: "rgb".to_string(),
            brightness: self.brightness,
            color: self.color.into(),
            effect: self.effect.clone(),
        }
    }

    /// Apply a Home Assistant JSON command, returning `true` if valid and ready to apply.
    pub fn apply_command(&mut self, cmd: &HaLightCommand, presets: &BTreeMap<String, Preset>) -> bool {
        if let Some(ref raw_state) = cmd.state
            && raw_state.eq_ignore_ascii_case("OFF")
        {
            self.is_on = false;
            return true;
        }

        // Any other command with state=ON, color, brightness, or effect turns the light on.
        if cmd
            .state
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("ON"))
            || cmd.brightness.is_some()
            || cmd.color.is_some()
            || cmd.effect.is_some()
        {
            self.is_on = true;
        }

        if let Some(b) = cmd.brightness {
            self.brightness = b;
        }

        if let Some(ref eff) = cmd.effect {
            let trimmed = eff.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
                self.effect = None;
            } else if presets.contains_key(trimmed) {
                self.effect = Some(trimmed.to_string());
            } else {
                eprintln!(
                    "warn: ignoring unknown Home Assistant effect '{trimmed}' (not in config.toml [presets])"
                );
                return false;
            }
        } else if let Some(color) = cmd.color {
            // Picking a color on the RGB wheel switches from preset mode back to solid RGB.
            self.color = color.into();
            self.effect = None;
        }

        true
    }

    pub fn load(path: &Path) -> io::Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }
        let text = fs::read_to_string(path)?;
        let parsed: Self = serde_json::from_str(&text)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok(Some(parsed))
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let payload = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(&tmp, payload)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// Home Assistant Device-Based MQTT Discovery payload (`homeassistant/device/<device_id>/config`).
#[derive(Debug, Clone, Serialize)]
pub struct HaDeviceDiscovery {
    pub dev: HaDeviceInfo,
    pub o: HaOriginInfo,
    pub avty_t: String,
    pub pl_avail: &'static str,
    pub pl_not_avail: &'static str,
    pub cmps: BTreeMap<String, HaLightComponent>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HaDeviceInfo {
    pub ids: Vec<String>,
    pub name: String,
    pub mf: &'static str,
    pub mdl: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct HaOriginInfo {
    pub name: &'static str,
    pub sw: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct HaLightComponent {
    pub p: &'static str,
    pub name: Option<String>,
    pub uniq_id: String,
    pub schema: &'static str,
    pub cmd_t: String,
    pub stat_t: String,
    pub brightness: bool,
    pub supported_color_modes: Vec<&'static str>,
    pub effect: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub effect_list: Vec<String>,
    pub qos: u8,
}

pub fn build_discovery_payload(mqtt: &MqttConfig, cfg: &Config) -> HaDeviceDiscovery {
    let effect_list: Vec<String> = cfg.presets.keys().cloned().collect();
    let has_effects = !effect_list.is_empty();

    let mut cmps = BTreeMap::new();
    cmps.insert(
        "light".to_string(),
        HaLightComponent {
            p: "light",
            // `None` makes HA name the entity cleanly after the device (e.g. `light.light_base_pc`).
            name: None,
            uniq_id: format!("{}_light", mqtt.device_id),
            schema: "json",
            cmd_t: mqtt.command_topic(),
            stat_t: mqtt.state_topic(),
            brightness: true,
            supported_color_modes: vec!["rgb"],
            effect: has_effects,
            effect_list,
            qos: 1,
        },
    );

    HaDeviceDiscovery {
        dev: HaDeviceInfo {
            ids: vec![mqtt.device_id.clone()],
            name: mqtt.name.clone(),
            mf: "MSI / be quiet!",
            mdl: "MAG X870 TOMAHAWK WIFI",
        },
        o: HaOriginInfo {
            name: "light-controller",
            sw: env!("CARGO_PKG_VERSION"),
        },
        avty_t: mqtt.availability_topic(),
        pl_avail: "online",
        pl_not_avail: "offline",
        cmps,
    }
}

pub fn build_mqtt_options(mqtt: &MqttConfig) -> MqttOptions {
    let mut options = MqttOptions::new(&mqtt.device_id, &mqtt.broker_host, mqtt.broker_port);
    options.set_credentials(&mqtt.device_id, mqtt.resolved_password());
    options.set_keep_alive(KEEP_ALIVE);
    options.set_last_will(LastWill::new(
        mqtt.availability_topic(),
        "offline",
        QOS,
        true,
        None,
    ));
    options
}

struct ActiveAnimation {
    effect: Animation,
    palette: Vec<Rgb>,
    zone: ZoneTarget,
    speed: f32,
    brightness: f32,
    frame_time: Duration,
    frame: Vec<Rgb>,
    phase_t: f32,
    last_tick: Instant,
    consecutive_timeouts: u32,
}

enum WorkerEvent {
    Connected,
    Command(HaLightCommand),
}

/// Run the Home Assistant MQTT bridge until `stop` becomes `true`.
pub fn run_daemon(
    cfg: &Config,
    state_path: &Path,
    stop: Arc<AtomicBool>,
) -> Result<(), MqttError> {
    let mqtt = cfg.mqtt.as_ref().ok_or(MqttError::NotConfigured)?;
    mqtt.validate_for_connect()
        .map_err(MqttError::InvalidConfig)?;

    let ctrl = MysticLightController::open_vid_pid(cfg.device.vid, cfg.device.pid)?;

    // Resume last persisted state immediately on boot (even before broker is reachable),
    // falling back to reading the controller's live hardware state.
    let mut state = load_initial_state(state_path, &ctrl, cfg);
    let mut active_anim = apply_state(&ctrl, cfg, &state)?;

    let discovery_json = serde_json::to_string(&build_discovery_payload(mqtt, cfg))?;
    let discovery_topic = mqtt.discovery_topic();
    let availability_topic = mqtt.availability_topic();
    let command_topic = mqtt.command_topic();
    let state_topic = mqtt.state_topic();

    let (client, mut connection) = Client::new(build_mqtt_options(mqtt), REQUEST_QUEUE_CAPACITY);
    let (tx, rx) = mpsc::channel::<WorkerEvent>();

    let net_stop = Arc::clone(&stop);
    let net_client = client.clone();
    let net_discovery_topic = discovery_topic.clone();
    let net_discovery_json = discovery_json.clone();
    let net_availability_topic = availability_topic.clone();
    let net_command_topic = command_topic.clone();
    let broker_label = format!("{}:{}", mqtt.broker_host, mqtt.broker_port);

    let net_thread = thread::spawn(move || {
        let mut backoff = MIN_RECONNECT_DELAY;
        for event in connection.iter() {
            if net_stop.load(Ordering::SeqCst) {
                break;
            }
            match event {
                Ok(Event::Incoming(Packet::ConnAck(_))) => {
                    backoff = MIN_RECONNECT_DELAY;
                    println!("MQTT connected to {broker_label}");
                    if let Err(e) = net_client.publish(
                        &net_discovery_topic,
                        QOS,
                        true,
                        net_discovery_json.clone(),
                    ) {
                        eprintln!("warn: failed to publish discovery: {e}");
                    }
                    if let Err(e) = net_client.publish(&net_availability_topic, QOS, true, "online")
                    {
                        eprintln!("warn: failed to publish availability: {e}");
                    }
                    if let Err(e) = net_client.subscribe(&net_command_topic, QOS) {
                        eprintln!("warn: failed to subscribe to {net_command_topic}: {e}");
                    }
                    let _ = tx.send(WorkerEvent::Connected);
                }
                Ok(Event::Incoming(Packet::Publish(msg))) => {
                    if msg.topic == net_command_topic {
                        match serde_json::from_slice::<HaLightCommand>(&msg.payload) {
                            Ok(cmd) => {
                                let _ = tx.send(WorkerEvent::Command(cmd));
                            }
                            Err(e) => {
                                eprintln!(
                                    "warn: invalid JSON on {net_command_topic}: {e} (payload={:?})",
                                    String::from_utf8_lossy(&msg.payload)
                                );
                            }
                        }
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    if net_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    eprintln!("MQTT connection error ({broker_label}): {err}; retrying in {}s", backoff.as_secs());
                    sleep_interruptible(backoff, &net_stop);
                    backoff = (backoff * 2).min(MAX_RECONNECT_DELAY);
                }
            }
        }
    });

    println!(
        "MQTT bridge running for '{}' (discovery={}, command={}, state={}). Press Ctrl-C to stop.",
        mqtt.device_id, discovery_topic, command_topic, state_topic
    );

    // Main HID worker loop: owns `MysticLightController` exclusively (zero USB contention).
    while !stop.load(Ordering::SeqCst) {
        let wait = match &active_anim {
            Some(anim) => anim
                .frame_time
                .saturating_sub(anim.last_tick.elapsed()),
            None => IDLE_POLL_INTERVAL,
        };

        match rx.recv_timeout(wait) {
            Ok(WorkerEvent::Connected) => {
                publish_state(&client, &state_topic, &state);
            }
            Ok(WorkerEvent::Command(cmd)) => {
                if state.apply_command(&cmd, &cfg.presets) {
                    match apply_state(&ctrl, cfg, &state) {
                        Ok(next_anim) => {
                            active_anim = next_anim;
                            if let Err(e) = state.save(state_path) {
                                eprintln!(
                                    "warn: failed to save state to {}: {e}",
                                    state_path.display()
                                );
                            }
                            publish_state(&client, &state_topic, &state);
                        }
                        Err(e) => {
                            eprintln!("warn: failed to apply light state to hardware: {e}");
                        }
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        if let Some(anim) = active_anim.as_mut() {
            let now = Instant::now();
            if now.duration_since(anim.last_tick) >= anim.frame_time {
                let dt = now.duration_since(anim.last_tick).as_secs_f32().min(0.1);
                anim.last_tick = now;
                anim.phase_t += dt * anim.speed;

                render_animation_frame(
                    anim.effect,
                    &anim.palette,
                    anim.phase_t,
                    anim.brightness,
                    &mut anim.frame,
                );

                match ctrl.send_direct_target(anim.zone, &anim.frame) {
                    Ok(()) => anim.consecutive_timeouts = 0,
                    Err(e) if e.raw_os_error() == Some(121) => {
                        anim.consecutive_timeouts += 1;
                        if anim.consecutive_timeouts == 1 || anim.consecutive_timeouts.is_multiple_of(10) {
                            eprintln!(
                                "warn: transient USB HID timeout during MQTT animation (#{})",
                                anim.consecutive_timeouts
                            );
                        }
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(e) => {
                        eprintln!("warn: animation HID error: {e}; pausing animation");
                        active_anim = None;
                    }
                }
            }
        }
    }

    println!("Shutting down MQTT bridge...");
    let _ = client.publish(&availability_topic, QOS, true, "offline");
    let _ = client.disconnect();
    let _ = net_thread.join();
    Ok(())
}

fn load_initial_state(state_path: &Path, ctrl: &MysticLightController, cfg: &Config) -> LightState {
    match LightState::load(state_path) {
        Ok(Some(mut saved)) => {
            // If a saved preset was removed from config.toml, fall back gracefully to solid color.
            if let Some(ref eff) = saved.effect
                && !cfg.presets.contains_key(eff)
            {
                eprintln!(
                    "warn: saved preset '{eff}' no longer exists in config.toml; resuming solid color"
                );
                saved.effect = None;
            }
            println!(
                "Resuming saved state from {} (on={}, brightness={}, color={}, effect={:?})",
                state_path.display(),
                saved.is_on,
                saved.brightness,
                saved.color,
                saved.effect
            );
            return saved;
        }
        Ok(None) => {}
        Err(e) => {
            eprintln!(
                "warn: could not read saved state {}: {e}; reading live controller state",
                state_path.display()
            );
        }
    }

    if let Ok(zones) = ctrl.read_zones() {
        let primary = cfg
            .defaults
            .zone
            .expand()
            .into_iter()
            .next()
            .unwrap_or(Zone::Jargb1);
        if let Some(st) = zones.into_iter().find(|z| z.zone == primary) {
            let is_on = st.mode_raw != Mode::Off as u8;
            let color = if st.color1 == Rgb::BLACK {
                Rgb::CYAN
            } else {
                st.color1
            };
            let brightness = ((st.brightness_pct as f32 / 100.0) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
            return LightState {
                is_on,
                brightness: if brightness == 0 { 255 } else { brightness },
                color,
                effect: None,
            };
        }
    }

    LightState::default()
}

fn apply_state(
    ctrl: &MysticLightController,
    cfg: &Config,
    state: &LightState,
) -> io::Result<Option<ActiveAnimation>> {
    if !state.is_on || state.brightness == 0 {
        let zones = cfg.defaults.zone.expand();
        ctrl.update_zones(&zones, |st| {
            st.mode_raw = Mode::Off as u8;
            st.color1 = Rgb::BLACK;
            st.color2 = Rgb::BLACK;
            st.color3 = Rgb::BLACK;
            st.merge = st.zone == Zone::SelectAll;
            st.user_color = true;
            st.brightness_pct = 0;
            st.speed = 0;
        })?;
        return Ok(None);
    }

    let ha_bright_scale = state.brightness as f32 / 255.0;

    if let Some(ref preset_name) = state.effect
        && let Some(preset) = cfg.presets.get(preset_name)
    {
        return match preset {
            Preset::Set {
                color,
                mode,
                color2,
                zone,
                brightness,
                speed,
                rainbow,
                inward,
                leds,
            } => {
                let target = zone.unwrap_or(cfg.defaults.zone);
                let mode_val = mode.unwrap_or(cfg.defaults.mode);
                let base_bright = brightness.unwrap_or(cfg.defaults.brightness);
                let eff_bright = ((base_bright as f32) * ha_bright_scale)
                    .round()
                    .clamp(0.0, 100.0) as u8;
                let c1 = *color;
                let c2 = color2.unwrap_or(c1);
                let spd = speed.unwrap_or(cfg.defaults.speed);
                let led_count = leds.unwrap_or(cfg.defaults.leds);

                let zones = target.expand();
                ctrl.update_zones(&zones, |st| {
                    st.mode_raw = mode_val as u8;
                    st.color1 = c1;
                    st.color2 = c2;
                    st.color3 = c1;
                    st.color_count = if *rainbow { 0x03 } else { 0x00 };
                    st.merge = st.zone == Zone::SelectAll;
                    st.inward = *inward;
                    st.user_color = !*rainbow;
                    st.brightness_pct = eff_bright;
                    st.speed = spd;
                    if st.zone.is_argb_header() {
                        st.leds = led_count;
                    }
                })?;
                Ok(None)
            }
            Preset::Direct { colors, zone, leds } => {
                let target = zone.unwrap_or(cfg.defaults.zone);
                let led_count = leds.unwrap_or(cfg.defaults.leds);
                let pixels: Vec<Rgb> = build_gradient(colors, led_count as usize)
                    .into_iter()
                    .map(|c| c.scale(ha_bright_scale))
                    .collect();
                ctrl.enable_direct_mode(led_count)?;
                ctrl.send_direct_target(target, &pixels)?;
                Ok(None)
            }
            Preset::Animate {
                effect,
                colors,
                zone,
                speed,
                brightness,
                fps,
                leds,
                ..
            } => {
                let eff = effect.unwrap_or(cfg.animate.effect);
                let target = zone.unwrap_or(cfg.defaults.zone);
                let spd = speed.unwrap_or(cfg.animate.speed);
                let preset_bright = brightness.unwrap_or(cfg.defaults.brightness) as f32 / 100.0;
                let fps_val = fps.unwrap_or(cfg.animate.fps).max(1);
                let led_count = leds.unwrap_or(cfg.defaults.leds);
                let palette = resolve_palette(eff, colors);

                ctrl.enable_direct_mode(led_count)?;
                let mut frame = vec![Rgb::BLACK; led_count as usize];
                let eff_bright = (preset_bright * ha_bright_scale).clamp(0.0, 1.0);
                render_animation_frame(eff, &palette, 0.0, eff_bright, &mut frame);
                let _ = ctrl.send_direct_target(target, &frame);

                Ok(Some(ActiveAnimation {
                    effect: eff,
                    palette,
                    zone: target,
                    speed: spd,
                    brightness: eff_bright,
                    frame_time: Duration::from_secs_f64(1.0 / fps_val as f64),
                    frame,
                    phase_t: 0.0,
                    last_tick: Instant::now(),
                    consecutive_timeouts: 0,
                }))
            }
        };
    }

    // Solid RGB mode: scale RGB directly by `brightness / 255` and keep hardware brightness
    // at 100% so Home Assistant's slider dims smoothly across all 256 levels instead of 20% steps.
    let scaled = state.color.scale(ha_bright_scale);
    let zones = cfg.defaults.zone.expand();
    let led_count = cfg.defaults.leds;
    ctrl.update_zones(&zones, |st| {
        st.mode_raw = Mode::Steady as u8;
        st.color1 = scaled;
        st.color2 = scaled;
        st.color3 = scaled;
        st.color_count = 0x00;
        st.merge = st.zone == Zone::SelectAll;
        st.inward = false;
        st.user_color = true;
        st.brightness_pct = 100;
        st.speed = cfg.defaults.speed;
        if st.zone.is_argb_header() {
            st.leds = led_count;
        }
    })?;
    Ok(None)
}

fn publish_state(client: &Client, state_topic: &str, state: &LightState) {
    match serde_json::to_string(&state.to_ha_state()) {
        Ok(payload) => {
            if let Err(e) = client.publish(state_topic, QOS, true, payload) {
                eprintln!("warn: failed to publish state to {state_topic}: {e}");
            }
        }
        Err(e) => eprintln!("warn: failed to serialize HA state: {e}"),
    }
}

fn sleep_interruptible(duration: Duration, stop: &AtomicBool) {
    let end = Instant::now() + duration;
    while Instant::now() < end && !stop.load(Ordering::SeqCst) {
        let rem = end.saturating_duration_since(Instant::now());
        thread::sleep(rem.min(Duration::from_millis(200)));
    }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::process;

    use super::*;

    fn sample_config() -> (Config, MqttConfig) {
        let raw = r##"
[defaults]
zone = "jargb1"
leds = 77

[mqtt]
device_id = "pc-lights"
name = "Light Base PC"
broker_host = "192.168.1.10"
password = "secret"

[presets.chill]
type = "set"
color = "ice"
mode = "breathing"

[presets.cyberpunk]
type = "direct"
colors = ["#ff0066", "#00ffff"]

[presets.rainbow]
type = "animate"
effect = "rainbow"
fps = 60
"##;
        let cfg: Config = toml::from_str(raw).unwrap();
        let mqtt = cfg.mqtt.clone().unwrap();
        (cfg, mqtt)
    }

    #[test]
    fn discovery_payload_matches_ha_device_schema() {
        let (cfg, mqtt) = sample_config();
        let payload = build_discovery_payload(&mqtt, &cfg);
        let json = serde_json::to_value(&payload).unwrap();

        assert_eq!(json["dev"]["ids"][0], "pc-lights");
        assert_eq!(json["dev"]["name"], "Light Base PC");
        assert_eq!(json["avty_t"], "home/pc-lights/availability");
        assert_eq!(json["pl_avail"], "online");
        assert_eq!(json["pl_not_avail"], "offline");

        let light = &json["cmps"]["light"];
        assert_eq!(light["p"], "light");
        assert_eq!(light["schema"], "json");
        assert_eq!(light["cmd_t"], "home/pc-lights/light/set");
        assert_eq!(light["stat_t"], "home/pc-lights/light/state");
        assert_eq!(light["brightness"], true);
        assert_eq!(light["supported_color_modes"], serde_json::json!(["rgb"]));
        assert_eq!(light["effect"], true);
        assert_eq!(
            light["effect_list"],
            serde_json::json!(["chill", "cyberpunk", "rainbow"])
        );
    }

    #[test]
    fn mqtt_options_set_lwt_and_credentials() {
        let (_cfg, mqtt) = sample_config();
        let opts = build_mqtt_options(&mqtt);

        assert_eq!(opts.broker_address(), ("192.168.1.10".to_string(), 1883));
        assert_eq!(opts.client_id(), "pc-lights");
        let creds = opts.credentials().expect("credentials set");
        assert_eq!(creds.username, "pc-lights");
        assert_eq!(creds.password, "secret");

        let lwt = opts.last_will().expect("LWT set");
        assert_eq!(lwt.topic, "home/pc-lights/availability");
        assert_eq!(lwt.message, "offline");
        assert!(lwt.retain);
    }

    #[test]
    fn command_state_transitions_preserve_and_clear_effects_properly() {
        let (cfg, _mqtt) = sample_config();
        let mut st = LightState::default();

        // Select preset
        let cmd_eff: HaLightCommand =
            serde_json::from_str(r#"{"state":"ON","effect":"rainbow"}"#).unwrap();
        assert!(st.apply_command(&cmd_eff, &cfg.presets));
        assert!(st.is_on);
        assert_eq!(st.effect.as_deref(), Some("rainbow"));

        // Brightness slider keeps active preset
        let cmd_dim: HaLightCommand =
            serde_json::from_str(r#"{"state":"ON","brightness":128}"#).unwrap();
        assert!(st.apply_command(&cmd_dim, &cfg.presets));
        assert_eq!(st.brightness, 128);
        assert_eq!(st.effect.as_deref(), Some("rainbow"));

        // Picking RGB color clears preset
        let cmd_rgb: HaLightCommand =
            serde_json::from_str(r#"{"state":"ON","color":{"r":255,"g":0,"b":102}}"#).unwrap();
        assert!(st.apply_command(&cmd_rgb, &cfg.presets));
        assert_eq!(st.color, Rgb::new(255, 0, 102));
        assert_eq!(st.effect, None);

        // Turning OFF remembers color & brightness; turning ON restores them
        let cmd_off: HaLightCommand = serde_json::from_str(r#"{"state":"OFF"}"#).unwrap();
        assert!(st.apply_command(&cmd_off, &cfg.presets));
        assert!(!st.is_on);
        assert_eq!(st.color, Rgb::new(255, 0, 102));
        assert_eq!(st.brightness, 128);

        let cmd_on: HaLightCommand = serde_json::from_str(r#"{"state":"ON"}"#).unwrap();
        assert!(st.apply_command(&cmd_on, &cfg.presets));
        assert!(st.is_on);
        assert_eq!(st.color, Rgb::new(255, 0, 102));

        // Unknown effect is rejected cleanly
        let cmd_bad: HaLightCommand =
            serde_json::from_str(r#"{"state":"ON","effect":"does-not-exist"}"#).unwrap();
        assert!(!st.apply_command(&cmd_bad, &cfg.presets));
    }

    #[test]
    fn state_persistence_roundtrips_and_overwrites() {
        let path = env::temp_dir().join(format!(
            "light-controller-state-test-{}.json",
            process::id()
        ));
        let st1 = LightState {
            is_on: true,
            brightness: 200,
            color: Rgb::new(10, 20, 30),
            effect: Some("cyberpunk".to_string()),
        };
        st1.save(&path).expect("first save succeeds");
        assert_eq!(LightState::load(&path).unwrap(), Some(st1));

        let st2 = LightState {
            is_on: false,
            brightness: 100,
            color: Rgb::CYAN,
            effect: None,
        };
        st2.save(&path).expect("overwrite save succeeds");
        assert_eq!(LightState::load(&path).unwrap(), Some(st2));

        let _ = fs::remove_file(&path);
    }
}
