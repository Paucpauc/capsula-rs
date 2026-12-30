use crate::{
    Error, Result,
    decoder::{Decoder, Format},
    net::{Event, Source, valid},
    output::Output,
};
use std::{
    collections::VecDeque,
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};

fn encode(title: &str) -> String {
    use std::fmt::Write;
    let mut result = String::new();
    for (pos, ch) in title.char_indices() {
        if pos + ch.len_utf8() > 160 {
            break;
        }
        for byte in ch.encode_utf8(&mut [0; 4]).bytes() {
            if byte.is_ascii_alphanumeric() || b"._~".contains(&byte) {
                result.push(byte as char);
            } else {
                let _ = write!(result, "%{byte:02X}");
            }
        }
    }
    if result.is_empty() {
        "-".into()
    } else {
        result
    }
}

struct Track {
    source: Option<Source>,
    decoder: Decoder,
    pcm: VecDeque<u8>,
    output: Option<Output>,
    held: bool,
    finite: bool,
    ready: bool,
    reconnect: bool,
    underruns: u32,
    title: String,
    last_write: Instant,
}
impl Track {
    fn new(url: &str, held: bool) -> Result<Self> {
        Ok(Self {
            source: Some(Source::start(url.into())?),
            decoder: Decoder::default(),
            pcm: VecDeque::new(),
            output: None,
            held,
            finite: false,
            ready: false,
            reconnect: false,
            underruns: 0,
            title: String::new(),
            last_write: Instant::now(),
        })
    }
    fn fill(&mut self) -> Result<()> {
        let Some(source) = &self.source else {
            return Ok(());
        };
        for _ in 0..8 {
            if let Some(fmt) = self.decoder.format
                && self.pcm.len()
                    >= fmt
                        .bytes(if self.finite { 2000 } else { 4000 })
                        .min(1024 * 1024)
            {
                break;
            }
            match source.events.try_recv() {
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Err(Error::Network),
                Ok(Event::Title(name)) => self.title = name,
                Ok(Event::Retry(flag)) => self.reconnect = flag,
                Ok(Event::File(file)) => self.finite = file,
                Ok(Event::Data(block)) => {
                    self.decoder.feed(&block, &mut self.pcm)?;
                    if let Some(title) = self.decoder.title.take() {
                        self.title = title;
                    }
                }
                Ok(Event::End) => {
                    self.decoder.finish(&mut self.pcm)?;
                    self.source = None;
                    break;
                }
                Ok(Event::Failed(e)) => return Err(e),
            }
        }
        Ok(())
    }
    fn tick(&mut self, simulate: bool) -> Result<&'static str> {
        self.fill()?;
        let Some(fmt) = self.decoder.format else {
            return Ok("opening");
        };
        if self.source.is_none() && self.pcm.is_empty() {
            if let Some(output) = &mut self.output
                && !output.drained()?
            {
                return Ok("playing");
            }
            return Ok("idle");
        }
        if !self.ready {
            let minimum = if self.underruns > 0 {
                300
            } else if self.finite {
                500
            } else {
                1500
            };
            if self.source.is_some() && self.pcm.len() < fmt.bytes(minimum).min(1024 * 1024) {
                return Ok("buffering");
            }
            self.ready = true;
        }
        if self.held {
            return Ok("ready");
        }
        if self.output.is_none() {
            self.output = Some(Output::open(fmt, simulate)?);
            self.last_write = Instant::now();
        }
        if self.pcm.is_empty() {
            if self.last_write.elapsed() > Duration::from_millis(150) {
                self.underruns += 1;
                self.ready = false;
                return Ok("buffering");
            }
        } else {
            let (head, _) = self.pcm.as_slices();
            let n = self
                .output
                .as_mut()
                .unwrap()
                .write(&head[..head.len().min(fmt.bytes(20))])?;
            if n > 0 {
                self.pcm.drain(..n);
                self.last_write = Instant::now();
            } else if self.last_write.elapsed() > Duration::from_secs(5) {
                return Err(Error::Speaker);
            }
        }
        Ok("playing")
    }
}

