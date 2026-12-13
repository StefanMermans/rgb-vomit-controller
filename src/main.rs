mod color;
mod config;
mod hid;
mod msi;

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use thiserror::Error;
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

use crate::color::Rgb;
use crate::config::{Animation, Config, ConfigError, Preset};
use crate::msi::{MAX_LEDS_PER_HEADER, Mode, MysticLightController, Zone, ZoneTarget};

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn ctrl_handler(_ctrl_type: u32) -> i32 {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
    1
}

#[derive(Debug, Error)]
enum AppError {
    #[error(transparent)]
    Config(#[from] ConfigError),

    #[error(transparent)]
    Io(#[from] io::Error),

    #[error("unknown preset '{name}'. Available presets: {available}")]
    UnknownPreset { name: String, available: String },

    #[error("invalid argument: {0}")]
    InvalidArg(String),
}

#[derive(Parser)]
#[command(
    name = "light-controller",
    version,
    about = "Direct USB HID RGB controller for MSI Mystic Light 761-byte motherboards (0DB0:0076)"
)]
struct Cli {
    /// Path to config.toml (defaults to platform config dir)
    #[arg(long, global = true, env = "LIGHT_CONTROLLER_CONFIG", value_name = "PATH")]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Inspect the RGB controller, EZ LED BIOS status, and current zone states
    Status {
        /// Show all 18 controller zones (including unused/unmapped ones)
        #[arg(long)]
        all: bool,
    },

