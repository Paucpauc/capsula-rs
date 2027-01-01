use crate::profile::{self, Profile};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Word {
    pub text: String,
    pub start: f64,
    pub end: Option<f64>,
    #[serde(skip)]
    pub score: Option<f32>,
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

pub const BLOCK_MS: u64 = 32;
pub const SPEECH: f32 = 0.15;
const MIN_ASR: f32 = 0.55;
const MIN_VAD: f64 = 0.50;
const MAX_ONSET_MS: u64 = 250;
const GAP: u64 = PAUSE_MS as u64;

pub fn millis(t: f64) -> u64 {
    (t * 1000.).round() as u64
}

pub struct Block {
    pub end: u64,
    pub p: f32,
    pub power: Option<f64>,
    pub clipped: Option<u32>,
    pub compressed: Option<u32>,
}

#[derive(Default)]
pub struct Voice {
    pub sherpa: bool,
    // Absolute stream times, independent of socket backlog and delayed partials.
    pub blocks: std::collections::VecDeque<Block>,
}

impl Voice {
    pub fn push(&mut self, block: Block) {
        let end = block.end;
        self.blocks.push_back(block);
        while self.blocks.front().is_some_and(|b| b.end + 5000 <= end) {
            self.blocks.pop_front();
        }
    }

    pub fn mean(&self, start: u64, end: u64) -> Option<f64> {
        let mut total = 0.;
        let mut count = 0;
        for b in self.blocks.iter().rev() {
            if b.end <= start {
                break;
            }
            if b.end.saturating_sub(BLOCK_MS) < end {
                total += f64::from(b.p);
                count += 1;
            }
        }
        (count > 0).then(|| total / count as f64)
    }

    fn quality(&self, words: &[Word], command: bool) -> Result<(), &'static str> {
        let Some(first) = words.first() else {
            return Ok(());
        };
        // Older stream-warm versions don't send decoder scores.
        // Zipformer emits log posteriors on a different scale from TinyASR.
        let last = words.last().unwrap();
        let start = millis(first.start);
        let end = millis(last.until()).max(millis(last.start) + 1);
        let stats = self.measure(start, end);
        // A linear speech/noise power ratio of 10 equals 10 dB.
        let threshold = if !self.sherpa {
            MIN_ASR
        } else if command
            && stats
                .as_ref()
                .is_some_and(|s| s.mean >= 0.75 && s.ratio >= 10.)
        {
            0.07
        } else {
            0.12
        };
        if words.iter().any(|w| w.score.is_some_and(|s| s < threshold)) {
            return Err("low_asr");
        }
        match stats.map(|s| s.mean) {
            Some(mean) if mean < MIN_VAD => Err("low_vad"),
            None if words.iter().any(|w| w.score.is_some()) => Err("missing_vad"),
            _ => Ok(()),
        }
    }

    fn before(&self, words: &[Word], index: usize) -> Result<(), String> {
        // Only a continuous run touching the decoder timestamp can belong
        // to this word. A quiet block separates it from earlier speech.
        let stamp = millis(words[index].start);
        let max_onset_ms = if self.sherpa { 450 } else { MAX_ONSET_MS };
        let mut start = stamp;
        for &Block { end, p, .. } in self.blocks.iter().rev() {
            let begin = end.saturating_sub(BLOCK_MS);
            if begin >= start {
                continue;
            }
            if end < start || p <= SPEECH {
                break;
            }
            start = begin;
            if stamp - start > max_onset_ms {
                return Err(format!(
                    "speech_before onset_ms_at_least={} max_onset_ms={max_onset_ms}",
                    stamp - start
                ));
            }
        }
        let onset = stamp - start;
        if let Some(prev) = words[..index].last() {
            let gap = start.saturating_sub(millis(prev.until()));
            if gap < GAP {
                return Err(format!(
                    "previous_word pause_ms={gap} required_ms={GAP} onset_ms={onset}"
                ));
            }
        }
        if start < GAP {
            return Err(format!(
                "stream_start available_ms={start} required_ms={GAP}"
            ));
        }
        // Older stream-warm builds only supply word timings.
        let Some(&Block { end: first, .. }) = self.blocks.front() else {
            return Ok(());
        };
        if first.saturating_sub(BLOCK_MS) > start - GAP {
            return Err("missing_vad_history".into());
        }
        let mut voiced = 0;
        let mut peak = 0_f32;
        let mut last = 0;
        for &Block { end, p, .. } in &self.blocks {
            let begin = end.saturating_sub(BLOCK_MS);
            if begin >= start {
                break;
            }
            if end > start - GAP && p > SPEECH {
                voiced += end.min(start) - begin.max(start - GAP);
                peak = peak.max(p);
                last = end.min(start);
            }
        }
        if voiced > 0 {
            let gap = start - last;
            return Err(format!(
                "speech_before pause_ms={gap} voiced_ms={voiced} window_ms={GAP} peak={peak:.3} onset_ms={onset}"
            ));
        }
        Ok(())
    }

    // A lone high block is provisional until the next block arrives.
    // Keep the decoder's end-time allowance separate from the quiet gap.
    fn trailing(&self, word: &Word) -> Result<bool, String> {
        let end = millis(word.until());
        let mut last = end;
        let mut run = 0;
        let mut late_ms = 0;
        let mut strong_ms = 0;
        let mut peak = 0_f32;
        for &Block { end: t, p, .. } in &self.blocks {
            if t <= end {
                continue;
            }
            if p > SPEECH || (self.sherpa && p == SPEECH) {
                run += 1;
                peak = peak.max(p);
                if run >= 2 {
                    last = t;
                }
                if t > end + GAP {
                    // A short, weak bump delays acceptance but is not enough
                    // to reject a Sherpa command. Count consecutive strong
                    // blocks separately so a single peak cannot promote a run.
                    late_ms += BLOCK_MS;
                    strong_ms = if !self.sherpa || p >= 0.50 {
                        strong_ms + BLOCK_MS
                    } else {
                        0
                    };
                    if strong_ms >= 96 || late_ms >= 256 {
                        let voiced = (run * BLOCK_MS).min(t - end);
                        return Err(format!(
                            "speech_continued word_end_ms={end} after_ms={} voiced_ms={voiced} tail_vad_peak={peak:.3}",
                            t - end
                        ));
                    }
                }
            } else {
                run = 0;
                late_ms = 0;
                strong_ms = 0;
                peak = 0.;
                if t >= last + GAP {
                    return Ok(true);
                }
            }
        }
        // Compatibility with decoders that do not emit VAD.
        Ok(self.blocks.is_empty())
    }
}

