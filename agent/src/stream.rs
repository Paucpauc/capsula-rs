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
    tail: Option<Vec<Word>>,
}

#[derive(Default)]
pub struct Session {
    pub detector: Detector,
    rate: crate::diagnostics::Rate,
    line: Vec<u8>,
    pending: Vec<u8>,
    pub frames: u64,
}
impl Session {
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
                if e.kind == "partial" {
                    let words = e.tail.ok_or(())?;
                    crate::diagnostics::transcript(&self.detector.words, &words);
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
        self.detector.audio(pcm);
        self.frames += pcm.len() as u64 / 2;
        let mut data = [0; 16384];
        match conn.read(&mut data) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                self.receive(&data[..n])
                    .map_err(|_| io::Error::other("TinyASR event"))?;
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
        if self.pending.len() + pcm.len() > 128000 {
            return Err(io::Error::other("TinyASR backlog"));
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
        self.rate.observe(self.sent(), self.pending.len());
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
    #[test]
    fn reference_commands() {
        for (action, phrases) in [
            (
                Some(Wake),
                "«ЖЕЛЕЗЯКА!»|ЩИЛЕСЯКО|шелезя|лезяка|Шелезяк|шелезяка|Железяку|желе зяка скажи|желез яко",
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
                "включи свет|выключи свет|не выключи свет|это пауза|это. пауза|скажи громче|была Маруся|это желе зяка|это включи свет|железо|железная",
            ),
        ] {
            for phrase in phrases.split('|') {
                let mut s = Session::default();
                let raw = partial(phrase);
                let mut events = vec![];
                s.receive(&raw.as_bytes()[..7]).unwrap();
                for i in 0..26 {
                    let frames = 18240 + i * 320;
                    s.detector.audio(&vec![0; (frames - s.frames) as usize * 2]);
                    s.frames = frames;
                    s.receive(&raw.as_bytes()[if i == 0 { 7 } else { 0 }..])
                        .unwrap();
                    events.extend(s.detector.poll(s.frames));
                }
                assert_eq!(events, action.clone().into_iter().collect::<Vec<_>>(), "{phrase}");
            }
        }
    }
    #[test]
    fn leading_pause() {
        for (start, expected) in [(0.94, None), (0.95, Some(Pause))] {
            let mut s = Session::default();
            s.frames = 24000;
            s.detector.audio(&[0; 48000]);
            let tail =
                json!([{"text":"это.","start":0.1,"end":0.5},{"text":"пауза","start":start}]);
            s.detector
                .update(serde_json::from_value(tail).unwrap(), s.frames);
            assert_eq!(s.detector.poll(30400), expected);
        }
        // Untranscribed speech before the word must block activation even
        // if the decoder delivers the hypothesis after a long quiet tail.
        for (level, expected) in [(10, None), (0, Some(Wake))] {
            let mut s = Session::default();
            s.frames = 32000;
            s.detector.audio(&[level; 16000]);
            s.detector.audio(&[0; 48000]);
            s.receive(partial("Маруся").as_bytes()).unwrap();
            assert_eq!(s.detector.poll(s.frames), expected);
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
            s.detector.audio(&[0; 32000]);
            s.receive(partial(phrase).as_bytes()).unwrap();
            assert_eq!(s.detector.poll(18560), expected, "{phrase}");
            assert_eq!(s.detector.poll(24000), None);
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
            s.detector.audio(&[0; 25600]);
            s.receive(partial(old).as_bytes()).unwrap();
            s.frames += 320;
            s.detector.audio(&[0; 640]);
            s.receive(partial(new).as_bytes()).unwrap();
            assert_eq!(s.detector.poll(24000), None)
        }
    }
}