    /// Set a persistent hardware color/effect (no background process needed)
    Set {
        /// Color name (cyan, purple, warmwhite, ...), #RRGGBB, #RGB, or R,G,B
        color: Rgb,

        /// Hardware effect mode (overrides config defaults.mode)
        #[arg(short, long, value_enum)]
        mode: Option<Mode>,

        /// Optional secondary color (used by multi-color hardware modes)
        #[arg(long)]
        color2: Option<Rgb>,

        /// Target zone(s) (overrides config defaults.zone)
        #[arg(short, long, value_enum)]
        zone: Option<ZoneTarget>,

        /// Brightness 0..100 (hardware steps in 20% increments; overrides config defaults.brightness)
        #[arg(short, long, value_parser = clap::value_parser!(u8).range(0..=100))]
        brightness: Option<u8>,

        /// Animation speed (0 = slow, 1 = medium, 2 = fast; overrides config defaults.speed)
        #[arg(short, long, value_parser = clap::value_parser!(u8).range(0..=2))]
        speed: Option<u8>,

        /// Use built-in rainbow palette instead of custom color
        #[arg(long)]
        rainbow: bool,

        /// Reverse hardware animation direction
        #[arg(long)]
        inward: bool,

        /// LED count per ARGB header (1..120; overrides config defaults.leds)
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..=120))]
        leds: Option<u8>,
    },

    /// Turn lights off
    Off {
        /// Target zone(s) (overrides config defaults.zone)
        #[arg(short, long, value_enum)]
        zone: Option<ZoneTarget>,
    },

    /// Stream a static solid color or multi-stop per-LED gradient via Direct mode (Report 0x51)
    Direct {
        /// One or more color stops (multiple colors form a smooth gradient)
        #[arg(required = true)]
        colors: Vec<Rgb>,

        /// Target zone(s) (overrides config defaults.zone)
        #[arg(short, long, value_enum)]
        zone: Option<ZoneTarget>,

        /// LED count per ARGB header (1..120; overrides config defaults.leds)
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..=120))]
        leds: Option<u8>,
    },

    /// Run a live software-driven per-LED animation via Direct mode (Ctrl-C to stop)
    Animate {
        /// Animation pattern (overrides config animate.effect)
        #[arg(value_enum)]
        effect: Option<Animation>,

        /// Base color(s) for pulse / wave / chase
        #[arg(short, long, num_args = 1..)]
        colors: Vec<Rgb>,

        /// Target zone(s) (overrides config defaults.zone)
        #[arg(short, long, value_enum)]
        zone: Option<ZoneTarget>,

        /// Speed multiplier (e.g. 0.5 = slower, 2.0 = faster; overrides config animate.speed)
        #[arg(short, long)]
        speed: Option<f32>,

        /// Brightness 0..100 (overrides config defaults.brightness)
        #[arg(short, long, value_parser = clap::value_parser!(u8).range(0..=100))]
        brightness: Option<u8>,

        /// Target refresh rate in frames per second (overrides config animate.fps)
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=60))]
        fps: Option<u32>,

        /// LED count per ARGB header (1..120; overrides config defaults.leds)
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..=120))]
        leds: Option<u8>,

        /// Optional duration in seconds (omit to run until Ctrl-C)
        #[arg(long)]
        duration: Option<f32>,
    },

    /// Apply a named preset defined in config.toml (omit name to list presets)
    Preset {
        /// Name of the preset to run
        name: Option<String>,
    },

    /// Manage the TOML configuration file
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },

    /// Identify which motherboard header your case/fans are plugged into by lighting each one in turn
    ProbeZones {
        /// Milliseconds to hold each header lit
        #[arg(long, default_value_t = 2000)]
        delay_ms: u64,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Print the resolved config file path
    Path,

    /// Create a starter config.toml at the config path
    Init {
        /// Default target zone written to the starter config
        #[arg(short, long, value_enum, default_value_t = ZoneTarget::Jargb1)]
        zone: ZoneTarget,

        /// Default LED count per ARGB header (1..120)
        #[arg(long, default_value_t = 77, value_parser = clap::value_parser!(u8).range(1..=120))]
        leds: u8,

        /// Default animation FPS (1..60)
        #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u32).range(1..=60))]
        fps: u32,

        /// Overwrite an existing config file
        #[arg(short, long)]
        force: bool,
    },

    /// Show the effective resolved configuration as TOML
    Show,

    /// Parse and validate the configuration file
    Validate,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), AppError> {
    let cli = Cli::parse();

    // Config management subcommands do not require opening USB HID hardware.
    if let Command::Config { action } = cli.command {
        return cmd_config(cli.config.as_deref(), action);
    }

    let (cfg, _loaded_from) = Config::load(cli.config.as_deref())?;

    // Listing presets also does not need hardware access.
    if let Command::Preset { name: None } = &cli.command {
        cmd_list_presets(&cfg);
        return Ok(());
    }

    let ctrl = MysticLightController::open_vid_pid(cfg.device.vid, cfg.device.pid)?;

    match cli.command {
        Command::Status { all } => cmd_status(&ctrl, all)?,
        Command::Set {
            color,
            mode,
            color2,
            zone,
            brightness,
            speed,
            rainbow,
            inward,
            leds,
        } => cmd_set(
            &ctrl,
            zone.unwrap_or(cfg.defaults.zone),
            mode.unwrap_or(cfg.defaults.mode),
            color,
            color2.unwrap_or(color),
            brightness.unwrap_or(cfg.defaults.brightness),
            speed.unwrap_or(cfg.defaults.speed),
            rainbow,
            inward,
            leds.unwrap_or(cfg.defaults.leds),
        )?,
        Command::Off { zone } => cmd_set(
            &ctrl,
            zone.unwrap_or(cfg.defaults.zone),
            Mode::Off,
            Rgb::BLACK,
            Rgb::BLACK,
            0,
            0,
            false,
            false,
            cfg.defaults.leds,
        )?,
        Command::Direct { colors, zone, leds } => cmd_direct(
            &ctrl,
            zone.unwrap_or(cfg.defaults.zone),
            &colors,
            leds.unwrap_or(cfg.defaults.leds),
        )?,
        Command::Animate {
            effect,
            colors,
            zone,
            speed,
            brightness,
            fps,
            leds,
            duration,
        } => {
            let resolved_speed = speed.unwrap_or(cfg.animate.speed);
            if !resolved_speed.is_finite() || resolved_speed <= 0.0 {
                return Err(AppError::InvalidArg(format!(
                    "--speed must be a positive number (got {resolved_speed})"
                )));
            }
            if let Some(d) = duration
                && (!d.is_finite() || d <= 0.0)
            {
                return Err(AppError::InvalidArg(format!(
                    "--duration must be a positive number (got {d})"
                )));
            }
            cmd_animate(
                &ctrl,
                effect.unwrap_or(cfg.animate.effect),
                zone.unwrap_or(cfg.defaults.zone),
                &colors,
                resolved_speed,
                brightness.unwrap_or(cfg.defaults.brightness),
                fps.unwrap_or(cfg.animate.fps),
                leds.unwrap_or(cfg.defaults.leds),
                duration,
            )?;
        }
        Command::Preset { name: Some(name) } => cmd_run_preset(&ctrl, &cfg, &name)?,
        Command::Preset { name: None } | Command::Config { .. } => unreachable!(),
        Command::ProbeZones { delay_ms } => cmd_probe_zones(&ctrl, delay_ms)?,
    }

    Ok(())
}

