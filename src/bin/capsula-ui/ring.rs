//! Twelve RGB pixels. The driver expects GRB in reverse order starting at pixel zero.
use crate::state::Mode;
type Color = [u8; 3];
type Colors = [Color; 12];
const BLACK: Color = [0; 3];
const MUSIC: [Color; 6] = [
    [0, 40, 255],
    [0, 90, 255],
    [0, 150, 255],
    [0, 210, 255],
    [0, 255, 190],
    [180, 255, 230],
];
const VOICE: [Color; 6] = [
    [0, 255, 140],
    [0, 255, 180],
    [0, 255, 220],
    [120, 255, 230],
    [200, 255, 245],
    [255, 255, 255],
];

fn scale(c: Color, value: u8) -> Color {
    c.map(|v| (v as u16 * value as u16 / 255) as u8)
}
fn mix(a: Color, b: Color, v: u8) -> Color {
    std::array::from_fn(|i| ((a[i] as u16 * (255 - v) as u16 + b[i] as u16 * v as u16) / 255) as u8)
}
fn falloff(x: f64) -> u8 {
    let f = (1.0 - x * x).max(0.0);
    (f * f * 255.0 + 0.5) as u8
}
fn comet(i: f64, head: f64, tail: f64, bright: Color, dim: Color) -> Color {
    let delta = (head - i).rem_euclid(12.);
    let v = falloff(if delta > 6. {
        12. - delta
    } else {
        delta / tail
    });
    scale(mix(dim, bright, v), v)
}
fn triangle(pos: f64) -> f64 {
    255. - (pos % 510. - 255.).abs()
}

// The music palette has full value. Above half amplitude rotate the hue toward red.
fn heat(c: Color, v: u8) -> Color {
    if v <= 127 {
        return scale(c, (v as u16 * 255 / 127) as u8);
    }
    let t = ((v - 128) as u16 * 255 / 127) as f64 / 255.;
    let [r, g, b] = c.map(|x| x as f64 / 255.);
    let sat = 1. - r.min(g).min(b);
    let h = if g == 1. {
        2. + (b - r) / sat
    } else {
        4. + (r - g) / sat
    };
    let h = if h <= 3. {
        h * (1. - t)
    } else {
        (h + (6. - h) * t) % 6.
    };
    let chroma = sat + (1. - sat) * t;
    let x = chroma * (1. - (h % 2. - 1.).abs());
    let rgb = match h as u8 {
        0 => [chroma, x, 0.],
        1 => [x, chroma, 0.],
        2 => [0., chroma, x],
        3 => [0., x, chroma],
        4 => [x, 0., chroma],
        _ => [chroma, 0., x],
    };
    rgb.map(|n| ((n + (1. - chroma)) * 255. + 0.5) as u8)
}

pub fn colors(mode: Mode, phase: u64, bands: Option<[u8; 6]>) -> Colors {
    use Mode::*;
    let p = phase as f64;
    let wave = |period: f64, base: f64| {
        (255. - ((p * (512. * 40. / period)) % 512. - 255.).abs()).max(base) as u8
    };
    if let Some(bands) = bands.filter(|_| mode.spectrum()) {
        let mut out = [BLACK; 12];
        for (i, v) in bands.into_iter().enumerate() {
            out[i] = if mode == Music {
                heat(MUSIC[i], v)
            } else {
                scale(VOICE[i], v)
            };
            out[11 - i] = out[i];
        }
        return out;
    }
    std::array::from_fn(|index| {
        let i = index as f64;
        match mode {
            Base => {
                let d = (i * 255. / 12. - (p * (255. * 40. / 7650.)) % 255.).rem_euclid(255.);
                let v = falloff(d.min(255. - d) / 100.);
                scale(
                    mix([0, 170, 55], [40, 255, 150], v),
                    25 + (230 * v as u16 / 255) as u8,
                )
            }
            Bt => comet(
                i,
                (p * (480. / 1200.)) % 12.,
                4.,
                [0, 80, 255],
                [0, 160, 255],
            ),
            Think => {
                let h = (p * (480. / 720.)) % 12.;
                let a = comet(i, h, 3., [130, 0, 255], [220, 0, 200]);
                let b = comet(
                    i,
                    (6. - h).rem_euclid(12.),
                    3.,
                    [220, 0, 200],
                    [220, 0, 200],
                );
                std::array::from_fn(|k| a[k].max(b[k]))
            }
            Ap | Search => {
                let (gap, period, a, b) = if mode == Ap {
                    (3., 240., [220, 230, 255], [0, 100, 255])
                } else {
                    (2., 850., [0, 230, 255], [0, 120, 255])
                };
                let pos = i + (p * (gap * 40. / period)) % gap;
                let d = pos % gap;
                scale(
                    if (pos / gap) as usize % 2 == 0 { a } else { b },
                    falloff(d.min(gap - d) / (gap / 2.)),
                )
            }
            Netlost => match phase % 48 {
                0..=3 | 6..=9 => [255, 120, 0],
                24..=27 | 30..=33 => [255, 30, 0],
                _ => BLACK,
            },
            Wake => match phase % 44 {
                0 | 2 | 4 => [180, 240, 255],
                22 | 24 | 26 => [0, 180, 255],
                _ => BLACK,
            },
            Asr => {
                let v = triangle(p * 10.);
                match index {
                    0..=2 => scale([0, 200, 255], v as u8),
                    6..=8 => scale([0, 100, 255], (255. - v) as u8),
                    _ => BLACK,
                }
            }
            Speak => {
                let v = triangle(p * (510. * 40. / 2240.) + i * 255. / 12.) as u8;
                scale(mix([0, 160, 80], [0, 255, 140], v), v)
            }
            Music => scale([0, 150, 255], wave(4200., 18.)),
            Muted if index % 3 == 0 => scale([255, 60, 0], wave(6000., 50.)),
            Muted => BLACK,
            Error => scale([255, 0, 0], wave(6000., 10.)),
        }
    })
}

pub fn frame(colors: Colors, percent: u8, mut residual: Option<&mut [u16; 36]>) -> [u8; 36] {
    let mut out = [0; 36];
    let brightness = 255 * percent as u16 / 100;
    for (i, [r, g, b]) in colors.into_iter().enumerate() {
        for (offset, v) in [g, r, b].into_iter().enumerate() {
            let idx = (12 - i) % 12 * 3 + offset;
            let mut raw = v as u16 * brightness;
            if let Some(acc) = residual.as_deref_mut() {
                raw += acc[idx];
                acc[idx] = raw % 255;
            }
            out[idx] = (raw / 255) as u8;
        }
    }
    out
}
