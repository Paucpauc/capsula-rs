//! Playlist resolution, HLS segment ordering and audio extraction from MPEG-TS.
use super::{
    Error, Result,
    net::{Event, Response, Stream, valid},
};

fn join(base: &str, path: &str) -> Option<String> {
    let path = path.trim().split('#').next()?;
    if path.is_empty() {
        return None;
    }
    if valid(path) {
        return Some(path.into());
    }
    if path.contains("://") {
        return None;
    }
    let (scheme, tail) = base.split_once("://")?;
    if path.starts_with("//") {
        return Some(format!("{scheme}:{path}"));
    }
    let (host, old) = tail.split_once('/').unwrap_or((tail, ""));
    let old = old.split('?').next()?;
    let full = if path.starts_with('/') {
        path.to_owned()
    } else if path.starts_with('?') {
        format!("{old}{path}")
    } else {
        format!("{}/{path}", old.rsplit_once('/').map_or("", |p| p.0))
    };
    let mut pieces = vec![];
    for item in full.split('/') {
        match item {
            "" | "." => {}
            ".." => {
                pieces.pop();
            }
            v => pieces.push(v),
        }
    }
    let url = format!("{scheme}://{host}/{}", pieces.join("/"));
    valid(&url).then_some(url)
}

pub fn open(s: &Stream, url: &str, depth: u8) -> Result<()> {
    if depth > 4 {
        return Err(Error::Format);
    }
    let mut reply = s.get(url)?;
    let base = reply.url.clone();
    let head = reply.prefix(s)?;
    let path = base.split('?').next().unwrap_or("").to_ascii_lowercase();
    let playlist = reply.mime.contains("mpegurl")
        || reply.mime.contains("scpls")
        || [".m3u", ".m3u8", ".pls"]
            .iter()
            .any(|ext| path.ends_with(ext))
        || head.starts_with(b"#EXTM3U")
        || head.starts_with(b"[playlist]")
        || head.starts_with(b"http://")
        || head.starts_with(b"https://");
    if !playlist {
        let live = !reply.finite();
        s.send(Event::File(!live))?;
        if matches!(reply.mime.as_str(), "audio/mp2t" | "video/mp2t")
            || path.ends_with(".ts")
            || (head.first() == Some(&0x47) && head.get(188) == Some(&0x47))
        {
            let mut ts = Transport::default();
            ts.feed(s, &head)?;
            return reply.pump(s, live, |data| ts.feed(s, data));
        }
        if !head.is_empty() {
            s.send(Event::Data(head))?;
        }
        return reply.pump(s, live, |data| s.send(Event::Data(data.to_vec())));
    }
    let text = reply.text(head)?;
    if text.contains("#EXT-X-TARGETDURATION:") || text.contains("#EXT-X-MEDIA-SEQUENCE:") {
        return hls(s, &base, text);
    }
    let mut error = Error::Format;
    for (url, title) in candidates(&base, &text).into_iter().take(8) {
        if !title.is_empty() {
            s.send(Event::Title(title))?;
        }
        match open(s, &url, depth + 1) {
            Ok(()) => return Ok(()),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            // Never append another playlist candidate to an active decoder.
            Err(e) if s.started.get() => return Err(e),
            Err(e) => error = e,
        }
    }
    Err(error)
}

fn candidates(base: &str, text: &str) -> Vec<(String, String)> {
    let pls = text
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("[playlist]");
    let mut list = Vec::new();
    let mut title = "";
    let mut bandwidth = 0;
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        let link = if pls {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if !key.to_ascii_lowercase().starts_with("file") {
                continue;
            }
            let needle = format!("title{}=", &key[4..]);
            title = text
                .lines()
                .find_map(|v| {
                    v.get(..needle.len())
                        .filter(|k| k.eq_ignore_ascii_case(&needle))
                        .map(|_| &v[needle.len()..])
                })
                .unwrap_or("");
            value
        } else if line.starts_with("#EXT-X-MEDIA:") && line.contains("TYPE=AUDIO") {
            let Some((_, v)) = line.split_once("URI=\"") else {
                continue;
            };
            v.split('"').next().unwrap_or("")
        } else if line.starts_with("#EXT-X-STREAM-INF:") {
            bandwidth = line
                .split_once("BANDWIDTH=")
                .and_then(|(_, v)| v.split(',').next()?.parse::<u64>().ok())
                .unwrap_or(1);
            continue;
        } else if line.starts_with("#EXTINF:") {
            title = line.split_once(',').map_or("", |p| p.1);
            continue;
        } else if line.starts_with('#') || line.is_empty() {
            continue;
        } else {
            line
        };
        if let Some(url) = join(base, link) {
            list.push((bandwidth, url, title.trim().to_string()));
            title = "";
            bandwidth = 0;
            if list.len() == 64 {
                break;
            }
        }
    }
    list.sort_by_key(|item| item.0);
    list.into_iter().map(|(_, u, t)| (u, t)).collect()
}