fn cmd_config(explicit: Option<&std::path::Path>, action: ConfigAction) -> Result<(), AppError> {
    match action {
        ConfigAction::Path => {
            let path = Config::resolve_path(explicit)?;
            println!("{}", path.display());
        }
        ConfigAction::Init {
            zone,
            leds,
            fps,
            force,
        } => {
            let path = Config::resolve_path(explicit)?;
            Config::write_starter(&path, zone, leds, fps, force)?;
            println!("Wrote starter config to {}", path.display());
        }
        ConfigAction::Show => {
            let (cfg, source) = Config::load(explicit)?;
            match source {
                Some(path) => println!("# Loaded from: {}", path.display()),
                None => println!(
                    "# No config file found (showing built-in defaults; run `light-controller config init` to create one)"
                ),
            }
            let rendered = toml::to_string_pretty(&cfg)
                .map_err(|e| AppError::InvalidArg(format!("failed to serialize config: {e}")))?;
            print!("{rendered}");
        }
        ConfigAction::Validate => {
            let path = Config::resolve_path(explicit)?;
            let cfg = Config::load_from_file(&path)?;
            println!(
                "Config valid: {} (zone={:?}, leds={}, fps={}, {} preset(s))",
                path.display(),
                cfg.defaults.zone,
                cfg.defaults.leds,
                cfg.animate.fps,
                cfg.presets.len(),
            );
        }
    }
    Ok(())
}

fn cmd_list_presets(cfg: &Config) {
    if cfg.presets.is_empty() {
        println!("No presets configured. Run `light-controller config init` to create starter presets.");
        return;
    }
    println!("Available presets:");
    for (name, preset) in &cfg.presets {
        match preset {
            Preset::Set { color, mode, .. } => {
                let m = mode.unwrap_or(cfg.defaults.mode);
                println!(
                    "  {name:<14} | set     | {} {} (mode={m})",
                    color.ansi_swatch(),
                    color.to_hex()
                );
            }
            Preset::Direct { colors, .. } => {
                let stops: Vec<String> = colors
                    .iter()
                    .map(|c| format!("{} {}", c.ansi_swatch(), c.to_hex()))
                    .collect();
                println!("  {name:<14} | direct  | {}", stops.join(" -> "));
            }
            Preset::Animate {
                effect, fps, speed, ..
            } => {
                let eff = effect.unwrap_or(cfg.animate.effect);
                let f = fps.unwrap_or(cfg.animate.fps);
                let s = speed.unwrap_or(cfg.animate.speed);
                println!("  {name:<14} | animate | {eff:?} @ {f} FPS (speed={s:.2}x)");
            }
        }
    }
}

