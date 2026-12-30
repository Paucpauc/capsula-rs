use crate::profile::{self, Profile};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Word {
    pub text: String,
    pub start: f64,
    pub end: Option<f64>,
}
impl Word {
    fn fold(&self) -> String {
        let s = self
            .text
            .trim_matches(|c| " .,!?:;…«»“”„()[]—–\"".contains(c));
        if s.len() > 80 {
            return String::new();
        }
        profile::fold(s)
    }
    fn until(&self) -> f64 {
        self.end.unwrap_or(self.start)
    }
}

fn name(s: &str, p: &Profile) -> bool {
    if p.has("wake", s) {
        return true;
    }
    if !p.has("wake", "железяка") {
        return false;
    }
    let n = s.chars().count();
    if !(6..=10).contains(&n) {
        return false;
    }
    match s {
        "железяка" | "шелезяка" | "железя" | "шелезя" | "железка" | "шелезка" | "железяк"
        | "шелезяк" => return true,
        "железо" | "железа" | "железная" | "железный" => return false,
        _ => {}
    }
    if n == 6 {
        return matches!(
            s,
            "лезяка" | "лезяко" | "лизяка" | "желяза" | "желяка" | "шеляка"
        );
    }
    let limit = if n >= 8 && s.starts_with(['ж', 'ш', 'щ']) {
        2
    } else {
        1
    };
    let mut row = [0, 1, 2, 3, 4, 5, 6, 7, 8];
    for (i, c) in s.chars().enumerate() {
        let mut next = [i + 1; 9];
        for (j, letters) in ["жшщ", "еиыэ", "л", "еиэ", "зс", "яа", "кг", "ао"]
            .iter()
            .enumerate()
        {
            next[j + 1] = (row[j + 1] + 1)
                .min(next[j] + 1)
                .min(row[j] + usize::from(!letters.contains(c)));
        }
        row = next;
    }
    row[8] <= limit
}

// TinyASR reports positions in the same 16 kHz stream, even for delayed
// corrections. Keep enough 10 ms levels for the four-second command window.
pub const PAUSE_MS: usize = 450;

// 10 ms of PCM16 at 16 kHz. Compare RMS in native Speex sample units.
pub fn audio_levels(pcm: &[u8]) -> impl Iterator<Item = bool> {
    pcm.chunks_exact(320).map(|block| {
        let energy: i64 = block
            .chunks_exact(2)
            .map(|b| {
                let sample = i16::from_le_bytes([b[0], b[1]]) as i64;
                sample * sample
            })
            .sum();
        energy > 160 * 300 * 300
    })
}

#[derive(Default)]
struct Levels(std::collections::VecDeque<bool>);

impl Levels {
    fn push(&mut self, pcm: &[u8]) {
        for loud in audio_levels(pcm) {
            if self.0.len() == 500 {
                self.0.pop_front();
            }
            self.0.push_back(loud);
        }
    }

    fn before(&self, words: &[Word], index: usize, frames: u64) -> bool {
        let start = (words[index].start * 16000.).round() as u64;
        if let Some(prev) = words[..index].last() {
            let end = (prev.until() * 16000.).round() as u64;
            if start.saturating_sub(end) < PAUSE_MS as u64 * 16 {
                return false;
            }
        }
        let Some(age) = frames.checked_sub(start) else {
            return false;
        };
        let Some(end) = self.0.len().checked_sub(age.div_ceil(160) as usize) else {
            return false;
        };
        // Allow brief clicks and up to 80 ms of onset before the ASR timestamp.
        end >= PAUSE_MS / 10
            && self
                .0
                .range(end - PAUSE_MS / 10..end)
                .filter(|&&loud| loud)
                .count()
                <= 8
    }
}

fn split(words: &[Word], p: &Profile, paused: impl Fn(usize) -> bool) -> Option<f64> {
    let latest = words.last()?.start;
    for (i, pair) in words.windows(2).enumerate().rev() {
        let (a, b) = (&pair[0], &pair[1]);
        if latest - a.start > 2.0 {
            break;
        }
        if b.start <= a.start || b.start - a.start > 0.8 || b.until() - a.start > 1.4 {
            continue;
        }
        let (l, r) = (a.fold(), b.fold());
        if (2..=6).contains(&l.chars().count())
            && (2..=6).contains(&r.chars().count())
            && name(&(l + &r), p)
            && paused(i)
        {
            return Some(a.start);
        }
    }
    None
}

#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    Wake,
    Up,
    Down,
    Pause,
    Play,
    Next,
    Previous,
    Device(String),
}

