//! Native detector and framed transport shared with the protocol tests.
use crate::detect::{Action, Detector, Word};
use serde::Deserialize;
use std::{
    io,
    io::{Read, Write},
    os::unix::net::UnixStream,
};

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    base_ms: Option<u64>,
    result: Option<crate::sherpa::ResultText>,
    tail: Option<Vec<Word>>,
    end_ms: Option<u64>,
    p: Option<f32>,
    power_nano: Option<u64>,
    clipped: Option<u32>,
    compressed: Option<u32>,
    scores: Option<Vec<Option<f32>>>,
}

#[derive(Default)]
pub struct Session {
    pub detector: Detector,
    transcript: crate::diagnostics::Transcript,
    background: Option<std::collections::VecDeque<(f64, String)>>,
    rate: crate::diagnostics::Rate,
    line: Vec<u8>,
    pending: Vec<u8>,
    pub frames: u64,
}
impl Session {
    pub fn new(recent_context: bool) -> Self {
        Self {
            background: recent_context.then(Default::default),
            ..Self::default()
        }
    }

    fn trim_background(&mut self) {
        if let Some(history) = &mut self.background {
            let cutoff = self.frames as f64 / 16000. - 30.;
            while history.front().is_some_and(|(t, _)| *t < cutoff) {
                history.pop_front();
            }
        }
    }

