//! Text diagnostics are opt-in and can be toggled while streaming.
use crate::detect::{BLOCK_MS, SPEECH, Voice, Word, millis};
use std::time::Instant;

use crate::wake::engine;
fn log_text() -> bool {
    crate::wake::root().join("log_text").is_file()
}

// Deduplicate overlapping partials without retaining their text.
#[derive(Default)]
pub struct Transcript(Vec<(u64, u64)>);

impl Transcript {
    fn revision(&mut self, words: &[Word]) -> Option<(&'static str, usize, u64)> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let start = millis(words.first()?.start);
        let old = &self.0[self.0.partition_point(|w| w.0 < start)..];
        let next: Vec<_> = words
            .iter()
            .map(|w| {
                let mut hash = DefaultHasher::new();
                w.text.hash(&mut hash);
                (millis(w.start), hash.finish())
            })
            .collect();
        let same = old.iter().zip(&next).take_while(|(a, b)| a == b).count();
        let at = next.get(same).or_else(|| old.get(same)).map(|w| w.0);
        let kind = if same < old.len() { "replace" } else { "heard" };
        self.0 = next;
        at.map(|t| (kind, same, t))
    }

    pub fn observe(&mut self, voice: &Voice, words: &[Word]) {
        if !log_text() {
            self.0.clear();
            return;
        }
        if let Some((kind, i, at)) = self.revision(words) {
            if i == words.len() {
                println!("{} replace from_ms={at} [removed]", engine());
            }
            for word in &words[i..] {
                candidate(voice, std::slice::from_ref(word), kind);
            }
        }
    }
}

#[derive(Default)]
pub struct Rate {
    previous: Option<(Instant, u64)>,
    queued: bool,
}
impl Rate {
    pub fn observe(&mut self, sent: u64, pending: usize, voice: &Voice) {
        let now = Instant::now();
        let (start, first) = *self.previous.get_or_insert_with(|| {
            println!(
                "{} streaming source=speex log_text={}",
                engine(),
                log_text()
            );
            (now, sent)
        });
        if self.queued != (pending > 0) {
            self.queued = pending > 0;
            println!(
                "{} PCM {} bytes={pending}",
                engine(),
                if self.queued { "queued" } else { "drained" }
            );
        }
        let wall = now.duration_since(start).as_millis() as i64;
        if wall >= 10000 {
            let audio = (sent - first) as i64 / 16;
            println!(
                "{} rate wall_ms {wall} sent_ms {audio} delta_ms {} queued_bytes {pending} {}",
                engine(),
                wall - audio,
                voice.recent()
            );
            self.previous = Some((now, sent))
        }
    }
}
pub fn matched(voice: &Voice, words: &[Word]) {
    candidate(voice, words, "matched");
}

pub fn rejected(voice: &Voice, words: &[Word], reason: &str) {
    candidate(voice, words, &format!("rejected reason={reason}"));
}

fn candidate(voice: &Voice, words: &[Word], status: &str) {
    let Some(first) = words.first() else { return };
    let at = millis(first.start);
    let stats = voice.metrics(words);
    let suffix = if log_text() {
        let text = words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        format!(" text={text:?}")
    } else {
        String::new()
    };
    println!("{} {status} from_ms={at} {stats}{suffix}", engine());
}

fn db(power: f64) -> String {
    if power > 0. && power.is_finite() {
        format!("{:.1}", 10. * power.log10())
    } else {
        "na".into()
    }
}

pub(crate) struct AudioStats {
    pub mean: f64,
    pub ratio: f64,
    noise: f64,
    peak: f32,
    clipped: Option<u64>,
    compressed: Option<u64>,
    count: u64,
}

impl Voice {
    fn metrics(&self, words: &[Word]) -> String {
        let (Some(first), Some(last)) = (words.first(), words.last()) else {
            return String::new();
        };
        let start = millis(first.start);
        let end = millis(last.end.unwrap_or(last.start)).max(millis(last.start) + 1);
        let score = words
            .iter()
            .filter_map(|w| w.score)
            .reduce(f32::min)
            .map_or_else(|| "na".into(), |s| format!("{s:.3}"));
        format!("asr_min={score} {}", self.audio_stats(start, end))
    }

