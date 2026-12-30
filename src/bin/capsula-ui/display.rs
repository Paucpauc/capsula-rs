use crate::state::{Overlay, Ui};

#[derive(Clone, Copy, Default)]
pub struct Clock {
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

pub type Frame = [u8; 30];
const MAP: [[usize; 7]; 4] = [
    [1, 28, 21, 17, 22, 29, 24],
    [26, 25, 19, 18, 23, 27, 20],
    [0, 2, 7, 5, 6, 4, 3],
    [10, 12, 11, 14, 13, 8, 9],
];
const FONT: [u8; 10] = [0x3f, 0x06, 0x5b, 0x4f, 0x66, 0x6d, 0x7d, 0x07, 0x7f, 0x6f];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Face {
    Flat,
    Wink,
    Eyes,
    Calm,
    Round,
    Wide,
    Narrow,
    Smile,
    Big,
    Speech,
}
impl Face {
    pub fn parse(name: &str) -> Option<Self> {
        use Face::*;
        Some(match name {
            "flat" | "sleep" | "neutral" | "error" => Flat,
            "wink" | "think" => Wink,
            "eyes" | "happy" | "joy" => Eyes,
            "calm" => Calm,
            "round" => Round,
            "wide" | "surprise" => Wide,
            "narrow" | "sad" => Narrow,
            "smile" => Smile,
            "big" | "speak" => Big,
            "speech" => Speech,
            _ => return None,
        })
    }
    fn masks(self) -> [u8; 4] {
        use Face::*;
        let (left, right) = match self {
            Flat => (64, 64),
            Wink => (92, 64),
            Eyes => (63, 63),
            Calm => (92, 63),
            Round => (92, 92),
            Wide => (55, 55),
            Narrow => (51, 51),
            Smile => (28, 28),
            Big => (62, 62),
            Speech => (127, 127),
        };
        [left, 0, 0, right]
    }
}

fn digits(a: u8, b: u8) -> [u8; 4] {
    [a / 10, a % 10, b / 10, b % 10].map(|i| FONT[i as usize])
}
fn draw(masks: [u8; 4], level: u8, top: u8, bottom: u8) -> Frame {
    let mut data = [0; 30];
    for (digit, map) in masks.into_iter().zip(MAP) {
        for (bit, channel) in map.into_iter().enumerate() {
            if digit & (1 << bit) != 0 {
                data[channel] = level;
            }
        }
    }
    data[16] = top;
    data[15] = bottom;
    data
}

#[derive(Default)]
pub struct Display {
    previous: Frame,
    target: Frame,
    kind: Option<bool>,
    fade: u64,
    second: Option<u8>,
    pulse: u64,
}

impl Display {
    pub fn frame(&mut self, ui: &Ui, clock: Clock, now: u64) -> Frame {
        let level = ui.level();
        if let Some(view) = ui.overlay {
            self.kind = None;
            return match view {
                Overlay::Pin(n) => draw(
                    digits((n / 100) as u8, (n % 100) as u8),
                    level.max(25),
                    0,
                    0,
                ),
                Overlay::Date(d, m) => draw(digits(d, m), level, 0, level),
                Overlay::Face(f) => draw(f.masks(), level, 0, level),
                Overlay::Volume(v) => {
                    let mut masks = digits(v / 10, v % 10 * 10);
                    masks[3] = 0;
                    if v < 100 {
                        masks[0] = 0;
                    }
                    if v < 10 {
                        masks[1] = 0;
                    }
                    draw(masks, level, 0, 0)
                }
            };
        }
        let face = ui.mode.face();
        if face.is_none() && ui.timer != 0 {
            self.kind = None;
            let n = if ui.timer >= 3600 {
                ui.timer.div_ceil(60)
            } else {
                ui.timer
            };
            return draw(digits((n / 60) as u8, (n % 60) as u8), level, level, level);
        }
        let target = match face {
            Some(f) => draw(f.masks(), level, 0, level),
            None => draw(digits(clock.hour, clock.minute), level, level, level),
        };
        let kind = Some(face.is_some());
        if self.kind != kind {
            self.kind = kind;
            self.target = target;
            self.previous = target;
            self.fade = now;
            self.second = None;
        } else if self.target != target {
            self.previous = self.target;
            self.target = target;
            self.fade = now + 200;
            self.second = None;
        }
        if now < self.fade {
            let step = 5 - (self.fade - now).div_ceil(40) as u16;
            return std::array::from_fn(|i| {
                ((self.previous[i] as u16 * (5 - step) + target[i] as u16 * step) / 5) as u8
            });
        }
        let mut data = target;
        if face.is_none() {
            if self.second != Some(clock.second) {
                self.second = Some(clock.second);
                self.pulse = now;
            }
            let value = (level as u64 * (20 - ((now - self.pulse) / 50).min(20)) / 20) as u8;
            data[15] = value;
            data[16] = value;
        }
        data
    }
}
