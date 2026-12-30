use crate::display::{Clock, Face};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Base,
    Bt,
    Netlost,
    Ap,
    Muted,
    Music,
    Wake,
    Asr,
    Think,
    Search,
    Speak,
    Error,
}

impl Mode {
    pub const ALL: [Self; 12] = [
        Self::Base,
        Self::Bt,
        Self::Netlost,
        Self::Ap,
        Self::Muted,
        Self::Music,
        Self::Wake,
        Self::Asr,
        Self::Think,
        Self::Search,
        Self::Speak,
        Self::Error,
    ];
    pub fn name(self) -> &'static str {
        use Mode::*;
        match self {
            Base => "base",
            Bt => "bt_mode",
            Netlost => "netlost",
            Ap => "apmode",
            Muted => "muted",
            Music => "music",
            Wake => "wake",
            Asr => "asr",
            Think => "think",
            Search => "search",
            Speak => "speak",
            Error => "error",
        }
    }
    fn lease(self) -> Option<u64> {
        use Mode::*;
        match self {
            Wake | Asr | Think | Search => Some(60000),
            Speak => Some(180000),
            Error => Some(15000),
            _ => None,
        }
    }
    pub fn spectrum(self) -> bool {
        matches!(self, Self::Speak | Self::Music)
    }
    pub fn face(self) -> Option<Face> {
        use Mode::*;
        match self {
            Wake => Some(Face::Eyes),
            Asr | Search => Some(Face::Calm),
            Think => Some(Face::Wink),
            Speak => Some(Face::Speech),
            Error => Some(Face::Flat),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Overlay {
    Date(u8, u8),
    Volume(u8),
    Pin(u16),
    Face(Face),
}
impl Overlay {
    fn name(self) -> &'static str {
        match self {
            Self::Date(..) => "date",
            Self::Volume(_) => "volume",
            Self::Pin(_) => "pin",
            Self::Face(_) => "face",
        }
    }
}

pub struct Ui {
    pub mode: Mode,
    pub persistent: Mode,
    until: Option<u64>,
    pub overlay: Option<Overlay>,
    overlay_until: Option<u64>,
    pub timer: u32,
    timer_until: u64,
    display: u8,
    ring: u8,
    global: u8,
    manual: u8,
    auto: bool,
    lux: Option<f64>,
    next_sensor: u64,
    pub dither: bool,
    pub phase: u64,
    pub next_frame: u64,
}
impl Default for Ui {
    fn default() -> Self {
        Self {
            mode: Mode::Base,
            persistent: Mode::Base,
            until: None,
            overlay: None,
            overlay_until: None,
            timer: 0,
            timer_until: 0,
            display: 80,
            ring: 30,
            global: 100,
            manual: 100,
            auto: false,
            lux: None,
            next_sensor: 0,
            dither: false,
            phase: 0,
            next_frame: 0,
        }
    }
}

fn percent(s: &str) -> Option<u8> {
    s.parse().ok().filter(|v| *v <= 100)
}
fn toggle(s: &str) -> Option<bool> {
    match s {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}
fn ttl(s: &[&str], default: u64) -> Option<u64> {
    match s {
        [] => Some(default),
        [v] => v.parse().ok().filter(|v| *v > 0),
        _ => None,
    }
}

impl Ui {
    fn change(&mut self, mode: Mode, lease: u64, now: u64) {
        self.mode = mode;
        if mode.lease().is_none() {
            self.persistent = mode;
        }
        self.until = (mode.lease().is_some() && lease > 0).then(|| now.saturating_add(lease));
        self.phase = 0;
        self.next_frame = 0;
    }
    pub fn expire(&mut self, now: u64) {
        if self.until.is_some_and(|t| now >= t) {
            self.change(self.persistent, 0, now);
        }
        if self.overlay_until.is_some_and(|t| now >= t) {
            self.overlay = None;
            self.overlay_until = None;
        }
        if now >= self.timer_until {
            self.timer = 0;
        }
    }
    // Invalid datagrams leave the current state intact.
    pub fn apply(&mut self, cmd: &str, now: u64, clock: Clock) -> Option<()> {
        let args: Vec<_> = cmd.split_whitespace().collect();
        let (overlay, duration) = match args.as_slice() {
            [kind @ ("mode" | "sync"), name, rest @ ..] => {
                let mode = Mode::ALL.into_iter().find(|m| m.name() == *name)?;
                let lease = match rest {
                    [] => mode.lease().unwrap_or(0),
                    [s] => s.parse().ok()?,
                    _ => return None,
                };
                if *kind != "sync" || self.mode != mode {
                    self.change(mode, lease, now);
                }
                return Some(());
            }
            ["timer", n] => {
                self.timer = n.parse().ok().filter(|n| *n <= 86400)?;
                self.timer_until = now + 3000;
                return Some(());
            }
            ["bright", d, r] => {
                (self.display, self.ring) = (percent(d)?, percent(r)?);
                return Some(());
            }
            ["global", n] => {
                self.manual = percent(n)?;
                if !self.auto {
                    self.global = self.manual;
                }
                return Some(());
            }
            ["auto", s] => {
                let on = toggle(s)?;
                if self.auto != on {
                    self.auto = on;
                    self.lux = None;
                    self.next_sensor = 0;
                    if !on {
                        self.global = self.manual;
                    }
                }
                return Some(());
            }
            ["dither", s] => {
                self.dither = toggle(s)?;
                return Some(());
            }
            ["overlay", "date", rest @ ..] => {
                (Overlay::Date(clock.day, clock.month), ttl(rest, 20000)?)
            }
            ["overlay", "pin-clear"] => {
                if matches!(self.overlay, Some(Overlay::Pin(_))) {
                    self.overlay = None;
                    self.overlay_until = None;
                }
                return Some(());
            }
            ["overlay", "pin", n] => (Overlay::Pin(n.parse().ok().filter(|n| *n < 10000)?), 30000),
            ["overlay", "volume", n, rest @ ..] => (Overlay::Volume(percent(n)?), ttl(rest, 5000)?),
            ["face", name, rest @ ..] => (Overlay::Face(Face::parse(name)?), ttl(rest, 5000)?),
            _ => return None,
        };
        self.overlay = Some(overlay);
        self.overlay_until = Some(now.saturating_add(duration));
        Some(())
    }
    pub fn sample(&mut self, now: u64, read: impl FnOnce() -> Option<f64>) {
        if !self.auto || now < self.next_sensor {
            return;
        }
        self.next_sensor = now + 1000;
        let Some(raw) = read().filter(|x| x.is_finite() && *x <= 5000.) else {
            return;
        };
        let value = raw.max(0.);
        let lux = self.lux.map_or(value, |old| (3. * old + value) / 4.);
        let points = [
            (0., 0.),
            (2., 0.12),
            (10., 0.30),
            (50., 0.50),
            (200., 0.68),
            (800., 0.85),
            (3000., 1.),
        ];
        let mut target = 100;
        for pair in points.windows(2) {
            let (x, a) = pair[0];
            let (y, b) = pair[1];
            if lux <= y {
                target = (20.5 + 80. * (a + (lux - x) / (y - x) * (b - a))) as u8;
                break;
            }
        }
        if self.lux.is_none() || self.global.abs_diff(target) >= 4 {
            self.global = target;
        }
        self.lux = Some(lux);
    }
    fn effective(&self, base: u8) -> u8 {
        (base as u16 * self.global as u16 / 100) as u8
    }
    pub fn level(&self) -> u8 {
        (153 * self.effective(self.display) as u16 / 100) as u8
    }
    pub fn ring_level(&self) -> u8 {
        self.effective(self.ring)
    }
    pub fn status(&self) -> String {
        let flag = |v| if v { "on" } else { "off" };
        let when = |v: Option<u64>| v.map_or_else(|| "None".into(), |t| t.to_string());
        format!(
            "status mode={} persistent={} overlay={} overlay_until={} mode_until={} bright={}/{}/{} effective={}/{} auto={} phase={} dither={} lux={}",
            self.mode.name(),
            self.persistent.name(),
            self.overlay.map_or("none", Overlay::name),
            when(self.overlay_until),
            when(self.until),
            self.display,
            self.ring,
            self.global,
            self.effective(self.display),
            self.ring_level(),
            flag(self.auto),
            self.phase,
            flag(self.dither),
            self.lux.map_or_else(|| "None".into(), |v| v.to_string())
        )
    }
}
