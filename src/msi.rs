use std::fmt;
use std::io;
use std::thread;
use std::time::Duration;

use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::color::Rgb;
use crate::hid::HidDevice;

pub const MSI_VID: u16 = 0x0DB0;
pub const MSI_PID: u16 = 0x0076;

pub const REPORT_CONFIG_ID: u8 = 0x50;
pub const REPORT_DIRECT_ID: u8 = 0x51;

pub const MAX_LEDS_PER_HEADER: u8 = 120;
const ZONE_COUNT: usize = 18;
const ZONE_STRIDE: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Zone {
    Jargb1 = 0,
    Jargb2 = 1,
    Jargb3 = 2,
    Jaf = 3,
    Jpipe1 = 4,
    Jpipe2 = 5,
    Jpipe3 = 6,
    Jpipe4 = 7,
    Jpipe5 = 8,
    Jrgb1 = 9,
    Jrgb2 = 10,
    Onboard1 = 11,
    Onboard2 = 12,
    Onboard3 = 13,
    Onboard4 = 14,
    Onboard5 = 15,
    Onboard6 = 16,
    SelectAll = 17,
}

impl Zone {
    pub const ALL: [Zone; ZONE_COUNT] = [
        Zone::Jargb1,
        Zone::Jargb2,
        Zone::Jargb3,
        Zone::Jaf,
        Zone::Jpipe1,
        Zone::Jpipe2,
        Zone::Jpipe3,
        Zone::Jpipe4,
        Zone::Jpipe5,
        Zone::Jrgb1,
        Zone::Jrgb2,
        Zone::Onboard1,
        Zone::Onboard2,
        Zone::Onboard3,
        Zone::Onboard4,
        Zone::Onboard5,
        Zone::Onboard6,
        Zone::SelectAll,
    ];

    /// Physical headers present on MAG X870 TOMAHAWK WIFI (MS-7E51).
    pub const DEFAULT_ACTIVE: [Zone; 6] = [
        Zone::Jargb1,
        Zone::Jargb2,
        Zone::Jargb3,
        Zone::Jaf,
        Zone::Jrgb1,
        Zone::SelectAll,
    ];

    /// Addressable 5V headers (3x JARGB_V2 + 1x JAF EZ-Conn).
    pub const ARGB_HEADERS: [Zone; 4] = [Zone::Jargb1, Zone::Jargb2, Zone::Jargb3, Zone::Jaf];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn offset(self) -> usize {
        self.index() * ZONE_STRIDE + 1
    }

    pub const fn is_argb_header(self) -> bool {
        matches!(self, Zone::Jargb1 | Zone::Jargb2 | Zone::Jargb3 | Zone::Jaf)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Zone::Jargb1 => "jargb1",
            Zone::Jargb2 => "jargb2",
            Zone::Jargb3 => "jargb3",
            Zone::Jaf => "jaf",
            Zone::Jpipe1 => "jpipe1",
            Zone::Jpipe2 => "jpipe2",
            Zone::Jpipe3 => "jpipe3",
            Zone::Jpipe4 => "jpipe4",
            Zone::Jpipe5 => "jpipe5",
            Zone::Jrgb1 => "jrgb1",
            Zone::Jrgb2 => "jrgb2",
            Zone::Onboard1 => "onboard1",
            Zone::Onboard2 => "onboard2",
            Zone::Onboard3 => "onboard3",
            Zone::Onboard4 => "onboard4",
            Zone::Onboard5 => "onboard5",
            Zone::Onboard6 => "onboard6",
            Zone::SelectAll => "selectall",
        }
    }
}

impl fmt::Display for Zone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ZoneTarget {
    /// All active headers (JARGB1-3, JAF, JRGB1, SelectAll)
    All,
    /// All 5V addressable headers (JARGB1-3 + JAF; skips 12V JRGB1 for faster, stall-free streaming)
    Argb,
    Jargb1,
    Jargb2,
    Jargb3,
    Jaf,
    Jrgb1,
    SelectAll,
}