fn split(words: &[Word], p: &Profile, mut paused: impl FnMut(usize, usize) -> bool) -> Option<f64> {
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
            && paused(i, 2)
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
fn media(
    words: &[Word],
    p: &Profile,
    mut paused: impl FnMut(usize, usize) -> bool,
) -> Option<(f64, Action)> {
    use Action::*;
    for n in (1..=3).rev() {
        let Some((head, text)) = phrase(words, n) else {
            continue;
        };
        let prev = words[..words.len() - n].last();
        if !prev.is_some_and(|w| w.fold() == "не")
            && let Some(a) = p.actions().find(|a| a.phrases.contains(&text))
            && paused(words.len() - n, n)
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
            if (p.has(key, &text)
                || (matches!(action, Next | Previous)
                    && text.rsplit_once(' ').is_some_and(|(verb, obj)| {
                        matches!(
                            obj,
                            "песня" | "песню" | "композиция" | "композицию" | "трек"
                        ) && p.has(key, verb)
                    })
                    && words.last()?.start - head.start <= 1.2))
                && paused(words.len() - n, n)
            {
                return Some((head.start, action));
            }
        }
    }
    None
}

pub struct Detector {
    command_words: Vec<Word>,
    pub last_name: f64,
    pub voice: Voice,
    rejected: Vec<(u64, String, String)>,
    last_media: f64,
    wake: bool,
    split: Option<(f64, u64)>,
    pending: Option<((f64, Action), u64)>,
}
impl Default for Detector {
    fn default() -> Self {
        Self {
            command_words: vec![],
            last_name: -1.,
            voice: Voice::default(),
            rejected: vec![],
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
    #[cfg(test)]
    pub fn vad(&mut self, end: u64, probability: f32) {
        self.voice.push(Block {
            end,
            p: probability,
            power: None,
            clipped: None,
            compressed: None,
        });
    }
    pub fn update(&mut self, mut words: Vec<Word>, frames: u64) {
        let now = frames as f64 / 16000.;
        let p = profile::current();
        let mut rejected = vec![];
        let mut check = |i: usize, n: usize, boundary: Result<(), String>, command: bool| {
            let Err(error) = boundary.and_then(|()| {
                self.voice
                    .quality(&words[i..i + n], command)
                    .map_err(str::to_owned)
            }) else {
                return true;
            };
            let text = words[i..i + n]
                .iter()
                .map(Word::fold)
                .collect::<Vec<_>>()
                .join(" ");
            let key = (millis(words[i].start), text, error);
            if !rejected.contains(&key) {
                if !self.rejected.contains(&key) {
                    crate::diagnostics::rejected(&self.voice, &words[i..i + n], &key.2);
                }
                rejected.push(key);
            }
            false
        };
        let mut command_start = None;
        let command = media(&words, &p, |i, n| {
            let t = words[i].start;
            if t == self.last_media {
                return false;
            }
            let boundary = if t - self.last_media < 1. {
                Err("cooldown".into())
            } else if !(0.0..=4.).contains(&(now - t)) {
                Err("outside_command_window".into())
            } else {
                self.voice.before(&words, i)
            };
            if check(i, n, boundary, true) {
                command_start = Some(i);
                true
            } else {
                false
            }
        });
        // A single partial can already contain the rest of the sentence.
        if command.is_none() {
            for end in (1..words.len())
                .rev()
                .take_while(|&end| now - words[end - 1].start <= 4.)
            {
                media(&words[..end], &p, |i, n| {
                    if words[i].start != self.last_media
                        && millis(words[end].start).saturating_sub(millis(words[end - 1].until()))
                            < GAP
                    {
                        check(i, n, Err("following_words".into()), true);
                    }
                    true
                });
            }
        }
        let prior_split = self.split.map(|v| v.0);
        // Background speech can overlap a wake phrase. Only commands require a pause.
        let mut wake_allowed = |i: usize, n| {
            let t = words[i].start;
            let ok =
                t > self.last_name && (0.0..=2.).contains(&(now - t)) && check(i, n, Ok(()), false);
            if ok && prior_split != Some(t) {
                crate::diagnostics::matched(&self.voice, &words[i..i + n]);
            }
            ok
        };
        let multi = (2..=words.len())
            .rev()
            .take_while(|&end| now - words[end - 2].start <= 2.)
            .find_map(|end| {
                (2..=3).rev().find_map(|n| {
                    let (w, s) = phrase(&words[..end], n)?;
                    (p.has("wake", &s) && wake_allowed(end - n, n)).then_some(w.start)
                })
            });
        let pair = multi.or_else(|| split(&words, &p, &mut wake_allowed));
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
            if name(&word.fold(), &p) && wake_allowed(i, 1) {
                self.split = None;
                self.last_name = t;
                self.wake = true;
                break;
            }
        }
        if command.as_ref() != self.pending.as_ref().map(|v| &v.0) {
            if let Some(((t, _), _)) = &self.pending {
                let start = millis(*t);
                if !rejected.iter().any(|x| x.0 == start) {
                    crate::diagnostics::rejected(
                        &self.voice,
                        &self.command_words,
                        "transcript_changed",
                    );
                }
            }
            if let Some(i) = command_start {
                crate::diagnostics::matched(&self.voice, &words[i..]);
            }
            self.pending = command.map(|m| (m, frames))
        }
        self.rejected = rejected;
        self.command_words = command_start
            .map(|i| words.split_off(i))
            .unwrap_or_default();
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
            self.command_words.clear();
            return Some(Action::Wake);
        }
        let ((t, _), since) = self.pending.as_ref()?;
        let status = if now - t > 4.5 {
            Err("command_timeout".into())
        } else if frames < since + 6400 {
            return None;
        } else {
            self.voice.trailing(self.command_words.last()?)
        };
        match status {
            Ok(false) => return None,
            Ok(true) => {
                self.last_media = *t;
                self.command_words.clear();
                return self.pending.take().map(|((_, action), _)| action);
            }
            Err(reason) => {
                crate::diagnostics::rejected(&self.voice, &self.command_words, &reason);
                self.last_media = *t;
                self.command_words.clear();
                self.pending = None;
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
                score: None,
            })
            .collect::<Vec<_>>();
        media(&words, &profile, |_, _| true).map(|(_, action)| action)
    };
    assert_eq!(detect("Запусти обдув!"), Some(Action::Device("fan".into())));
    assert_eq!(
        detect("включи вентилятор"),
        Some(Action::Device("fan".into()))
    );
    assert_eq!(detect("не включи вентилятор"), None);
    assert_eq!(detect("включи свет"), None);
}

