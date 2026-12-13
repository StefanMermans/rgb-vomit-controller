use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Self = Self::new(0, 0, 0);
    pub const WHITE: Self = Self::new(255, 255, 255);
    pub const RED: Self = Self::new(255, 0, 0);
    pub const GREEN: Self = Self::new(0, 255, 0);
    pub const BLUE: Self = Self::new(0, 0, 255);
    pub const CYAN: Self = Self::new(0, 255, 255);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| -> u8 {
            (a as f32 + (b as f32 - a as f32) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Self {
            r: mix(self.r, other.r),
            g: mix(self.g, other.g),
            b: mix(self.b, other.b),
        }
    }

    pub fn scale(self, factor: f32) -> Self {
        let f = factor.clamp(0.0, 1.0);
        Self {
            r: ((self.r as f32) * f).round().clamp(0.0, 255.0) as u8,
            g: ((self.g as f32) * f).round().clamp(0.0, 255.0) as u8,
            b: ((self.b as f32) * f).round().clamp(0.0, 255.0) as u8,
        }
    }

    /// Convert HSV (h in 0..360, s in 0..1, v in 0..1) to RGB.
    pub fn from_hsv(h: f32, s: f32, v: f32) -> Self {
        let h = h.rem_euclid(360.0);
        let s = s.clamp(0.0, 1.0);
        let v = v.clamp(0.0, 1.0);

        let c = v * s;
        let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
        let m = v - c;

        let (r1, g1, b1) = match h as u32 {
            0..=59 => (c, x, 0.0),
            60..=119 => (x, c, 0.0),
            120..=179 => (0.0, c, x),
            180..=239 => (0.0, x, c),
            240..=299 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };

        Self {
            r: ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
            g: ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
            b: ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        }
    }

    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// ANSI 24-bit color swatch block for terminal display.
    pub fn ansi_swatch(self) -> String {
        format!("\x1b[48;2;{};{};{}m  \x1b[0m", self.r, self.g, self.b)
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

impl Serialize for Rgb {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse::<Rgb>().map_err(de::Error::custom)
    }
}

impl FromStr for Rgb {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let s = raw.trim().to_ascii_lowercase();
        let named = match s.as_str() {
            "black" | "off" => Some(Self::BLACK),
            "white" => Some(Self::WHITE),
            "red" => Some(Self::RED),
            "green" => Some(Self::GREEN),
            "blue" => Some(Self::BLUE),
            "cyan" | "aqua" => Some(Self::CYAN),
            "magenta" | "fuchsia" => Some(Self::new(255, 0, 255)),
            "pink" => Some(Self::new(255, 40, 140)),
            "purple" | "violet" => Some(Self::new(140, 0, 255)),
            "yellow" => Some(Self::new(255, 220, 0)),
            "orange" => Some(Self::new(255, 90, 0)),
            "warmwhite" | "warm" => Some(Self::new(255, 190, 110)),
            "ice" => Some(Self::new(120, 220, 255)),
            "mint" => Some(Self::new(60, 255, 170)),
            _ => None,
        };
        if let Some(c) = named {
            return Ok(c);
        }

        if s.contains(',') {
            let parts: Vec<&str> = s.split(',').collect();
            if parts.len() == 3 {
                let r = parts[0].trim().parse::<u8>().map_err(|_| invalid_msg(raw))?;
                let g = parts[1].trim().parse::<u8>().map_err(|_| invalid_msg(raw))?;
                let b = parts[2].trim().parse::<u8>().map_err(|_| invalid_msg(raw))?;
                return Ok(Self::new(r, g, b));
            }
            return Err(invalid_msg(raw));
        }

        let hex = s.strip_prefix('#').unwrap_or(&s);
        let expanded = if hex.len() == 3 {
            hex.chars().flat_map(|c| [c, c]).collect::<String>()
        } else {
            hex.to_string()
        };

        if expanded.len() == 6 {
            let r = u8::from_str_radix(&expanded[0..2], 16).map_err(|_| invalid_msg(raw))?;
            let g = u8::from_str_radix(&expanded[2..4], 16).map_err(|_| invalid_msg(raw))?;
            let b = u8::from_str_radix(&expanded[4..6], 16).map_err(|_| invalid_msg(raw))?;
            return Ok(Self::new(r, g, b));
        }

        Err(invalid_msg(raw))
    }
}

fn invalid_msg(raw: &str) -> String {
    format!(
        "invalid color '{raw}'. Expected a color name (red, cyan, purple, ...), #RRGGBB, #RGB, or R,G,B"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_colors() {
        assert_eq!("cyan".parse::<Rgb>().unwrap(), Rgb::CYAN);
        assert_eq!("#ff0066".parse::<Rgb>().unwrap(), Rgb::new(255, 0, 102));
        assert_eq!("#0f8".parse::<Rgb>().unwrap(), Rgb::new(0, 255, 136));
        assert_eq!("10, 20, 30".parse::<Rgb>().unwrap(), Rgb::new(10, 20, 30));
        assert!("notacolor".parse::<Rgb>().is_err());
    }

    #[test]
    fn lerp_midpoint() {
        let mid = Rgb::new(0, 100, 200).lerp(Rgb::new(100, 200, 0), 0.5);
        assert_eq!(mid, Rgb::new(50, 150, 100));
    }
}
