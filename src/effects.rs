use crate::color::Rgb;
use crate::config::Animation;

/// Build a smooth linear RGB gradient across `count` LEDs from one or more color stops.
pub fn build_gradient(stops: &[Rgb], count: usize) -> Vec<Rgb> {
    if stops.is_empty() || count == 0 {
        return vec![Rgb::BLACK; count];
    }
    if stops.len() == 1 || count == 1 {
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

/// Resolve the default color palette for an animation when the user omitted explicit colors.
pub fn resolve_palette(effect: Animation, colors: &[Rgb]) -> Vec<Rgb> {
    if !colors.is_empty() {
        return colors.to_vec();
    }
    match effect {
        Animation::Rainbow => vec![],
        Animation::Wave => vec![Rgb::CYAN, Rgb::new(140, 0, 255)],
        Animation::Pulse => vec![Rgb::CYAN],
        Animation::Chase => vec![Rgb::CYAN, Rgb::new(10, 0, 30)],
    }
}

/// Render a single animation frame into `frame` at phase `t` and normalized brightness `0.0..=1.0`.
pub fn render_animation_frame(
    effect: Animation,
    palette: &[Rgb],
    t: f32,
    bright: f32,
    frame: &mut [Rgb],
) {
    let n = frame.len();
    if n == 0 {
        return;
    }
    let bright = bright.clamp(0.0, 1.0);

    match effect {
        Animation::Rainbow => {
            for (i, px) in frame.iter_mut().enumerate() {
                let hue = (i as f32 / n as f32) * 360.0 - t * 90.0;
                *px = Rgb::from_hsv(hue, 1.0, bright);
            }
        }
        Animation::Wave => {
            let c1 = palette.first().copied().unwrap_or(Rgb::CYAN);
            let c2 = palette.get(1).copied().unwrap_or(Rgb::BLACK);
            for (i, px) in frame.iter_mut().enumerate() {
                let phase = (i as f32 / n as f32) * std::f32::consts::TAU - t * 3.0;
                let mix = 0.5 + 0.5 * phase.sin();
                *px = c1.lerp(c2, mix).scale(bright);
            }
        }
        Animation::Pulse => {
            let wave = 0.1 + 0.9 * (0.5 + 0.5 * (t * 2.2).sin());
            let idx = if palette.is_empty() {
                0
            } else {
                ((t * 0.35) as usize) % palette.len()
            };
            let color = palette
                .get(idx)
                .copied()
                .unwrap_or(Rgb::CYAN)
                .scale(wave * bright);
            frame.fill(color);
        }
        Animation::Chase => {
            let head = (t * 25.0).rem_euclid(n as f32);
            let fg = palette.first().copied().unwrap_or(Rgb::CYAN);
            let bg = palette.get(1).copied().unwrap_or(Rgb::BLACK);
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradient_endpoints_match_stops() {
        let g = build_gradient(&[Rgb::RED, Rgb::BLUE], 5);
        assert_eq!(g.len(), 5);
        assert_eq!(g[0], Rgb::RED);
        assert_eq!(g[4], Rgb::BLUE);
        assert_eq!(g[2], Rgb::new(128, 0, 128));
    }

    #[test]
    fn render_rainbow_respects_zero_brightness() {
        let mut frame = vec![Rgb::WHITE; 10];
        render_animation_frame(Animation::Rainbow, &[], 1.0, 0.0, &mut frame);
        assert!(frame.iter().all(|&c| c == Rgb::BLACK));
    }
}