fn cmd_run_preset(
    ctrl: &MysticLightController,
    cfg: &Config,
    name: &str,
) -> Result<(), AppError> {
    let Some(preset) = cfg.presets.get(name) else {
        let available = if cfg.presets.is_empty() {
            "(none — run `light-controller config init`)".to_string()
        } else {
            cfg.presets.keys().cloned().collect::<Vec<_>>().join(", ")
        };
        return Err(AppError::UnknownPreset {
            name: name.to_string(),
            available,
        });
    };

    match preset {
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
        } => cmd_set(
            ctrl,
            zone.unwrap_or(cfg.defaults.zone),
            mode.unwrap_or(cfg.defaults.mode),
            *color,
            color2.unwrap_or(*color),
            brightness.unwrap_or(cfg.defaults.brightness),
            speed.unwrap_or(cfg.defaults.speed),
            *rainbow,
            *inward,
            leds.unwrap_or(cfg.defaults.leds),
        )?,
        Preset::Direct { colors, zone, leds } => cmd_direct(
            ctrl,
            zone.unwrap_or(cfg.defaults.zone),
            colors,
            leds.unwrap_or(cfg.defaults.leds),
        )?,
        Preset::Animate {
            effect,
            colors,
            zone,
            speed,
            brightness,
            fps,
            leds,
            duration,
        } => cmd_animate(
            ctrl,
            effect.unwrap_or(cfg.animate.effect),
            zone.unwrap_or(cfg.defaults.zone),
            colors,
            speed.unwrap_or(cfg.animate.speed),
            brightness.unwrap_or(cfg.defaults.brightness),
            fps.unwrap_or(cfg.animate.fps),
            leds.unwrap_or(cfg.defaults.leds),
            *duration,
        )?,
    }
    Ok(())
}