    fn recent(&self) -> String {
        let Some(b) = self.blocks.back() else {
            return "vad=unavailable".into();
        };
        self.audio_stats(b.end.saturating_sub(2000), b.end)
    }

    // Estimate background from non-speech blocks immediately preceding the
    // interval. Subtract powers in linear units, before converting to dB.
    pub(crate) fn measure(&self, start: u64, end: u64) -> Option<AudioStats> {
        let mut peak = 0_f32;
        let mut count = 0;
        let mut noise = 0.;
        let mut quiet = 0;
        let mut mixed = 0.;
        let mut voiced = 0;
        let mut compressed = Some(0_u64);
        let mut clipped = Some(0_u64);
        for b in &self.blocks {
            if b.end <= start {
                if b.end > start.saturating_sub(2000)
                    && b.p <= SPEECH
                    && let Some(power) = b.power
                {
                    noise += power;
                    quiet += 1;
                }
                continue;
            }
            if b.end.saturating_sub(BLOCK_MS) >= end {
                break;
            }

            peak = peak.max(b.p);
            count += 1;
            compressed = compressed.zip(b.compressed).map(|(n, c)| n + c as u64);
            clipped = clipped.zip(b.clipped).map(|(n, c)| n + c as u64);
            if b.p > SPEECH
                && let Some(power) = b.power
            {
                mixed += power;
                voiced += 1;
            }
        }
        if count == 0 {
            return None;
        }
        let mean = self.mean(start, end).unwrap();
        let noise = if quiet >= 6 { noise / quiet as f64 } else { 0. };
        let ratio = if noise > 0. && voiced >= 2 {
            mixed / voiced as f64 / noise - 1.
        } else {
            0.
        };
        Some(AudioStats {
            mean,
            ratio,
            noise,
            peak,
            clipped,
            compressed,
            count,
        })
    }

    fn audio_stats(&self, start: u64, end: u64) -> String {
        let Some(AudioStats {
            mean,
            ratio,
            noise,
            peak,
            clipped,
            compressed,
            count,
        }) = self.measure(start, end)
        else {
            return "vad=unavailable".into();
        };
        let extra = compressed.map_or_else(String::new, |n| {
            format!(
                " compressed_pct={:.2}",
                100. * n as f64 / (count as f64 * 512.)
            )
        });
        let clips = clipped.map_or_else(
            || "na".into(),
            |n| format!("{:.2}", 100. * n as f64 / (count as f64 * 512.)),
        );
        format!(
            "vad_mean={mean:.3} vad_peak={peak:.3} noise_dbfs={} snr_est_db={} clip_pct={clips}{extra}",
            db(noise),
            db(ratio)
        )
    }
}

#[test]
fn speech_over_background() {
    use crate::detect::Block;
    let mut v = Voice::default();
    for i in 1..=10 {
        let voice = i > 8;
        v.push(Block {
            end: i * 32,
            p: if voice { 0.95 } else { 0.02 },
            power: Some(if voice { 0.0011 } else { 0.0001 }),
            compressed: None,
            clipped: Some(if voice { 1 } else { 0 }),
        });
    }
    assert_eq!(
        v.audio_stats(256, 320),
        "vad_mean=0.950 vad_peak=0.950 noise_dbfs=-40.0 snr_est_db=10.0 clip_pct=0.20"
    );
    assert!(v.audio_stats(0, 256).contains("snr_est_db=na"));
    assert_eq!(v.audio_stats(320, 500), "vad=unavailable");
}

#[test]
fn sliding_transcript() {
    let w = |start, text: &str| Word {
        start,
        text: text.into(),
        end: None,
        score: Some(0.46),
    };
    let mut log = Transcript::default();
    let words = [w(0., "один"), w(1., "два")];
    assert_eq!(log.revision(&words), Some(("heard", 0, 0)));
    assert_eq!(log.revision(&words[1..]), None);
    assert_eq!(
        log.revision(&[w(1., "два"), w(2., "три")]),
        Some(("heard", 1, 2000))
    );
    assert_eq!(log.revision(&[w(1., "два")]), Some(("replace", 1, 2000)));
    assert_eq!(log.revision(&[w(1., "жизнь")]), Some(("replace", 0, 1000)));
}