#[test]
fn only_pending_commands_retain_words() {
    let mut d = Detector::default();
    let words = |text: &str| {
        serde_json::from_value(serde_json::json!([{"text":text,"start":0.6,"end":0.9}])).unwrap()
    };
    d.update(words("Привет"), 16000);
    assert!(d.command_words.is_empty());
    d.update(words("Пауза"), 16000);
    assert_eq!(d.command_words.len(), 1);
    assert_eq!(d.poll(22400), Some(Action::Pause));
    assert!(d.command_words.is_empty());
    d.update(words("Маруся"), 16000);
    assert_eq!(d.poll(16000), Some(Action::Wake));
    assert!(d.command_words.is_empty());
}

#[test]
fn trailing_spike_at_pause_boundary() {
    let word = Word {
        start: 0.5,
        end: Some(0.8),
        text: "свет".into(),
        score: Some(0.9),
    };
    let mut v = Voice::default();
    let push = |v: &mut Voice, end, p| {
        v.push(Block {
            end,
            p,
            power: None,
            clipped: None,
            compressed: None,
        })
    };
    for end in (832..=1248).step_by(32) {
        push(&mut v, end, 0.01);
    }
    assert_eq!(v.trailing(&word), Ok(false));
    push(&mut v, 1280, 0.99);
    assert_eq!(v.trailing(&word), Ok(false));
    push(&mut v, 1312, 0.01);
    assert_eq!(v.trailing(&word), Ok(true));
    v.blocks.pop_back();
    push(&mut v, 1312, 0.93);
    assert_eq!(v.trailing(&word), Ok(false));
    push(&mut v, 1344, 0.89);
    assert_eq!(
        v.trailing(&word).unwrap_err(),
        "speech_continued word_end_ms=800 after_ms=544 voiced_ms=96 tail_vad_peak=0.990"
    );
}

