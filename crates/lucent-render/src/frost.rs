//! Glass optics, ported from `frostPreset` / `brightDiffusion` in src/engine/ThemeEngine.ts (same numbers).

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frost {
    /// Dual-Kawase pyramid depth (each level doubles the blur radius).
    pub levels: u32,
    /// Kawase sample offset in half-texels.
    pub offset: f32,
    /// Sigma (in taps) of the separable Gaussian after the pyramid.
    pub gauss: f32,
    /// Veil opacity over the blurred desktop (the adaptive luminance adds to it).
    pub tint: f32,
    pub tint_rgb: [f32; 3],
    /// Inward UV displacement at the very rim, CSS px.
    pub refraction: f32,
    /// How much of the barely blurred desktop the curved rim shows, 0..1.
    pub clarity: f32,
    /// Specular rim / bevel / glint strength.
    pub rim: f32,
    /// Luminance-preserving saturation boost.
    pub vibrancy: f32,
    /// 1 = flat body in the solid surface colour.
    pub pure: f32,
    /// A card's smoke (`pure` between 0 and 1) thickens up to this over the light parts of what is behind; 0 = even.
    pub pure_light: f32,
}

struct Optics {
    tint_rgb: [f32; 3],
    frost: [f32; 2],
    rim: f32,
    refraction: f32,
    vibrancy: f32,
}

fn optics(theme: &str) -> Optics {
    match theme {
        "matte-glass" => Optics { tint_rgb: [14.0 / 255.0, 15.0 / 255.0, 20.0 / 255.0], frost: [0.45, 1.0], rim: 0.55, refraction: 0.6, vibrancy: 1.12 },
        _ => Optics { tint_rgb: [16.0 / 255.0, 18.0 / 255.0, 24.0 / 255.0], frost: [0.0, 1.0], rim: 1.0, refraction: 1.0, vibrancy: 1.38 },
    }
}

/// `level` 0 = ultra-clear, ~0.2 = default crystal glass, 1 = deep matte frost.
pub fn frost_preset(theme: &str, level: f32) -> Frost {
    let o = optics(theme);
    let l = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.2 };
    let t = o.frost[0] + (o.frost[1] - o.frost[0]) * l;
    let crisp = 0.4 + 0.6 * t.powi(4);
    let radius = 2.0 + (0.3 + 164.0 * t.powf(3.6)) * crisp;
    let levels = (radius / 3.0).log2().ceil().clamp(2.0, 6.0) as u32;
    Frost {
        levels,
        offset: radius / 2f32.powi(levels as i32),
        gauss: (1.0 + 5.5 * t.powf(2.5)) * crisp,
        tint: 0.008 + 0.06 * t + 0.447 * t.powi(3),
        tint_rgb: o.tint_rgb,
        refraction: (40.0 - 18.0 * t) * o.refraction,
        clarity: 0.9 * (1.0 - t).powf(1.5),
        rim: (1.15 - 0.5 * t) * o.rim,
        vibrancy: o.vibrancy,
        pure: 0.0,
        pure_light: 0.0,
    }
}

/// More diffusion over bright backdrops: `bright` 0..1 adds up to 5 source px of blur.
pub fn bright_diffusion(f: Frost, bright: f32) -> Frost {
    let b = bright.clamp(0.0, 1.0);
    if b == 0.0 {
        return f;
    }
    let radius = f.offset * 2f32.powi(f.levels as i32) + 5.0 * b;
    let levels = (radius / 3.0).log2().ceil().clamp(2.0, 6.0) as u32;
    Frost { levels, offset: radius / 2f32.powi(levels as i32), gauss: f.gauss + 0.6 * b, ..f }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn presets_match_the_typescript_engine() {
        // Reference values printed by ThemeEngine.ts (frostPreset / brightDiffusion evaluated in Node, 2026-12-05).
        let f = frost_preset("liquid-glass", 0.2);
        assert_eq!(f.levels, 2);
        assert!(close(f.offset, 0.580_144), "{f:?}");
        assert!(close(f.gauss, 0.440_409) && close(f.tint, 0.023_576) && close(f.refraction, 36.4) && close(f.clarity, 0.643_988), "{f:?}");
        let deep = frost_preset("liquid-glass", 1.0);
        assert_eq!(deep.levels, 6);
        assert!(close(deep.offset, 2.598_438) && close(deep.gauss, 6.5) && close(deep.rim, 0.65), "{deep:?}");
        let bright = bright_diffusion(f, 1.0);
        assert_eq!(bright.levels, 2);
        assert!(close(bright.offset, 1.830_144) && close(bright.gauss, 1.040_409), "{bright:?}");
        assert_eq!(bright_diffusion(f, 0.0), f);
    }
}