pub struct Player {
    simulate: bool,
    url: String,
    track: Option<Track>,
    state: &'static str,
    error: Option<Error>,
    finished: bool,
    paused: bool,
    suspension: Option<(&'static str, Instant, bool)>,
}
impl Player {
    pub fn new(simulate: bool) -> Self {
        Self {
            simulate,
            url: String::new(),
            track: None,
            state: "idle",
            error: None,
            finished: false,
            paused: false,
            suspension: None,
        }
    }
    fn start(&mut self, url: String, held: bool) {
        *self = Self::new(self.simulate);
        self.url = url;
        match Track::new(&self.url, held) {
            Ok(t) => {
                self.track = Some(t);
                self.state = "opening";
            }
            Err(e) => self.fail(e),
        }
    }
    fn fail(&mut self, e: Error) {
        eprintln!("playback {}", e.message());
        self.track = None;
        self.error = Some(e);
        self.state = "error";
    }
    pub fn loaded(&self) -> bool {
        self.track.is_some()
    }
    pub fn active(&self) -> bool {
        self.track.is_some() && !self.paused && self.suspension.is_none() && self.state != "ready"
    }
    pub fn pump(&mut self) {
        if !self.active() {
            return;
        }
        match self.track.as_mut().unwrap().tick(self.simulate) {
            Ok("idle") => {
                self.track = None;
                self.state = "idle";
                self.finished = true;
            }
            Ok(state) => self.state = state,
            Err(e) => self.fail(e),
        }
    }
    pub fn diagnostic(&self) -> (&'static str, bool, u32, bool, u32, u32) {
        let t = self.track.as_ref();
        let state = if self.paused || self.suspension.is_some() {
            "suspended"
        } else {
            self.state
        };
        let fmt = t.and_then(|t| t.decoder.format);
        (
            state,
            self.finished,
            t.map_or(0, |t| t.underruns),
            t.is_some_and(|t| t.reconnect),
            fmt.map_or(0, |f| f.rate),
            fmt.map_or(0, |f| f.channels),
        )
    }
    fn status(&self) -> String {
        let t = self.track.as_ref();
        let paused = self.paused || self.suspension.is_some();
        let state = if paused { "suspended" } else { self.state };
        let url = if self.url.is_empty() { "-" } else { &self.url };
        let title = encode(t.map_or("", |t| &t.title));
        let fmt = t.and_then(|t| t.decoder.format).unwrap_or(Format {
            rate: 0,
            channels: 0,
        });
        let buffered = t.map_or(0, |t| t.pcm.len() * 1000 / fmt.bytes(1000).max(1));
        let mode = self.suspension.map_or("-", |s| s.0);
        format!(
            "status state={state} url={url} station=- title={title} rate={} channels={} buffered_ms={buffered} underruns={} reconnect={} finished={} suspended={} mode={mode} error_kind={} error={}",
            fmt.rate,
            fmt.channels,
            t.map_or(0, |t| t.underruns),
            t.is_some_and(|t| t.reconnect) as u8,
            self.finished as u8,
            paused as u8,
            self.error.map_or("-", Error::kind),
            self.error.map_or_else(String::new, Error::message)
        )
    }
    pub fn handle(&mut self, text: &str) -> String {
        if text.len() > 1024 {
            return "err too long".into();
        }
        let (name, arg) = text.trim().split_once(' ').unwrap_or((text.trim(), ""));
        let name = name.to_ascii_lowercase();
        let arg = arg.trim();
        if !arg.is_empty() && !matches!(name.as_str(), "play" | "prepare" | "suspend") {
            return "err argument".into();
        }
        match name.as_str() {
            "ping" => return "ok pong".into(),
            "status" => return self.status(),
            "play" | "prepare" if valid(arg) => self.start(arg.into(), name == "prepare"),
            "stop" | "shutdown" => *self = Self::new(self.simulate),
            "release" => {
                let Some(t) = self.track.as_mut().filter(|t| t.held) else {
                    return "err not prepared".into();
                };
                t.held = false;
                if self.state == "ready" {
                    self.state = "buffering";
                }
            }
            "pause" => {
                if self.track.is_none() && self.suspension.is_none() {
                    return "err not playing".into();
                }
                if let Some(t) = &mut self.track {
                    t.output = None;
                }
                self.paused = true;
            }
            "continue" => {
                if !self.paused {
                    return "err not paused".into();
                }
                self.paused = false;
                self.resume();
            }
            "suspend" => {
                let ms = if arg.is_empty() {
                    0
                } else if let Ok(n) = arg.parse::<u64>() {
                    n
                } else {
                    return "err duration".into();
                };
                if !self.paused && self.suspension.is_none() {
                    let Some(t) = &mut self.track else {
                        return "err not playing".into();
                    };
                    t.output = None;
                    let mode = if t.finite {
                        "file"
                    } else if ms > 3000 || t.decoder.flac {
                        "reopen"
                    } else {
                        "keep"
                    };
                    let held = t.held;
                    if mode == "reopen" {
                        self.track = None;
                    }
                    self.suspension = Some((mode, Instant::now(), held));
                }
            }
            "resume" => {
                if self.paused || self.suspension.is_none() {
                    return "err not suspended".into();
                }
                self.resume();
            }
            _ => return "err invalid command".into(),
        }
        if !self.simulate {
            println!("PLAYER command {name}")
        }
        format!("ok {name}")
    }
    fn resume(&mut self) {
        if let Some((mode, since, held)) = self.suspension.take()
            && (mode == "reopen" || (mode == "keep" && since.elapsed() > Duration::from_secs(3)))
        {
            self.start(self.url.clone(), held);
        }
    }
}