fn phrase(words: &[Word], n: usize) -> Option<(&Word, String)> {
    let tail = words.get(words.len().checked_sub(n)?..)?;
    if tail
        .windows(2)
        .any(|a| !(0.0..=1.5).contains(&(a[1].start - a[0].start)))
    {
        return None;
    }
    Some((
        tail.first()?,
        tail.iter().map(Word::fold).collect::<Vec<_>>().join(" "),
    ))
}
fn media(words: &[Word], p: &Profile, paused: impl Fn(usize) -> bool) -> Option<(f64, Action)> {
    use Action::*;
    for n in (1..=3).rev() {
        let Some((head, text)) = phrase(words, n) else {
            continue;
        };
        let prev = words[..words.len() - n].last();
        if !paused(words.len() - n) {
            continue;
        }
        if !prev.is_some_and(|w| w.fold() == "не")
            && let Some(a) = p.actions().find(|a| a.phrases.contains(&text))
        {
            return Some((head.start, Device(a.id.clone())));
        }
        for (key, action) in [
            ("up", Up),
            ("down", Down),
            ("pause", Pause),
            ("play", Play),
            ("next", Next),
            ("previous", Previous),
        ] {
            if p.has(key, &text)
                || (matches!(action, Next | Previous)
                    && text.rsplit_once(' ').is_some_and(|(verb, obj)| {
                        matches!(
                            obj,
                            "песня" | "песню" | "композиция" | "композицию" | "трек"
                        ) && p.has(key, verb)
                    })
                    && words.last()?.start - head.start <= 1.2)
            {
                return Some((head.start, action));
            }
        }
    }
    None
}

pub struct Detector {
    pub words: Vec<Word>,
    pub last_name: f64,
    levels: Levels,
    last_media: f64,
    wake: bool,
    split: Option<(f64, u64)>,
    pending: Option<((f64, Action), u64)>,
}
impl Default for Detector {
    fn default() -> Self {
        Self {
            words: vec![],
            last_name: -1.,
            levels: Levels::default(),
            last_media: -2.,
            wake: false,
            split: None,
            pending: None,
        }
    }
}

// Partials replace the entire tail. Keep the first observation time across
// repetitions and drop candidates immediately when a revision removes them.
impl Detector {
    pub fn audio(&mut self, pcm: &[u8]) {
        self.levels.push(pcm);
    }
    pub fn update(&mut self, words: Vec<Word>, frames: u64) {
        let now = frames as f64 / 16000.;
        let p = profile::current();
        let paused = |i| self.levels.before(&words, i, frames);
        let command = media(&words, &p, paused)
            .filter(|(t, _)| t - self.last_media >= 1. && (0.0..=4.).contains(&(now - t)));
        if command.as_ref() != self.pending.as_ref().map(|v| &v.0) {
            self.pending = command.map(|m| (m, frames))
        }
        let multi = (2..=3)
            .rev()
            .filter(|&n| n <= words.len() && paused(words.len() - n))
            .filter_map(|n| phrase(&words, n))
            .find(|(_, s)| p.has("wake", s))
            .map(|(w, _)| w.start);
        let pair = multi
            .or_else(|| split(&words, &p, paused))
            .filter(|t| *t > self.last_name && (0.0..=2.).contains(&(now - t)));
        if pair != self.split.map(|v| v.0) {
            self.split = pair.map(|t| (t, frames))
        }
        for (i, word) in words.iter().enumerate().rev() {
            let t = word.start;
            if t <= self.last_name || now - t > 2. {
                break;
            }
            if pair.is_some_and(|s| t >= s) {
                continue;
            }
            if t <= now && paused(i) && name(&word.fold(), &p) {
                self.split = None;
                self.last_name = t;
                self.wake = true;
                break;
            }
        }
        self.words = words;
    }
    pub fn poll(&mut self, frames: u64) -> Option<Action> {
        let now = frames as f64 / 16000.;
        if let Some((t, since)) = self.split
            && frames >= since + 2560
        {
            self.split = None;
            if t > self.last_name && (0.0..=2.).contains(&(now - t)) {
                self.last_name = t;
                self.wake = true
            }
        }
        if std::mem::take(&mut self.wake) {
            self.pending = None;
            return Some(Action::Wake);
        }
        if let Some(((t, action), _)) = self.pending.take_if(|(_, since)| frames >= *since + 6400) {
            self.last_media = t;
            if now - t <= 4.5 {
                return Some(action);
            }
        }
        None
    }
}

#[test]
fn custom_device_command() {
    let mut profile = Profile::default();
    profile.devices.push(crate::devices::test_device());
    let action = &mut profile.devices[0].actions[0];
    action.id = "fan".into();
    action.phrases = vec!["запусти обдув".into(), "включи вентилятор".into()];
    let detect = |phrase: &str| {
        let words = phrase
            .split_whitespace()
            .enumerate()
            .map(|(i, word)| Word {
                text: word.into(),
                start: i as f64 * 0.25,
                end: None,
            })
            .collect::<Vec<_>>();
        media(&words, &profile, |_| true).map(|(_, action)| action)
    };
    assert_eq!(detect("Запусти обдув!"), Some(Action::Device("fan".into())));
    assert_eq!(
        detect("включи вентилятор"),
        Some(Action::Device("fan".into()))
    );
    assert_eq!(detect("не включи вентилятор"), None);
    assert_eq!(detect("включи свет"), None);
}