fn hls(s: &Stream, base: &str, mut text: String) -> Result<()> {
    let mut next = None;
    let mut demux = Transport::default();
    let mut idle = 0;
    loop {
        if text.lines().any(|l| {
            l.starts_with("#EXT-X-MAP:")
                || l.starts_with("#EXT-X-BYTERANGE:")
                || (l.starts_with("#EXT-X-KEY:") && !l.contains("METHOD=NONE"))
        }) {
            return Err(Error::Format);
        }
        let vod = text.contains("#EXT-X-ENDLIST");
        let seq = text
            .lines()
            .find_map(|v| {
                v.strip_prefix("#EXT-X-MEDIA-SEQUENCE:")?
                    .trim()
                    .parse::<u64>()
                    .ok()
            })
            .unwrap_or(0);
        let entries: Vec<_> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .take(8192)
            .collect();
        if entries.is_empty() {
            return Err(Error::Format);
        }
        if next.is_none() {
            s.send(Event::File(vod))?;
        }
        let start = next.unwrap_or(if vod {
            seq
        } else {
            seq.saturating_add(entries.len() as u64 - 1)
        });
        let mut progress = false;
        for (index, entry) in entries.iter().enumerate() {
            let current = seq.saturating_add(index as u64);
            if current < start {
                continue;
            }
            let url = join(base, entry).ok_or(Error::Format)?;
            segment(s, s.get(&url)?, &mut demux)?;
            next = Some(current.saturating_add(1));
            progress = true;
        }
        if vod {
            return Ok(());
        }
        idle = if progress { 0 } else { idle + 1 };
        if idle > 30 {
            return Err(Error::Timeout);
        }
        s.delay(1000)?;
        text = s.get(base)?.text(vec![])?;
    }
}

fn segment(s: &Stream, reply: Response, demux: &mut Transport) -> Result<()> {
    let mut ts = None;
    let mut head = Vec::new();
    reply.pump(s, false, |block| {
        if ts.is_none() {
            head.extend_from_slice(block);
            if head.len() < 188 {
                return Ok(());
            }
            ts = Some(head[0] == 0x47);
            if ts == Some(false) && head.starts_with(b"ID3") {
                let len = crate::tags::size(&head).ok_or(Error::Format)?;
                if len > 65536 {
                    return Err(Error::Format);
                }
                if len > head.len() {
                    ts = None;
                    return Ok(());
                }
                if let Some(name) = crate::tags::id3(&head[..len]) {
                    s.send(Event::Title(name))?;
                }
                head.drain(..len);
            }
            if ts == Some(true) {
                demux.feed(s, &head)
            } else {
                s.send(Event::Data(std::mem::take(&mut head)))
            }
        } else if ts == Some(true) {
            demux.feed(s, block)
        } else {
            s.send(Event::Data(block.to_vec()))
        }
    })?;
    if ts.is_none() && !head.is_empty() {
        s.send(Event::Data(head))?;
    }
    Ok(())
}

// MPEG audio PES streams use ids 0xc0..0xdf. Remember the first audio PID,
// strip adaptation and PES headers and ignore video and unrelated PIDs.
#[derive(Default)]
struct Transport {
    pending: Vec<u8>,
    pid: Option<u16>,
    remaining: Option<usize>,
}
impl Transport {
    fn feed(&mut self, s: &Stream, bytes: &[u8]) -> Result<()> {
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::with_capacity(bytes.len());
        let mut chunks = self.pending.chunks_exact(188);
        for p in &mut chunks {
            if p[0] != 0x47 {
                return Err(Error::Format);
            }
            if p[3] & 0xd0 != 0x10 || p[1] & 0x80 != 0 {
                continue;
            }
            let pid = u16::from_be_bytes([p[1] & 31, p[2]]);
            let offset = if p[3] & 32 != 0 { 5 + p[4] as usize } else { 4 };
            let Some(mut body) = p.get(offset..) else {
                continue;
            };
            if p[1] & 64 != 0 {
                if body.len() < 9
                    || !body.starts_with(&[0, 0, 1])
                    || !(0xc0..=0xdf).contains(&body[3])
                {
                    continue;
                }
                self.pid.get_or_insert(pid);
                if self.pid != Some(pid) {
                    continue;
                }
                let skip = 9 + body[8] as usize;
                let size = u16::from_be_bytes([body[4], body[5]]) as usize;
                self.remaining = (size > 0).then(|| (size + 6).saturating_sub(skip));
                body = body.get(skip..).ok_or(Error::Format)?;
            }
            if self.pid == Some(pid) {
                let take = self.remaining.unwrap_or(body.len()).min(body.len());
                out.extend_from_slice(&body[..take]);
                if let Some(n) = &mut self.remaining {
                    *n -= take;
                }
            }
        }
        let tail = chunks.remainder().len();
        self.pending.drain(..self.pending.len() - tail);
        if !out.is_empty() {
            s.send(Event::Data(out))?;
        }
        Ok(())
    }
}

#[test]
fn lists() {
    let base = "https://example.test/path/list.m3u";
    assert_eq!(
        join(base, "../t?a=b").as_deref(),
        Some("https://example.test/t?a=b")
    );
    assert_eq!(
        candidates(base, "[playlist]\nFile1=stream\nTitle1=Test")[0].1,
        "Test"
    );
    assert_eq!(
        candidates(
            base,
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=500\nbig\n#EXT-X-STREAM-INF:BANDWIDTH=200\nsmall"
        )[0]
        .0,
        "https://example.test/path/small"
    );
}