impl ZoneTarget {
    pub fn expand(self) -> Vec<Zone> {
        match self {
            ZoneTarget::All => Zone::DEFAULT_ACTIVE.to_vec(),
            ZoneTarget::Argb => Zone::ARGB_HEADERS.to_vec(),
            ZoneTarget::Jargb1 => vec![Zone::Jargb1],
            ZoneTarget::Jargb2 => vec![Zone::Jargb2],
            ZoneTarget::Jargb3 => vec![Zone::Jargb3],
            ZoneTarget::Jaf => vec![Zone::Jaf],
            ZoneTarget::Jrgb1 => vec![Zone::Jrgb1],
            ZoneTarget::SelectAll => vec![Zone::SelectAll],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    Off = 0x00,
    Wave = 0x01,
    Steady = 0x02,
    Flame = 0x03,
    Breathing = 0x04,
    ColorRing = 0x05,
    Lightning = 0x06,
    Recreation = 0x07,
    Meteor = 0x08,
    Direct = 0x09,
    GodLike = 0x0A,
}

impl Mode {
    pub fn from_byte(b: u8) -> Option<Self> {
        match b {
            0x00 => Some(Self::Off),
            0x01 => Some(Self::Wave),
            0x02 => Some(Self::Steady),
            0x03 => Some(Self::Flame),
            0x04 => Some(Self::Breathing),
            0x05 => Some(Self::ColorRing),
            0x06 => Some(Self::Lightning),
            0x07 => Some(Self::Recreation),
            0x08 => Some(Self::Meteor),
            0x09 => Some(Self::Direct),
            0x0A => Some(Self::GodLike),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Wave => "wave",
            Mode::Steady => "steady",
            Mode::Flame => "flame",
            Mode::Breathing => "breathing",
            Mode::ColorRing => "colorring",
            Mode::Lightning => "lightning",
            Mode::Recreation => "recreation",
            Mode::Meteor => "meteor",
            Mode::Direct => "direct",
            Mode::GodLike => "godlike",
        }
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZoneState {
    pub zone: Zone,
    pub mode_raw: u8,
    pub color1: Rgb,
    pub color2: Rgb,
    pub color3: Rgb,
    pub color_count: u8,
    pub merge: bool,
    pub inward: bool,
    pub user_color: bool,
    pub brightness_pct: u8,
    pub speed: u8,
    pub leds: u8,
}

impl ZoneState {
    pub fn mode(&self) -> Option<Mode> {
        Mode::from_byte(self.mode_raw)
    }

    pub fn from_slice(zone: Zone, chunk: &[u8]) -> Self {
        let flags = chunk[14];
        Self {
            zone,
            mode_raw: chunk[0],
            color1: Rgb::new(chunk[1], chunk[2], chunk[3]),
            color2: Rgb::new(chunk[4], chunk[5], chunk[6]),
            color3: Rgb::new(chunk[7], chunk[8], chunk[9]),
            color_count: chunk[13] & 0x03,
            merge: ((flags >> 7) & 1) == 1,
            inward: ((flags >> 6) & 1) == 1,
            user_color: ((flags >> 5) & 1) == 1,
            brightness_pct: ((flags >> 2) & 0x07) * 20,
            speed: flags & 0x03,
            leds: chunk[15],
        }
    }

    pub fn encode_flags(&self) -> u8 {
        let bright_step = ((self.brightness_pct as f32 / 20.0).round() as u8).min(5);
        let spd = self.speed.min(2);
        ((self.merge as u8) << 7)
            | ((self.inward as u8) << 6)
            | ((self.user_color as u8) << 5)
            | ((bright_step & 0x07) << 2)
            | (spd & 0x03)
    }

    pub fn write_to_slice(&self, chunk: &mut [u8]) {
        chunk[0] = self.mode_raw;
        chunk[1] = self.color1.r;
        chunk[2] = self.color1.g;
        chunk[3] = self.color1.b;
        chunk[4] = self.color2.r;
        chunk[5] = self.color2.g;
        chunk[6] = self.color2.b;
        chunk[7] = self.color3.r;
        chunk[8] = self.color3.g;
        chunk[9] = self.color3.b;
        chunk[10] = 0xFF;
        chunk[11] = 0xFF;
        chunk[12] = 0xFF;
        chunk[13] = self.color_count & 0x03;
        chunk[14] = self.encode_flags();
        if self.zone.is_argb_header() {
            chunk[15] = self.leds.clamp(1, MAX_LEDS_PER_HEADER);
        }
    }
}

pub struct MysticLightController {
    dev: HidDevice,
}

impl MysticLightController {
    pub fn open_vid_pid(vid: u16, pid: u16) -> io::Result<Self> {
        let dev = HidDevice::open(vid, pid)?;
        Ok(Self { dev })
    }

    pub fn device(&self) -> &HidDevice {
        &self.dev
    }

    /// Queries the BIOS EZ-LED toggle state (`[0x01, 0xBA, 0xCC...]`).
    pub fn is_ez_led_enabled(&self) -> io::Result<bool> {
        let mut packet = [0xCCu8; 64];
        packet[0] = 0x01;
        packet[1] = 0xBA;
        self.dev.write_report(&packet)?;
        let resp = self.dev.read_report()?;
        Ok(resp.get(6).copied() == Some(1))
    }

    /// Read full 761-byte Report `0x50` hardware configuration.
    pub fn read_raw_config(&self) -> io::Result<Vec<u8>> {
        self.dev.get_feature(REPORT_CONFIG_ID)
    }

    /// Write full 761-byte Report `0x50` hardware configuration.
    pub fn write_raw_config(&self, cfg: &mut [u8]) -> io::Result<()> {
        cfg[0] = REPORT_CONFIG_ID;
        self.dev.set_feature(cfg)
    }

    pub fn read_zones(&self) -> io::Result<Vec<ZoneState>> {
        let cfg = self.read_raw_config()?;
        Ok(Zone::ALL
            .iter()
            .map(|&z| ZoneState::from_slice(z, &cfg[z.offset()..z.offset() + ZONE_STRIDE]))
            .collect())
    }

    /// Read-modify-write selected zones in Report `0x50`.
    pub fn update_zones<F>(&self, zones: &[Zone], mut mutate: F) -> io::Result<Vec<ZoneState>>
    where
        F: FnMut(&mut ZoneState),
    {
        let mut cfg = self.read_raw_config()?;
        for &z in zones {
            let off = z.offset();
            let mut state = ZoneState::from_slice(z, &cfg[off..off + ZONE_STRIDE]);
            mutate(&mut state);
            state.write_to_slice(&mut cfg[off..off + ZONE_STRIDE]);
        }
        self.write_raw_config(&mut cfg)?;

        let verify = self.read_raw_config()?;
        Ok(zones
            .iter()
            .map(|&z| ZoneState::from_slice(z, &verify[z.offset()..z.offset() + ZONE_STRIDE]))
            .collect())
    }

    /// Switch ARGB1..3, JAF, and JRGB1 into Direct/Advanced per-LED mode (`0x09`).
    pub fn enable_direct_mode(&self, leds: u8) -> io::Result<()> {
        let leds = leds.clamp(1, MAX_LEDS_PER_HEADER);
        let mut cfg = self.read_raw_config()?;

        for &z in &Zone::ARGB_HEADERS {
            let off = z.offset();
            cfg[off..off + ZONE_STRIDE].copy_from_slice(&[
                0x09, 0xFF, 0x00, 0x00, 0x00, 0xFF, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x03,
                0x15, leds,
            ]);
        }

        let jrgb_off = Zone::Jrgb1.offset();
        cfg[jrgb_off..jrgb_off + ZONE_STRIDE].copy_from_slice(&[
            0x09, 0xFF, 0x00, 0x00, 0x00, 0xFF, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x03,
            0x95, 0x1E,
        ]);

        self.write_raw_config(&mut cfg)
    }

    /// Stream per-LED RGB data via Report `0x51`.
    /// `header_type`: `0x04` = JARGB1..3 (`idx` 0..2), `0x08` = JAF (`idx` 0), `0x06` = JRGB1/Onboard (`idx` 0).
    pub fn send_direct_header(
        &self,
        header_type: u8,
        header_index: u8,
        pixels: &[Rgb],
    ) -> io::Result<()> {
        let count = pixels.len().min(MAX_LEDS_PER_HEADER as usize);
        let mut pkt = Vec::with_capacity(7 + count * 3);
        pkt.extend_from_slice(&[
            REPORT_DIRECT_ID,
            0x09,
            header_type,
            header_index,
            0x00,
            0x00,
            count as u8,
        ]);
        for px in &pixels[..count] {
            pkt.push(px.r);
            pkt.push(px.g);
            pkt.push(px.b);
        }
        self.dev.set_feature(&pkt)
    }

    /// Stream an LED frame to a specific `ZoneTarget`.
    /// Inserts a 2ms breather between headers so the MSI MCU's USB EP0 never stalls.
    pub fn send_direct_target(&self, target: ZoneTarget, pixels: &[Rgb]) -> io::Result<()> {
        const INTER_HEADER_GAP: Duration = Duration::from_millis(2);
        match target {
            ZoneTarget::Argb => {
                for idx in 0..3u8 {
                    if idx > 0 {
                        thread::sleep(INTER_HEADER_GAP);
                    }
                    self.send_direct_header(0x04, idx, pixels)?;
                }
                thread::sleep(INTER_HEADER_GAP);
                self.send_direct_header(0x08, 0x00, pixels)
            }
            ZoneTarget::All | ZoneTarget::SelectAll => {
                self.send_direct_target(ZoneTarget::Argb, pixels)?;
                if let Some(&first) = pixels.first() {
                    thread::sleep(INTER_HEADER_GAP);
                    self.send_direct_header(0x06, 0x00, &[first])?;
                }
                Ok(())
            }
            ZoneTarget::Jargb1 => self.send_direct_header(0x04, 0x00, pixels),
            ZoneTarget::Jargb2 => self.send_direct_header(0x04, 0x01, pixels),
            ZoneTarget::Jargb3 => self.send_direct_header(0x04, 0x02, pixels),
            ZoneTarget::Jaf => self.send_direct_header(0x08, 0x00, pixels),
            ZoneTarget::Jrgb1 => {
                if let Some(&first) = pixels.first() {
                    self.send_direct_header(0x06, 0x00, &[first])?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zone_state_roundtrip() {
        let raw: [u8; 16] = [
            0x02, 0x00, 0xFF, 0xFF, 0x10, 0x20, 0x30, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00,
            0x35, 0x78,
        ];
        let st = ZoneState::from_slice(Zone::Jargb1, &raw);
        assert_eq!(st.mode(), Some(Mode::Steady));
        assert_eq!(st.color1, Rgb::CYAN);
        assert_eq!(st.color2, Rgb::new(0x10, 0x20, 0x30));
        assert!(!st.merge);
        assert!(!st.inward);
        assert!(st.user_color);
        assert_eq!(st.brightness_pct, 100);
        assert_eq!(st.speed, 1);
        assert_eq!(st.leds, 120);

        let mut out = [0u8; 16];
        st.write_to_slice(&mut out);
        assert_eq!(out, raw);
    }
}