#[test]
fn leading_pause_tracks_continuous_onset() {
    let word = |ms: u64| Word {
        start: ms as f64 / 1000.,
        text: "Выключи".into(),
        end: None,
        score: Some(0.892),
    };
    // Reproduce 160 ms of early speech at the 21120 ms decoder timestamp.
    let mut voice = Voice::default();
    for end in (20032..=21504).step_by(32) {
        voice.push(Block {
            end,
            p: if end > 20960 { 0.865 } else { 0.01 },
            power: None,
            clipped: None,
            compressed: None,
        });
    }
    assert_eq!(voice.before(&[word(21120)], 0), Ok(()));
    assert_eq!(voice.before(&[word(21210)], 0), Ok(()));
    assert!(
        voice
            .before(&[word(21211)], 0)
            .unwrap_err()
            .contains("max_onset_ms=250")
    );
    assert_eq!(voice.before(&[word(20510), word(21120)], 1), Ok(()));
    assert!(
        voice
            .before(&[word(20511), word(21120)], 1)
            .unwrap_err()
            .contains("previous_word pause_ms=449")
    );
    // This separate block falls outside the original decoder-based window.
    voice.blocks.iter_mut().find(|b| b.end == 20544).unwrap().p = 0.9;
    assert!(
        voice
            .before(&[word(21120)], 0)
            .unwrap_err()
            .contains("speech_before pause_ms=416")
    );
}

