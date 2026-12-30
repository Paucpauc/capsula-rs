//! Stream HTTP bodies into a bounded channel. A slow server never owns the UDP loop.
use crate::{Error, Result, media};
use std::io::{self, Read};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc::{Receiver, SyncSender, sync_channel},
};
use std::time::Duration;
use ureq::{Agent, ResponseExt};

pub enum Event {
    File(bool),
    Data(Vec<u8>),
    Title(String),
    Retry(bool),
    End,
    Failed(Error),
}

pub struct Source {
    pub events: Receiver<Event>,
    cancel: Arc<AtomicBool>,
}
impl Drop for Source {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub struct Stream {
    pub started: std::cell::Cell<bool>,
    agent: Agent,
    tx: SyncSender<Event>,
    cancel: Arc<AtomicBool>,
}
static READERS: AtomicUsize = AtomicUsize::new(0);
struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        READERS.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Source {
    pub fn start(url: String) -> Result<Self> {
        // Replaced requests may still be waiting on DNS or TLS until the timeout.
        let count = READERS.fetch_add(1, Ordering::Relaxed);
        let slot = Slot;
        if count >= 4 {
            return Err(Error::Network);
        }
        let (tx, events) = sync_channel(12);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        std::thread::Builder::new()
            .name("audio-http".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let _slot = slot;
                let timeout = Some(Duration::from_secs(5));
                let agent = Agent::config_builder()
                    .proxy(None)
                    .http_status_as_error(false)
                    .timeout_connect(timeout)
                    .timeout_resolve(timeout)
                    .timeout_recv_response(timeout)
                    .timeout_per_read(timeout)
                    .timeout_per_write(timeout)
                    .max_redirects(5)
                    .max_idle_connections(1)
                    .user_agent("micro_player/0.15")
                    .build()
                    .into();
                let stream = Stream {
                    started: Default::default(),
                    agent,
                    tx,
                    cancel: worker_cancel,
                };
                let result = media::open(&stream, &url, 0);
                let _ = stream.send(match result {
                    Ok(()) => Event::End,
                    Err(e) => Event::Failed(e),
                });
            })
            .map_err(|_| Error::Network)?;
        Ok(Self { events, cancel })
    }
}

