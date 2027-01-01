//! Perceptual Oklab color engine with gamut-preserving chroma mapping,
//! spatial/chroma salience extraction, adaptive temporal damping, and a
//! critically damped second-order spring integrator.

use std::sync::OnceLock;

static SRGB_TO_LIN: OnceLock<[f32; 256]> = OnceLock::new();

fn srgb_lut() -> &'static [f32; 256] {
    SRGB_TO_LIN.get_or_init(|| {
        let mut lut = [0.0f32; 256];
        for (i, slot) in lut.iter_mut().enumerate() {
            let x = i as f32 / 255.0;
            *slot = if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            };
        }
        lut
    })
}

#[inline]
pub fn lin_to_srgb_u8(c: f32) -> u8 {
    let x = c.clamp(0.0, 1.0);
    let s = if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgb,
    Bgr,
    Rgbx,
    Bgrx,
}

impl PixelFormat {
    pub fn from_gst_name(name: &str) -> Option<Self> {
        match name {
            "RGB" => Some(Self::Rgb),
            "BGR" => Some(Self::Bgr),
            "RGBx" | "RGBA" => Some(Self::Rgbx),
            "BGRx" | "BGRA" => Some(Self::Bgrx),
            _ => None,
        }
    }

    pub fn bpp(self) -> usize {
        match self {
            Self::Rgb | Self::Bgr => 3,
            Self::Rgbx | Self::Bgrx => 4,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ColorParams {
    pub saturation: f32,
    pub center_weight: f32,
    pub black_floor: f32,
    pub hysteresis: f32,
}

impl Default for ColorParams {
    fn default() -> Self {
        Self {
            saturation: 1.38,
            center_weight: 0.9,
            black_floor: 0.115,
            hysteresis: 0.015,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Oklab {
    pub l: f32,
    pub a: f32,
    pub b: f32,
}

impl Oklab {
    /// Exact Björn Ottosson linear-sRGB -> Oklab transform.
    pub fn from_srgb(r: u8, g: u8, b: u8) -> Self {
        let lut = srgb_lut();
        let rl = lut[r as usize];
        let gl = lut[g as usize];
        let bl = lut[b as usize];

        let l_cone = 0.4122214708 * rl + 0.5363325363 * gl + 0.0514459929 * bl;
        let m_cone = 0.2119034982 * rl + 0.6806995551 * gl + 0.1073969566 * bl;
        let s_cone = 0.0883024619 * rl + 0.2817188376 * gl + 0.6299787005 * bl;

        let l_ = l_cone.max(0.0).cbrt();
        let m_ = m_cone.max(0.0).cbrt();
        let s_ = s_cone.max(0.0).cbrt();

        Self {
            l: 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
            a: 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
            b: 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
        }
    }

    #[inline]
    fn to_linear_rgb_unclamped(l: f32, a: f32, b: f32) -> (f32, f32, f32) {
        let l_ = l + 0.3963377774 * a + 0.2158037573 * b;
        let m_ = l - 0.1055613458 * a - 0.0638541728 * b;
        let s_ = l - 0.0894841775 * a - 1.2914855480 * b;

        let l_cone = l_ * l_ * l_;
        let m_cone = m_ * m_ * m_;
        let s_cone = s_ * s_ * s_;

        let rl = 4.0767416621 * l_cone - 3.3077115913 * m_cone + 0.2309699292 * s_cone;
        let gl = -1.2684380046 * l_cone + 2.6097574011 * m_cone - 0.3413193965 * s_cone;
        let bl = -0.0041960863 * l_cone - 0.7034186147 * m_cone + 1.7076147010 * s_cone;
        (rl, gl, bl)
    }

    #[inline]
    fn in_srgb_gamut(rl: f32, gl: f32, bl: f32) -> bool {
        (0.0..=1.0).contains(&rl) && (0.0..=1.0).contains(&gl) && (0.0..=1.0).contains(&bl)
    }

    /// Gamut-preserving Oklab -> sRGB conversion: reduces chroma along the constant
    /// hue & lightness ray instead of clipping RGB channels independently.
    pub fn to_srgb(self) -> (u8, u8, u8) {
        let l = self.l.clamp(0.0, 1.0);
        if l <= 0.0 {
            return (0, 0, 0);
        }
        if l >= 1.0 {
            return (255, 255, 255);
        }

        let (rl, gl, bl) = Self::to_linear_rgb_unclamped(l, self.a, self.b);
        if Self::in_srgb_gamut(rl, gl, bl) {
            return (lin_to_srgb_u8(rl), lin_to_srgb_u8(gl), lin_to_srgb_u8(bl));
        }

        let mut lo = 0.0f32;
        let mut hi = 1.0f32;
        for _ in 0..10 {
            let mid = 0.5 * (lo + hi);
            let (mr, mg, mb) = Self::to_linear_rgb_unclamped(l, self.a * mid, self.b * mid);
            if Self::in_srgb_gamut(mr, mg, mb) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let (fr, fg, fb) = Self::to_linear_rgb_unclamped(l, self.a * lo, self.b * lo);
        (lin_to_srgb_u8(fr), lin_to_srgb_u8(fg), lin_to_srgb_u8(fb))
    }

    #[inline]
    pub fn delta_e(self, other: Self) -> f32 {
        let dl = self.l - other.l;
        let da = self.a - other.a;
        let db = self.b - other.b;
        (dl * dl + da * da + db * db).sqrt()
    }
}

/// Spatial + chroma salience weighted Oklab extraction with black-floor fade.
/// Handles arbitrary row stride padding cleanly.
pub fn extract_dominant_oklab(
    raw: &[u8],
    width: usize,
    height: usize,
    stride_bytes: usize,
    format: PixelFormat,
    params: ColorParams,
) -> Oklab {
    let bpp = format.bpp();
    if width == 0
        || height == 0
        || stride_bytes < width * bpp
        || raw.len() < stride_bytes * (height - 1) + width * bpp
    {
        return Oklab::default();
    }

    let cx = (width as f32 - 1.0) * 0.5;
    let cy = (height as f32 - 1.0) * 0.5;
    let center_boost = params.center_weight.clamp(0.0, 3.0);
    let edge_base = 1.0 + center_boost;

    let mut sum_l = 0.0f32;
    let mut sum_a = 0.0f32;
    let mut sum_b = 0.0f32;
    let mut total_w = 0.0f32;

    for y in 0..height {
        let row_off = y * stride_bytes;
        let dy = ((y as f32 - cy) / cy.max(1.0)).abs();
        for x in 0..width {
            let idx = row_off + x * bpp;
            let (r, g, b) = match format {
                PixelFormat::Rgb | PixelFormat::Rgbx => (raw[idx], raw[idx + 1], raw[idx + 2]),
                PixelFormat::Bgr | PixelFormat::Bgrx => (raw[idx + 2], raw[idx + 1], raw[idx]),
            };
            let lab = Oklab::from_srgb(r, g, b);

            let dx = ((x as f32 - cx) / cx.max(1.0)).abs();
            let dist2 = (dx * dx + dy * dy) * 0.5;
            let spatial_w = edge_base - center_boost * dist2.clamp(0.0, 1.0);

            let chroma2 = lab.a * lab.a + lab.b * lab.b;
            let luma_w = if lab.l < 0.08 { 0.015 } else { lab.l.powf(0.75) };
            let w = spatial_w * luma_w * (chroma2 * 24.0 + 0.015);

            sum_l += lab.l * w;
            sum_a += lab.a * w;
            sum_b += lab.b * w;
            total_w += w;
        }
    }

    if total_w <= 1e-6 {
        return Oklab::default();
    }

    let weighted_l = sum_l / total_w;
    let floor = params.black_floor.clamp(0.0, 0.5);
    let ramp = 0.045f32;
    if weighted_l < floor {
        return Oklab::default();
    }
    let black_fade = if weighted_l < floor + ramp {
        (weighted_l - floor) / ramp
    } else {
        1.0
    };

    let sat = params.saturation.clamp(0.2, 2.5);
    let l = weighted_l * black_fade;
    let a = (sum_a / total_w) * sat * black_fade;
    let b = (sum_b / total_w) * sat * black_fade;

    Oklab {
        l: l.clamp(0.0, 1.0),
        a: a.clamp(-0.37, 0.37),
        b: b.clamp(-0.37, 0.37),
    }
}

/// 2-frame white-flash damper + adaptive temporal EMA filter.
#[derive(Debug, Default)]
pub struct TemporalColorFilter {
    last_raw: Option<Oklab>,
    ema: Option<Oklab>,
}

impl TemporalColorFilter {
    pub fn apply(&mut self, next: Oklab) -> Oklab {
        let deglitched = if let Some(prev) = self.last_raw {
            if next.l - prev.l > 0.45 && prev.delta_e(next) > 0.45 {
                Oklab {
                    l: prev.l * 0.5 + next.l * 0.5,
                    a: prev.a * 0.5 + next.a * 0.5,
                    b: prev.b * 0.5 + next.b * 0.5,
                }
            } else {
                next
            }
        } else {
            next
        };
        self.last_raw = Some(next);

        let out = if let Some(prev_ema) = self.ema {
            if prev_ema.delta_e(deglitched) >= 0.08 {
                deglitched
            } else {
                let alpha = 0.35f32;
                Oklab {
                    l: prev_ema.l + (deglitched.l - prev_ema.l) * alpha,
                    a: prev_ema.a + (deglitched.a - prev_ema.a) * alpha,
                    b: prev_ema.b + (deglitched.b - prev_ema.b) * alpha,
                }
            }
        } else {
            deglitched
        };
        self.ema = Some(out);
        out
    }
}

/// Critically damped second-order spring in Oklab space (zeta = 1.0, C2-smooth).
#[derive(Debug, Clone)]
pub struct OklabSpring {
    pub cur: Oklab,
    pub vel: Oklab,
}

impl OklabSpring {
    pub fn new(initial: Oklab) -> Self {
        Self {
            cur: initial,
            vel: Oklab::default(),
        }
    }

    /// Advances spring by `dt_secs` toward `target`. Returns `true` if still moving.
    pub fn step(&mut self, target: Oklab, dt_secs: f32) -> bool {
        let dt = dt_secs.clamp(0.002, 0.05);
        let dist = self.cur.delta_e(target);
        let speed = (self.vel.l * self.vel.l + self.vel.a * self.vel.a + self.vel.b * self.vel.b).sqrt();

        if dist < 0.0025 && speed < 0.004 {
            self.cur = target;
            self.vel = Oklab::default();
            return false;
        }

        let omega = (11.0 + dist * 46.0).clamp(11.0, 34.0);
        let two_omega = 2.0 * omega;
        let omega2 = omega * omega;

        let sub_dt = dt / 3.0;
        for _ in 0..3 {
            let acc_l = omega2 * (target.l - self.cur.l) - two_omega * self.vel.l;
            let acc_a = omega2 * (target.a - self.cur.a) - two_omega * self.vel.a;
            let acc_b = omega2 * (target.b - self.cur.b) - two_omega * self.vel.b;

            self.vel.l += acc_l * sub_dt;
            self.vel.a += acc_a * sub_dt;
            self.vel.b += acc_b * sub_dt;

            self.cur.l = (self.cur.l + self.vel.l * sub_dt).clamp(0.0, 1.0);
            self.cur.a = (self.cur.a + self.vel.a * sub_dt).clamp(-0.4, 0.4);
            self.cur.b = (self.cur.b + self.vel.b * sub_dt).clamp(-0.4, 0.4);
        }

        true
    }
}

pub fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some((r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklab_round_trip_exact_and_accurate() {
        for rgb in [
            (0, 0, 0),
            (255, 255, 255),
            (255, 40, 20),
            (20, 180, 255),
            (40, 220, 100),
            (220, 50, 210),
            (200, 200, 200),
        ] {
            let lab = Oklab::from_srgb(rgb.0, rgb.1, rgb.2);
            let back = lab.to_srgb();
            assert!((rgb.0 as i16 - back.0 as i16).abs() <= 1, "{:?} -> {:?}", rgb, back);
            assert!((rgb.1 as i16 - back.1 as i16).abs() <= 1, "{:?} -> {:?}", rgb, back);
            assert!((rgb.2 as i16 - back.2 as i16).abs() <= 1, "{:?} -> {:?}", rgb, back);
        }
    }

    #[test]
    fn gamut_mapping_preserves_hue_instead_of_channel_clipping() {
        // Pure vivid orange pushed heavily out of gamut in Oklab chroma
        let base = Oklab::from_srgb(255, 110, 0);
        let boosted = Oklab {
            l: base.l,
            a: base.a * 1.8,
            b: base.b * 1.8,
        };
        let (r, g, b) = boosted.to_srgb();
        assert!(r > g && g > b);
        let mapped_lab = Oklab::from_srgb(r, g, b);
        let hue_base = base.b.atan2(base.a);
        let hue_mapped = mapped_lab.b.atan2(mapped_lab.a);
        assert!((hue_base - hue_mapped).abs() < 0.08, "Hue shifted: {} vs {}", hue_base, hue_mapped);
    }

    #[test]
    fn black_floor_and_dark_theme_salience() {
        let params = ColorParams::default();
        let dark = vec![4u8; 32 * 18 * 3];
        assert_eq!(
            extract_dominant_oklab(&dark, 32, 18, 32 * 3, PixelFormat::Rgb, params).to_srgb(),
            (0, 0, 0)
        );

        let mut dark_ide = vec![5u8; 32 * 18 * 4];
        for y in 6..12 {
            for x in 10..24 {
                let i = (y * 32 + x) * 4;
                dark_ide[i] = 255;     // B
                dark_ide[i + 1] = 190; // G
                dark_ide[i + 2] = 0;   // R
                dark_ide[i + 3] = 255; // x
            }
        }
        let (r, g, b) = extract_dominant_oklab(&dark_ide, 32, 18, 32 * 4, PixelFormat::Bgrx, params).to_srgb();
        assert!(b > 140 && g > 110 && r < 40, "Expected vivid cyan, got ({},{},{})", r, g, b);
    }

    #[test]
    fn padded_row_stride_matches_tight_buffer() {
        let params = ColorParams::default();
        let w = 16usize;
        let h = 8usize;
        let bpp = 4usize;
        let tight_stride = w * bpp;
        let padded_stride = tight_stride + 16;

        let mut tight = vec![0u8; h * tight_stride];
        let mut padded = vec![0xAAu8; h * padded_stride];
        for y in 0..h {
            for x in 0..w {
                let val = ((x * 15) as u8, (y * 28) as u8, 200u8, 255u8);
                let ti = y * tight_stride + x * bpp;
                let pi = y * padded_stride + x * bpp;
                tight[ti..ti + 4].copy_from_slice(&[val.0, val.1, val.2, val.3]);
                padded[pi..pi + 4].copy_from_slice(&[val.0, val.1, val.2, val.3]);
            }
        }
        let a = extract_dominant_oklab(&tight, w, h, tight_stride, PixelFormat::Bgrx, params);
        let b = extract_dominant_oklab(&padded, w, h, padded_stride, PixelFormat::Bgrx, params);
        assert!(a.delta_e(b) < 1e-5);
    }

    #[test]
    fn spring_converges_without_overshoot_or_truncation() {
        let target = Oklab::from_srgb(255, 255, 255);
        let mut spring = OklabSpring::new(Oklab::from_srgb(0, 0, 0));
        let mut settled = false;
        for _ in 0..100 {
            if !spring.step(target, 1.0 / 30.0) {
                settled = true;
                break;
            }
            assert!(spring.cur.l <= target.l + 0.01);
        }
        assert!(settled);
        assert_eq!(spring.cur.to_srgb(), (255, 255, 255));
    }

    #[test]
    fn temporal_filter_damps_flash_and_passes_real_cuts() {
        let mut f = TemporalColorFilter::default();
        let dark = Oklab::from_srgb(10, 20, 40);
        let flash = Oklab::from_srgb(255, 255, 255);
        let _ = f.apply(dark);
        let damped = f.apply(flash);
        assert!(damped.l < 0.75, "White flash should be damped, got l={}", damped.l);

        // Sustained second white frame passes cleanly
        let sustained = f.apply(flash);
        assert!(sustained.l > 0.95);
    }
}