    pub fn background(&self) -> String {
        let Some(history) = &self.background else {
            return String::new();
        };
        history
            .iter()
            .take_while(|(t, _)| *t < self.detector.last_name)
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn receive(&mut self, buf: &[u8]) -> Result<bool, ()> {
        let mut changed = false;
        for chunk in buf.split_inclusive(|&b| b == b'\n') {
            if self.line.len() + chunk.len() > 65536 {
                return Err(());
            }
            self.line.extend_from_slice(chunk);
            if chunk.last() != Some(&b'\n') {
                continue;
            }
            let events: Vec<Event> = serde_json::from_slice(&self.line).map_err(|_| ())?;
            self.line.clear();
            for e in events {
                if e.kind == "vad" {
                    self.detector.voice.push(crate::detect::Block {
                        end: e.end_ms.ok_or(())?,
                        p: e.p.ok_or(())?,
                        power: e.power_nano.map(|v| v as f64 * 1e-9),
                        clipped: e.clipped,
                        compressed: e.compressed,
                    });
                } else if e.kind == "partial" || e.kind == "sherpa" {
                    let mut words = if e.kind == "sherpa" {
                        self.detector.voice.sherpa = true;
                        e.result
                            .ok_or(())?
                            .words(e.base_ms.ok_or(())?, &self.detector.voice)?
                    } else {
                        e.tail.ok_or(())?
                    };
                    if let Some(scores) = e.scores.filter(|s| s.len() == words.len()) {
                        for (word, score) in words.iter_mut().zip(scores) {
                            word.score = score;
                        }
                    }
                    // Each partial revises the overlapping suffix of a sliding five-second window.
                    if let (Some(history), Some(first)) = (&mut self.background, words.first()) {
                        history.truncate(history.partition_point(|(t, _)| *t < first.start));
                        history.extend(words.iter().map(|w| (w.start, w.text.clone())));
                    }
                    self.transcript.observe(&self.detector.voice, &words);
                    self.detector.update(words, self.frames);
                    changed = true
                }
            }
        }
        Ok(changed)
    }
    pub fn sent(&self) -> u64 {
        self.frames.saturating_sub(self.pending.len() as u64 / 2)
    }
    pub fn step(&mut self, mut conn: &UnixStream, pcm: &[u8]) -> io::Result<Option<Action>> {
        self.frames += pcm.len() as u64 / 2;
        let mut data = [0; 16384];
        match conn.read(&mut data) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                self.receive(&data[..n])
                    .map_err(|_| io::Error::other("ASR event"))?;
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
        if self.pending.len() + pcm.len() > 128000 {
            return Err(io::Error::other("ASR backlog"));
        }
        self.pending.extend_from_slice(pcm);
        match conn.write(&self.pending[..self.pending.len().min(8192)]) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                self.pending.drain(..n);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
        self.trim_background();
        self.rate
            .observe(self.sent(), self.pending.len(), &self.detector.voice);
        Ok(self.detector.poll(self.frames))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn fragmented_and_oversized() {
        let mut s = Session::default();
        assert_eq!(s.receive(b"[{\"type\":\"part"), Ok(false));
        assert_eq!(s.receive(b"ial\",\"tail\":[]}]\n[]\n"), Ok(true));
        assert_eq!(s.receive(&vec![1; 65537]), Err(()));
    }
    #[test]
    fn slow_reader() {
        let (tx, mut rx) = UnixStream::pair().unwrap();
        tx.set_nonblocking(true).unwrap();

        let mut s = Session::default();
        let mut expected = vec![];
        for i in 0..5000 {
            let frame = [i as u8; 640];
            if s.step(&tx, &frame).is_err() {
                break;
            }
            expected.extend_from_slice(&frame);
        }
        assert_eq!(s.pending.len(), 128000);
        drop(tx);
        let mut got = vec![];
        rx.read_to_end(&mut got).unwrap();
        got.extend_from_slice(&s.pending);
        assert_eq!(got, expected);
    }
}

#[cfg(test)]
mod commands {
    use super::*;
    use Action::*;
    use serde_json::json;
    fn partial(phrase: &str) -> String {
        let words = phrase
            .split_whitespace()
            .enumerate()
            .map(|(i, t)| json!({"text":t,"start":0.5+i as f64*0.2}))
            .collect::<Vec<_>>();
        format!("{}\n", json!([{"type":"partial","tail":words}]))
    }
    fn scored(text: &str, score: f32) -> String {
        format!(
            "{}\n",
            json!([{"type":"partial","tail":[{"text":text,"start":0.512,"end":0.832}],"scores":[score]}])
        )
    }
    fn speech(p: f32) -> Session {
        let mut s = Session {
            frames: 24000,
            ..Default::default()
        };
        for t in (32..=1472).step_by(32) {
            s.detector
                .vad(t, if (544..=832).contains(&t) { p } else { 0.0 });
        }
        s
    }

    #[test]
    fn optional_background_merges_revisions_and_excludes_wake() {
        for enabled in [false, true] {
            let mut s = Session::new(enabled);
            for tail in [
                json!([{"text":"давно","start":1.0}]),
                json!([{"text":"поездка","start":9.0}]),
                json!([{"text":"в","start":29.0},{"text":"Ом","start":29.4}]),
                json!([{"text":"в","start":29.0},{"text":"Омск","start":29.4},{"text":"Маруся","start":32.0},{"text":"когда","start":32.5}]),
            ] {
                s.frames = (tail.as_array().unwrap().last().unwrap()["start"]
                    .as_f64()
                    .unwrap()
                    * 16000.) as u64;
                let line = json!([{"type":"partial","tail":tail}]);
                s.receive(format!("{line}\n").as_bytes()).unwrap();
                s.trim_background();
            }
            assert_eq!(s.detector.poll(s.frames), Some(Wake));
            assert_eq!(
                s.background(),
                if enabled {
                    "поездка в Омск"
                } else {
                    ""
                }
            );
            assert_eq!(s.background.is_some(), enabled);
            s.frames += 31 * 16000;
            s.trim_background();
            assert!(s.background().is_empty());
        }
    }

    #[test]
    fn quality_gate() {
        for (text, asr, vad, expected) in [
            ("Маруся", 0.55, 0.50, Some(Wake)),
            ("Маруся", 0.549, 0.99, None),
            ("Маруся", 0.99, 0.499, None),
            ("Паузу", 0.642, 0.652, Some(Pause)),
            ("Пауза", 0.577, 0.004, None),
            ("Пауза", 0.486, 0.98, None),
        ] {
            let mut s = speech(vad);
            s.receive(scored(text, asr).as_bytes()).unwrap();
            assert_eq!(s.detector.poll(30400), expected, "{text} {asr} {vad}");
        }
    }

    #[test]
    fn weak_correction_never_triggers_command() {
        let mut s = speech(0.90);
        s.receive(scored("пауза", 0.9).as_bytes()).unwrap();
        s.receive(scored("пауза", 0.2).as_bytes()).unwrap();
        assert_eq!(s.detector.poll(30400), None);
        s.receive(scored("пауза", 0.9).as_bytes()).unwrap();
        let more = json!([{"type":"partial","tail":[{"text":"пауза","start":0.512,"end":0.832},{"text":"затянулась","start":0.9,"end":1.2}],"scores":[0.9,0.1]}]);
        s.receive(format!("{more}\n").as_bytes()).unwrap();
        assert_eq!(s.detector.poll(30400), None);
    }

    #[test]
    fn reference_commands() {
        for (action, phrases) in [
            (
                Some(Wake),
                "«ЖЕЛЕЗЯКА!»|ЩИЛЕСЯКО|шелезя|лезяка|Шелезяк|шелезяка|Железяку|желе зяка скажи|желез яко|была Маруся|это желе зяка|привет Маруся скажи",
            ),
            (Some(Pause), "пауза|паузу|остановись|стоп"),
            (Some(Play), "продолжи|продолжим|продолжить|продолжай|играй"),
            (
                Some(Next),
                "следующая|следующий|следующее|следующе|следующую|дальше|пропусти|пропустить|переключи|следующая песня",
            ),
            (Some(Up), "громче"),
            (Some(Down), "тише"),
            (
                None,
                "включи свет|выключи свет|не выключи свет|это пауза|это. пауза|скажи громче|это включи свет|железо|железная",
            ),
        ] {
            for phrase in phrases.split('|') {
                let mut s = Session::default();
                let raw = partial(phrase);
                let mut events = vec![];
                s.receive(&raw.as_bytes()[..7]).unwrap();
                for i in 0..26 {
                    let frames = 18240 + i * 320;
                    s.frames = frames;
                    s.receive(&raw.as_bytes()[if i == 0 { 7 } else { 0 }..])
                        .unwrap();
                    events.extend(s.detector.poll(s.frames));
                }
                assert_eq!(
                    events,
                    action.clone().into_iter().collect::<Vec<_>>(),
                    "{phrase}"
                );
            }
        }
    }
    #[test]
    fn leading_pause() {
        for (start, expected) in [(0.94, None), (0.95, Some(Pause))] {
            let mut s = Session::default();
            s.frames = 24000;
            let tail =
                json!([{"text":"это.","start":0.1,"end":0.5},{"text":"пауза","start":start}]);
            s.detector
                .update(serde_json::from_value(tail).unwrap(), s.frames);
            assert_eq!(s.detector.poll(30400), expected);
        }
        // With uninterrupted background speech, only wake phrases are allowed.
        for (text, p, expected) in [
            ("Маруся", 0.98, Some(Wake)),
            ("пауза", 0.98, None),
            ("пауза", 0.02, Some(Pause)),
        ] {
            let mut s = Session::default();
            s.frames = 32000;
            for end in (32..=2000).step_by(32) {
                let p = if end <= 512 {
                    p
                } else if (512..=832).contains(&end) {
                    0.9
                } else {
                    0.0
                };
                s.receive(format!(r#"[{{"type":"vad","end_ms":{end},"p":{p}}}]"#).as_bytes())
                    .unwrap();
                s.receive(b"\n").unwrap();
            }
            s.receive(scored(text, 0.9).as_bytes()).unwrap();
            assert_eq!(s.detector.poll(s.frames + 6400), expected);
        }
    }
    #[test]
    fn marusya_wake_names() {
        for (phrase, expected) in [
            ("«МАРУСЯ!»", Some(Wake)),
            ("Моруся, сколько времени", Some(Wake)),
            ("Морося", Some(Wake)),
            ("Марися", Some(Wake)),
            ("Мару ся", Some(Wake)),
            ("Марусю", None),
            ("Марина", None),
            ("моросит", None),
        ] {
            let mut s = Session {
                frames: 16000,
                ..Default::default()
            };
            s.receive(partial(phrase).as_bytes()).unwrap();
            assert_eq!(s.detector.poll(18560), expected, "{phrase}");
            assert_eq!(s.detector.poll(24000), None);
        }
    }
    #[test]
    fn standalone_command_waits_for_end_of_speech() {
        for (burst, accepted) in [
            (0..=0, true),
            (1280..=1280, true),
            (1280..=1312, true),
            (1280..=1344, false),
            (1056..=1408, false),
        ] {
            let mut s = Session {
                frames: 16000,
                ..Default::default()
            };
            for end in (32..=1024).step_by(32) {
                s.detector.vad(
                    end,
                    if (544..=896).contains(&end) {
                        0.99
                    } else {
                        0.01
                    },
                );
            }
            s.receive("[{\"type\":\"partial\",\"tail\":[{\"text\":\"пауза\",\"start\":0.5,\"end\":0.8}]}]\n".as_bytes()).unwrap();
            assert_eq!(s.detector.poll(22400), None);
            for end in (1056..=2048).step_by(32) {
                s.detector
                    .vad(end, if burst.contains(&end) { 0.99 } else { 0.01 });
            }
            assert_eq!(
                s.detector.poll(32768),
                if accepted { Some(Pause) } else { None }
            );
        }
    }
    #[test]
    fn corrected_commands() {
        for (old, new) in [("желе зяка", "железо"), ("пауза", "пауза затянулась")]
        {
            let mut s = Session {
                frames: 12800,
                ..Default::default()
            };
            s.receive(partial(old).as_bytes()).unwrap();
            s.frames += 320;
            s.receive(partial(new).as_bytes()).unwrap();
            assert_eq!(s.detector.poll(24000), None)
        }
    }
}

#[test]
fn sherpa_revisions() {
    use serde_json::json;
    let mut s = Session::new(true);
    for t in (32..=3400).step_by(32) {
        s.detector.vad(
            t,
            if (2208..=2784).contains(&t) {
                0.8
            } else {
                0.01
            },
        );
    }
    s.frames = 56000;
    for (tokens, times, lp) in [
        (vec![" привет", " же"], vec![0.2, 1.92], vec![-0.7, -2.26]),
        (
            vec![" привет", " же", "ле", "з", "я"],
            vec![0.2, 1.92, 2.6, 2.64, 2.76],
            vec![-0.7, -2.26, -1.58, -1.26, -2.70],
        ),
    ] {
        let line = json!([{"type":"sherpa","base_ms":0,"result":{"tokens":tokens,"timestamps":times,"ys_probs":lp}}]);
        s.receive(format!("{line}\n").as_bytes()).unwrap();
    }
    assert_eq!(s.detector.poll(s.frames), Some(Action::Wake));
    assert_eq!(s.background(), "привет");
    assert_eq!(s.detector.last_name, 2.176);
}

#[test]
fn sherpa_command_with_offset() {
    let mut s = Session::default();
    for t in (12032..=14336).step_by(32) {
        s.detector.vad(
            t,
            if (13024..=13536).contains(&t) {
                0.9
            } else {
                0.01
            },
        );
    }
    s.frames = 14400 * 16;
    let line = r#"[{"type":"sherpa","base_ms":12000,"result":{"tokens":[" па","у","за"],"timestamps":[0.64,0.76,1.4],"ys_probs":[-0.15,-0.8,-0.1]}}]"#;
    s.receive(format!("{line}\n").as_bytes()).unwrap();
    assert_eq!(s.detector.poll(s.frames + 6400), Some(Action::Pause));
}