#[test]
fn sherpa_volume_command_onset_and_quality() {
    let mut v = Voice {
        sherpa: true,
        ..Voice::default()
    };
    let word = |start: u64, score| Word {
        text: "громче".into(),
        start: start as f64 / 1000.,
        end: Some(23.616),
        score: Some(score),
    };
    // Reconstruct a continuous onset 280 ms before the 23320 ms token.
    for end in (22016..=24256).step_by(32) {
        let speech = end > 23040 && end <= 23616;
        v.push(Block {
            end,
            p: if speech { 0.841 } else { 0.01 },
            power: Some(if speech { 0.1559 } else { 0.001 }),
            clipped: None,
            compressed: None,
        });
    }
    assert_eq!(v.before(&[word(23320, 0.243)], 0), Ok(()));
    assert_eq!(v.before(&[word(23490, 0.243)], 0), Ok(()));
    assert!(v.before(&[word(23491, 0.243)], 0).is_err());
    let words = [word(23320, 0.091)];
    assert_eq!(v.trailing(&words[0]), Ok(true));
    assert_eq!(v.quality(&words, true), Ok(()));
    assert_eq!(v.quality(&words, false), Err("low_asr"));
    assert_eq!(v.quality(&[word(23320, 0.069)], true), Err("low_asr"));
    for b in &mut v.blocks {
        if b.p > SPEECH {
            b.p = 0.74;
        }
    }
    assert_eq!(v.quality(&words, true), Err("low_asr"));
    for b in &mut v.blocks {
        if b.p > SPEECH {
            b.p = 0.841;
            b.power = Some(0.01);
        }
    }
    assert_eq!(v.quality(&words, true), Err("low_asr"));
    for b in &mut v.blocks {
        b.power = None;
    }
    assert_eq!(v.quality(&words, true), Err("low_asr"));
    assert_eq!(v.quality(&[word(23320, 0.439)], true), Ok(()));
}

#[test]
fn sherpa_next_waits_out_weak_tail() {
    for (burst, accepted) in [
        (vec![0.20, 0.256, 0.19], true),
        (vec![0.49; 7], true),
        (vec![0.15; 8], false),
        (vec![0.50; 3], false),
        (vec![0.6, 0.7, 0.2, 0.9], true),
        (vec![0.2, 0.5, 0.7, 0.6], false),
        (vec![0.2, 0.2, 0.2, 0.01, 0.2, 0.2, 0.2, 0.2], true),
    ] {
        let mut d = Detector::default();
        d.voice.sherpa = true;
        // The decoder ended the word at 4000 ms. Allow the final sound
        // to extend beyond the stamp, then add a separate burst at 4576 ms.
        for end in (3008..=4576).step_by(32) {
            d.vad(
                end,
                if end > 3712 && end <= 4192 {
                    0.987
                } else {
                    0.01
                },
            );
        }
        d.update(
            vec![Word {
                text: "дальше".into(),
                start: 3.712,
                end: Some(4.),
                score: Some(0.265),
            }],
            4000 * 16,
        );
        assert!(d.pending.is_some());
        let mut t = 4576;
        for &p in &burst {
            t += BLOCK_MS;
            d.vad(t, p);
            assert_eq!(d.poll(t * 16), None);
        }
        assert_eq!(d.pending.is_some(), accepted, "{burst:?}");
        for _ in 0..15 {
            t += BLOCK_MS;
            d.vad(t, 0.01);
        }
        assert_eq!(
            d.poll(t * 16),
            accepted.then_some(Action::Next),
            "{burst:?}"
        );
    }
}