fn cmd_status(ctrl: &MysticLightController, show_all: bool) -> io::Result<()> {
    let dev = ctrl.device();
    let ez = ctrl.is_ez_led_enabled()?;
    let zones = ctrl.read_zones()?;

    println!(
        "Device : {} ({:04X}:{:04X} v{:04X})",
        dev.product, dev.vid, dev.pid, dev.version
    );
    if show_all {
        println!("Path   : {}", dev.path);
    }
    println!(
        "HID    : input={}B output={}B feature={}B (usage {:04X}:{:04X})",
        dev.caps.input_report_len,
        dev.caps.output_report_len,
        dev.caps.feature_report_len,
        dev.caps.usage_page,
        dev.caps.usage
    );
    println!(
        "EZ LED : {}",
        if ez {
            "ENABLED"
        } else {
            "DISABLED (check BIOS)"
        }
    );
    println!();

    for st in zones {
        let is_default = Zone::DEFAULT_ACTIVE.contains(&st.zone);
        if !show_all && st.mode_raw == 0 && !is_default {
            continue;
        }
        let mode_str = st
            .mode()
            .map(|m| m.name().to_string())
            .unwrap_or_else(|| format!("0x{:02x}", st.mode_raw));
        let palette = if st.user_color { "user" } else { "rainbow" };
        println!(
            "  {:<9} | {:<10} | {} {} ({:3},{:3},{:3}) | {:<7} | {:3}% | spd={} | merge={} | leds={:3}",
            st.zone.name(),
            mode_str,
            st.color1.ansi_swatch(),
            st.color1.to_hex(),
            st.color1.r,
            st.color1.g,
            st.color1.b,
            palette,
            st.brightness_pct,
            st.speed,
            u8::from(st.merge),
            st.leds,
        );
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_set(
    ctrl: &MysticLightController,
    target: ZoneTarget,
    mode: Mode,
    color1: Rgb,
    color2: Rgb,
    brightness: u8,
    speed: u8,
    rainbow: bool,
    inward: bool,
    leds: u8,
) -> io::Result<()> {
    let zones = target.expand();
    let updated = ctrl.update_zones(&zones, |st| {
        st.mode_raw = mode as u8;
        st.color1 = color1;
        st.color2 = color2;
        st.color3 = color1;
        st.color_count = if rainbow { 0x03 } else { 0x00 };
        st.merge = st.zone == Zone::SelectAll;
        st.inward = inward;
        st.user_color = !rainbow;
        st.brightness_pct = brightness;
        st.speed = speed;
        if st.zone.is_argb_header() {
            st.leds = leds;
        }
    })?;

    let names: Vec<&str> = updated.iter().map(|s| s.zone.name()).collect();
    let first = &updated[0];
    println!(
        "Updated [{}] -> mode={} {} {} bright={}% leds={}",
        names.join(", "),
        first.mode().map(|m| m.name()).unwrap_or("unknown"),
        first.color1.ansi_swatch(),
        first.color1.to_hex(),
        first.brightness_pct,
        first.leds
    );
    Ok(())
}

fn build_gradient(stops: &[Rgb], count: usize) -> Vec<Rgb> {
    if stops.len() == 1 || count <= 1 {
        return vec![stops[0]; count];
    }
    let last_seg = (stops.len() - 1) as f32;
    let denom = (count - 1) as f32;
    (0..count)
        .map(|i| {
            let pos = (i as f32 / denom) * last_seg;
            let idx = (pos.floor() as usize).min(stops.len() - 2);
            let frac = pos - idx as f32;
            stops[idx].lerp(stops[idx + 1], frac)
        })
        .collect()
}

fn cmd_direct(
    ctrl: &MysticLightController,
    zone: ZoneTarget,
    colors: &[Rgb],
    leds: u8,
) -> io::Result<()> {
    let pixels = build_gradient(colors, leds as usize);
    ctrl.enable_direct_mode(leds)?;
    ctrl.send_direct_target(zone, &pixels)?;
    let swatches: Vec<String> = colors
        .iter()
        .map(|c| format!("{} {}", c.ansi_swatch(), c.to_hex()))
        .collect();
    println!(
        "Direct frame sent ({leds} LEDs, zone={zone:?}): {}",
        swatches.join(" -> ")
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_animate(
    ctrl: &MysticLightController,
    effect: Animation,
    zone: ZoneTarget,
    colors: &[Rgb],
    speed: f32,
    brightness: u8,
    fps: u32,
    leds: u8,
    duration: Option<f32>,
) -> io::Result<()> {
    STOP_REQUESTED.store(false, Ordering::SeqCst);
    unsafe {
        SetConsoleCtrlHandler(Some(ctrl_handler), 1);
    }

    let n = leds as usize;
    let bright = (brightness as f32 / 100.0).clamp(0.0, 1.0);
    let palette: Vec<Rgb> = if colors.is_empty() {
        match effect {
            Animation::Rainbow => vec![],
            Animation::Wave => vec![Rgb::CYAN, Rgb::new(140, 0, 255)],
            Animation::Pulse => vec![Rgb::CYAN],
            Animation::Chase => vec![Rgb::CYAN, Rgb::new(10, 0, 30)],
        }
    } else {
        colors.to_vec()
    };

    ctrl.enable_direct_mode(leds)?;
    println!(
        "Running {:?} animation ({leds} LEDs @ {fps} FPS, zone={zone:?}, speed={speed:.2}x). Press Ctrl-C to stop.",
        effect
    );

    let frame_time = Duration::from_secs_f64(1.0 / fps as f64);
    let start = Instant::now();
    let mut last_tick = start;
    let mut phase_t = 0.0f32;
    let mut frame = vec![Rgb::BLACK; n];
    let mut frames_sent = 0u64;
    let mut timeouts = 0u64;
    let mut consecutive_timeouts = 0u32;

    while !STOP_REQUESTED.load(Ordering::SeqCst) {
        let now = Instant::now();
        if let Some(max_secs) = duration
            && now.duration_since(start).as_secs_f32() >= max_secs
        {
            break;
        }

        // Clamp dt so a transient stall never causes the animation to jump ahead
        let dt = now.duration_since(last_tick).as_secs_f32().min(0.1);
        last_tick = now;
        phase_t += dt * speed;
        let t = phase_t;

        match effect {
            Animation::Rainbow => {
                for (i, px) in frame.iter_mut().enumerate() {
                    let hue = (i as f32 / n as f32) * 360.0 - t * 90.0;
                    *px = Rgb::from_hsv(hue, 1.0, bright);
                }
            }
            Animation::Wave => {
                let c1 = palette[0];
                let c2 = *palette.get(1).unwrap_or(&Rgb::BLACK);
                for (i, px) in frame.iter_mut().enumerate() {
                    let phase = (i as f32 / n as f32) * std::f32::consts::TAU - t * 3.0;
                    let mix = 0.5 + 0.5 * phase.sin();
                    *px = c1.lerp(c2, mix).scale(bright);
                }
            }
            Animation::Pulse => {
                let wave = 0.1 + 0.9 * (0.5 + 0.5 * (t * 2.2).sin());
                let idx = ((t * 0.35) as usize) % palette.len();
                let color = palette[idx].scale(wave * bright);
                frame.fill(color);
            }
            Animation::Chase => {
                let head = (t * 25.0).rem_euclid(n as f32);
                let fg = palette[0];
                let bg = *palette.get(1).unwrap_or(&Rgb::BLACK);
                let tail_len = (n as f32 * 0.22).max(4.0);
                for (i, px) in frame.iter_mut().enumerate() {
                    let dist = (head - i as f32).rem_euclid(n as f32);
                    let intensity = if dist < tail_len {
                        (1.0 - dist / tail_len).powi(2)
                    } else {
                        0.0
                    };
                    *px = bg.lerp(fg, intensity).scale(bright);
                }
            }
        }

        match ctrl.send_direct_target(zone, &frame) {
            Ok(()) => {
                frames_sent += 1;
                consecutive_timeouts = 0;
            }
            Err(e) if e.raw_os_error() == Some(121) => {
                timeouts += 1;
                consecutive_timeouts += 1;
                eprintln!(
                    "warn: USB HID timeout #{timeouts} (tip: target a single header with --zone jargb1 or stop MSI Mystic Light / SignalRGB services)"
                );
                if consecutive_timeouts >= 5 {
                    return Err(e);
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(e),
        }

        let elapsed = now.elapsed();
        if elapsed < frame_time {
            thread::sleep(frame_time - elapsed);
        }
    }

    let total_secs = start.elapsed().as_secs_f32().max(0.001);
    println!(
        "Stopped animation ({frames_sent} frames in {total_secs:.1}s, {:.1} avg FPS, {timeouts} USB timeouts).",
        frames_sent as f32 / total_secs
    );
    Ok(())
}

fn cmd_probe_zones(ctrl: &MysticLightController, delay_ms: u64) -> io::Result<()> {
    let original = ctrl.read_raw_config()?;
    let probe_list = [
        (Zone::Jargb1, Rgb::RED, "RED"),
        (Zone::Jargb2, Rgb::GREEN, "GREEN"),
        (Zone::Jargb3, Rgb::BLUE, "BLUE"),
        (Zone::Jaf, Rgb::CYAN, "CYAN"),
        (Zone::Jrgb1, Rgb::new(255, 0, 255), "MAGENTA"),
    ];

    println!("Probing motherboard headers one by one ({delay_ms}ms each)...");
    for (zone, color, label) in probe_list {
        ctrl.update_zones(&Zone::DEFAULT_ACTIVE, |st| {
            if st.zone == zone {
                st.mode_raw = Mode::Steady as u8;
                st.color1 = color;
                st.color2 = color;
                st.color3 = color;
                st.color_count = 0;
                st.merge = false;
                st.user_color = true;
                st.brightness_pct = 100;
                st.speed = 1;
                if st.zone.is_argb_header() {
                    st.leds = MAX_LEDS_PER_HEADER;
                }
            } else {
                st.mode_raw = Mode::Off as u8;
                st.color1 = Rgb::BLACK;
                st.merge = st.zone == Zone::SelectAll;
                st.user_color = true;
                st.brightness_pct = 0;
            }
        })?;
        print!(
            "  Lighting {:<7} -> {} {:<7} ... ",
            zone.name(),
            color.ansi_swatch(),
            label
        );
        io::stdout().flush()?;
        thread::sleep(Duration::from_millis(delay_ms));
        println!("done");
    }

    let mut restore = original;
    ctrl.write_raw_config(&mut restore)?;
    println!("Restored previous lighting configuration.");
    Ok(())
}