impl Stream {
    pub fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
    pub fn send(&self, event: Event) -> Result<()> {
        self.check()?;
        if matches!(event, Event::Data(_)) {
            self.started.set(true);
        }
        self.tx.send(event).map_err(|_| Error::Cancelled)
    }
    pub fn delay(&self, ms: u64) -> Result<()> {
        for _ in 0..ms.div_ceil(50) {
            self.check()?;
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
    pub fn get(&self, url: &str) -> Result<Response> {
        self.request(url, None)
    }
    fn request(&self, url: &str, resume: Option<(u64, u64, Option<&str>)>) -> Result<Response> {
        self.check()?;
        if !valid(url) {
            return Err(Error::Format);
        }
        let mut req = self
            .agent
            .get(url)
            .header("Icy-MetaData", "1")
            .header("Accept-Encoding", "identity");
        if let Some((offset, _, etag)) = resume {
            req = req.header("Range", format!("bytes={offset}-"));
            if let Some(tag) = etag {
                req = req.header("If-Range", tag);
            }
        }
        let reply = req.call().map_err(|e| match e {
            ureq::Error::Timeout(_) => Error::Timeout,
            _ => Error::Network,
        })?;
        let code = reply.status().as_u16();
        if !matches!(code, 200 | 206) {
            return Err(Error::Http(code));
        }
        let header = |name: &str| reply.headers().get(name)?.to_str().ok();
        let mut length = header("content-length").and_then(|s| s.parse::<u64>().ok());
        let etag = header("etag").map(str::to_owned);
        if let Some((offset, total, original)) = resume {
            if code != 206
                || !range_ok(header("content-range").unwrap_or(""), offset, total)
                || length.is_some_and(|n| n != total - offset)
                || original.zip(etag.as_deref()).is_some_and(|(a, b)| a != b)
            {
                return Err(Error::BadRange);
            }
            length = Some(total - offset);
        }
        let interval = header("icy-metaint")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let url = reply.get_uri().to_string();
        let mime = header("content-type")
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        Ok(Response {
            url,
            mime,
            length,
            etag,
            interval,
            left: interval,
            probed: 0,
            body: reply.into_body().into_reader(),
        })
    }
}

pub fn valid(url: &str) -> bool {
    url.len() <= 8192
        && (url.starts_with("http://") || url.starts_with("https://"))
        && !url.bytes().any(|c| c <= 32 || c == 127)
}

fn range_ok(header: &str, offset: u64, total: u64) -> bool {
    let Some((range, size)) = header
        .strip_prefix("bytes ")
        .and_then(|h| h.split_once('/'))
    else {
        return false;
    };
    let Some((start, end)) = range.split_once('-') else {
        return false;
    };
    start.parse() == Ok(offset) && end.parse() == Ok(total - 1) && size.parse() == Ok(total)
}

pub struct Response {
    pub url: String,
    pub mime: String,
    length: Option<u64>,
    etag: Option<String>,
    interval: usize,
    left: usize,
    probed: u64,
    body: ureq::BodyReader<'static>,
}
impl Response {
    pub fn finite(&self) -> bool {
        self.length.is_some() && self.interval == 0
    }
    pub fn prefix(&mut self, s: &Stream) -> Result<Vec<u8>> {
        let mut block = [0; 512];
        let n = self.audio(s, &mut block)?;
        self.probed = n as u64;
        Ok(block[..n].to_vec())
    }
    pub fn text(self, prefix: Vec<u8>) -> Result<String> {
        let mut data = prefix;
        self.body
            .take(1024 * 1024 + 1)
            .read_to_end(&mut data)
            .map_err(|_| Error::Network)?;
        if data.len() > 1024 * 1024 {
            return Err(Error::Format);
        }
        Ok(String::from_utf8_lossy(&data).into_owned())
    }
    fn audio(&mut self, s: &Stream, out: &mut [u8]) -> Result<usize> {
        let mut limit = out.len();
        if self.interval > 0 {
            if self.left == 0 {
                let mut n = [0];
                self.body.read_exact(&mut n).map_err(|_| Error::Network)?;
                let mut meta = vec![0; n[0] as usize * 16];
                self.body
                    .read_exact(&mut meta)
                    .map_err(|_| Error::Network)?;
                if let Some((_, rest)) = String::from_utf8_lossy(&meta).split_once("StreamTitle='")
                    && let Some((title, _)) = rest.split_once("';")
                    && !title.is_empty()
                {
                    s.send(Event::Title(title.to_owned()))?;
                }
                self.left = self.interval;
            }
            limit = limit.min(self.left);
        }
        let n = self
            .body
            .read(&mut out[..limit])
            .map_err(|e| match e.kind() {
                io::ErrorKind::TimedOut => Error::Timeout,
                _ => Error::Network,
            })?;
        if self.interval > 0 {
            self.left -= n;
        }
        Ok(n)
    }

    // Preserve the encoded byte offset across a dropped file connection. Live
    // sources reconnect at the live edge, never with a stale Range request.
    pub fn pump(
        mut self,
        s: &Stream,
        live: bool,
        mut feed: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let url = self.url.clone();
        let length = self.length;
        let etag = self.etag.clone();
        let mut offset = self.probed;
        let mut retries = 0;
        let mut block = [0; 4096];
        loop {
            s.check()?;
            let failure = match self.audio(s, &mut block) {
                Ok(0) if !live && length.is_none_or(|n| n == offset) => return Ok(()),
                Ok(0) => Error::Network,
                Ok(n) => {
                    offset += n as u64;
                    feed(&block[..n])?;
                    retries = 0;
                    if !live && Some(offset) == length {
                        return Ok(());
                    }
                    continue;
                }
                Err(e) => e,
            };
            if !live && length.is_none() {
                return Err(failure);
            }
            s.send(Event::Retry(true))?;
            loop {
                if retries >= 5 {
                    return Err(failure);
                }
                s.delay((500u64 << retries).min(5000))?;
                retries += 1;
                let resume = if live || offset == 0 {
                    None
                } else {
                    length.map(|n| (offset, n, etag.as_deref()))
                };
                match s.request(&url, resume) {
                    Ok(reply) => {
                        self = reply;
                        break;
                    }
                    Err(Error::Network | Error::Timeout) => continue,
                    Err(e) => return Err(e),
                }
            }
            s.send(Event::Retry(false))?;
        }
    }
}

#[test]
fn exact_range() {
    assert!(range_ok("bytes 3-5/6", 3, 6));
    for v in ["bytes 1-5/6", "bytes 3-6/7", "bytes 3-4/6", "bytes */6", ""] {
        assert!(!range_ok(v, 3, 6));
    }
}
