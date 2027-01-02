//! My Wave for the paired account. Keep the Go client's private on-device state compatible.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const ROOT: &str = "/home/yawave";
const TOKEN: &str = "/home/yawave/token";
const STATE: &str = "/home/yawave/wave.state";
const API: &str = "https://api.music.yandex.net";
const LIMIT: usize = 30;
static BUSY: Mutex<()> = Mutex::new(());

fn valid_token(bytes: &[u8]) -> bool {
    (1..=8192).contains(&bytes.len()) && bytes.iter().all(u8::is_ascii_graphic)
}
pub fn import() -> io::Result<()> {
    let mut bytes = vec![];
    io::stdin().take(8193).read_to_end(&mut bytes)?;
    save_token(&bytes)
}
pub fn configured() -> bool {
    token(Path::new(TOKEN)).is_some()
}
pub fn save_token(bytes: &[u8]) -> io::Result<()> {
    let _guard = BUSY.try_lock().map_err(|_| io::Error::other("busy"))?;
    if !valid_token(bytes) {
        return Err(io::Error::other("invalid token"));
    }
    if !Path::new(ROOT).exists() {
        fs::DirBuilder::new().mode(0o700).create(ROOT)?;
    }
    if Path::new(STATE).exists() {
        fs::remove_file(STATE)?;
    }
    store::atomic(Path::new(TOKEN), bytes)
}
fn token(path: &Path) -> Option<String> {
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() || m.mode() & 0o077 != 0 || m.len() > 8192 {
        return None;
    }
    let mut text = String::new();
    f.take(8193).read_to_string(&mut text).ok()?;
    let t = text.trim();
    valid_token(t.as_bytes()).then(|| t.into())
}

#[derive(Clone, Serialize, Deserialize)]
struct Song {
    id: String,
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cover: Option<String>,
}
fn cover(track: &Value) -> Option<String> {
    [&track["coverUri"], &track["albums"][0]["coverUri"]]
        .into_iter()
        .find_map(|v| {
            let raw = v.as_str()?;
            let path = raw
                .strip_prefix("https://")
                .or_else(|| raw.strip_prefix("//"))
                .unwrap_or(raw);
            // Desktop clients receive a separate Music CDN hostname.
            let (host, path) = path.split_once('/')?;
            if !matches!(
                host,
                "avatars.yandex.net" | "music-avatars.music.yandex.net"
            ) {
                return None;
            }
            let path = path.replace("%%", "600x600");
            if path.is_empty()
                || path.len() > 512
                || !path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b))
            {
                return None;
            }
            Some(format!("https://{host}/{path}"))
        })
}
impl Song {
    fn key(&self) -> &str {
        self.id.split(':').next().unwrap_or_default()
    }
    fn track(&self, url: String) -> media::Track {
        media::Track {
            url,
            title: self.title.clone(),
            artist: self.artist.clone(),
            station: None,
            cover: self.cover.clone(),
        }
    }
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Queue {
    #[serde(rename = "radioSessionId", skip_serializing_if = "String::is_empty")]
    session: String,
    recent: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    previous: Vec<Song>,
    pos: usize,
    tracks: Vec<Song>,
}
impl Queue {
    fn load() -> Option<Self> {
        let mut bytes = vec![];
        fs::File::open(STATE)
            .ok()?
            .take((1 << 20) + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > 1 << 20 {
            return None;
        }
        let q: Self = serde_json::from_slice(&bytes).ok()?;
        (q.pos <= q.tracks.len() && q.tracks.len() <= LIMIT).then_some(q)
    }
    fn current(&self) -> Option<&Song> {
        self.tracks.get(self.pos.checked_sub(1)?)
    }
    fn restore(&self, url: &str) -> Option<media::Track> {
        let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
        if !host.ends_with(".strm.yandex.net") {
            return None;
        }
        // Previous can play an earlier item while pos stays at the furthest
        // resolved track. It can also cross the boundary between Wave batches.
        let played = self.tracks.get(..self.pos)?;
        let matches = |key: &str| {
            !key.is_empty() && path.split(|c: char| !c.is_ascii_digit()).any(|v| v == key)
        };
        if let Some(song) = played
            .iter()
            .rev()
            .chain(self.previous.iter().rev())
            .find(|s| matches(s.key()))
        {
            return Some(song.track(url.into()));
        }
        // Older queue files retained IDs only. Keep playback controls working
        // without attributing the current queue item's metadata to this song.
        self.recent
            .iter()
            .any(|id| matches(id.split(':').next().unwrap_or_default()))
            .then(|| media::Track {
                url: url.into(),
                ..Default::default()
            })
    }
    fn refill(
        &self,
        fresh: bool,
        mut request: impl FnMut(&str, &Value) -> Result<Value, Error>,
    ) -> Result<Self, Error> {
        let mut session = if fresh { "" } else { &self.session };
        let mut recent = Vec::new();
        if !fresh {
            recent.extend(self.recent.iter().cloned());
            recent.extend(self.tracks.iter().map(|t| t.id.clone()));
            recent.drain(..recent.len().saturating_sub(LIMIT));
        }
        let data = loop {
            let (endpoint, mut body) = if session.is_empty() {
                (
                    "new".into(),
                    json!({"seeds":["user:onyourwave"],"includeTracksInResponse":true}),
                )
            } else {
                (
                    format!("{}/tracks", escape(session)),
                    json!({"feedbacks":[]}),
                )
            };
            if !recent.is_empty() {
                body["queue"] = json!(recent);
            }
            match request(&endpoint, &body) {
                Ok(v)
                    if v["unknownSession"] != true
                        && !(v["terminated"] == true
                            && v["sequence"].as_array().is_none_or(Vec::is_empty)) =>
                {
                    break v;
                }
                Err(Error::Failed) => return Err(Error::Failed),
                _ if !session.is_empty() => session = "",
                _ => return Err(Error::Ended),
            }
        };
        let mut q = Self {
            recent,
            ..Default::default()
        };
        if !fresh {
            q.previous = self
                .previous
                .iter()
                .chain(&self.tracks)
                .rev()
                .take(10)
                .cloned()
                .collect();
            q.previous.reverse();
        }
        if data["terminated"] != true {
            q.session = data["radioSessionId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(session)
                .into();
        }
        let last = self.current().map(Song::key);
        let mut repeat = None;
        let mut seen = std::collections::HashSet::new();
        for entry in data["sequence"].as_array().ok_or(Error::Failed)? {
            let t = &entry["track"];
            let id = string(&t["id"]);
            let title = string(&t["title"]);
            let key = id.split(':').next().unwrap_or_default();
            if key.is_empty() || title.is_empty() || !seen.insert(key) {
                continue;
            }
            let song = Song {
                id: id.into(),
                title: title.into(),
                cover: cover(t),
                artist: string(&t["artists"][0]["name"]).into(),
            };
            if Some(key) == last {
                repeat = Some(song)
            } else {
                q.tracks.push(song)
            }
            if seen.len() == LIMIT {
                break;
            }
        }
        if seen.is_empty() {
            return Err(Error::Failed);
        }
        let mut random = [0u8; LIMIT * 2];
        SystemRandom::new()
            .fill(&mut random)
            .map_err(|_| Error::Failed)?;
        for i in 1..q.tracks.len() {
            let j = u16::from_le_bytes([random[i * 2], random[i * 2 + 1]]) as usize;
            q.tracks.swap(i, j % (i + 1));
        }
        q.tracks.extend(repeat);
        Ok(q)
    }
    fn advance(&mut self, mut resolve: impl FnMut(&str) -> Option<String>) -> Option<media::Track> {
        for _ in 0..4 {
            let song = self.tracks.get(self.pos)?;
            self.pos += 1;
            if let Some(url) = resolve(&song.id).filter(|u| valid_url(u)) {
                return Some(song.track(url));
            }
        }
        None
    }
}
pub fn restore(url: &str) -> Option<media::Track> {
    Queue::load()?.restore(url)
}
fn valid_url(url: &str) -> bool {
    url.starts_with("https://")
        && url.len() <= 1019
        && !url.contains(|c: char| c.is_control() || c.is_whitespace())
}
fn escape(text: &str) -> String {
    utf8_percent_encode(text, NON_ALPHANUMERIC).to_string()
}
#[derive(Debug)]
enum Error {
    Ended,
    Failed,
}
const CLIENT: &str = "YandexMusicDesktopAppWindows/5.95.0";
const SIGN_KEY: &str = "kzqU4XhfCaY6B6JTHODeq5";
const SALT: &str = "XGRlBW9FXlekgbPrRHuSiA";
struct Client {
    http: ureq::Agent,
    auth: String,
}
fn response(mut r: ureq::http::Response<ureq::Body>) -> Result<Vec<u8>, Error> {
    match r.status().as_u16() {
        200 => r
            .body_mut()
            .with_config()
            .limit(4 << 20)
            .read_to_vec()
            .map_err(|_| Error::Failed),
        404 | 410 => Err(Error::Ended),
        _ => Err(Error::Failed),
    }
}
fn file_info(id: &str, ts: u64) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, SIGN_KEY.as_bytes());
    let mac = hmac::sign(&key, format!("{ts}{id}hqmp3raw").as_bytes());
    let sig = STANDARD_NO_PAD.encode(mac.as_ref());
    format!(
        "/resources/v2/file-info?ts={ts}&trackId={}&quality=hq&codecs=mp3&transports=raw&sign={}",
        escape(id),
        escape(&sig)
    )
}
fn direct(v: &Value) -> Option<String> {
    let info = v.get("result").filter(|x| !x.is_null()).unwrap_or(v);
    if info["transport"] == "encraw" {
        return None;
    }
    info["url"]
        .as_str()
        .into_iter()
        .chain(
            info["urls"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        )
        .find(|u| valid_url(u))
        .map(String::from)
}
#[derive(Deserialize)]
struct Location {
    host: String,
    path: String,
    ts: String,
    s: String,
}
fn legacy(xml: &[u8]) -> Option<String> {
    let d: Location = quick_xml::de::from_reader(xml).ok()?;
    if d.host.is_empty()
        || !d
            .host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
        || d.ts.is_empty()
    {
        return None;
    }
    let hash = md5::compute(format!("{SALT}{}{}", d.path.strip_prefix('/')?, d.s));
    Some(format!(
        "https://{}/get-mp3/{hash:x}/{}{}",
        d.host, d.ts, d.path
    ))
}
impl Client {
    fn batch(&self, endpoint: &str, body: &Value) -> Result<Value, Error> {
        let r = self
            .http
            .post(format!("{API}/rotor/session/{endpoint}"))
            .header("Authorization", &self.auth)
            .header("Content-Type", "application/json")
            .send(body.to_string().as_bytes())
            .map_err(|_| Error::Failed)?;
        let mut data: Value = serde_json::from_slice(&response(r)?).map_err(|_| Error::Failed)?;
        Ok(data.get_mut("result").ok_or(Error::Failed)?.take())
    }
    fn get(&self, path: &str) -> Option<Value> {
        let r = self
            .http
            .get(format!("{API}{path}"))
            .header("Authorization", &self.auth)
            .header("X-Yandex-Music-Client", CLIENT)
            .call()
            .ok()?;
        serde_json::from_slice(&response(r).ok()?).ok()
    }
    fn resolve(&self, id: &str) -> Option<String> {
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        if let Some(url) = self.get(&file_info(id, ts)).as_ref().and_then(direct) {
            return Some(url);
        }
        let data = self.get(&format!("/tracks/{}/download-info", escape(id)))?;
        data["result"]
            .as_array()?
            .iter()
            .filter(|v| v["preview"] != true)
            .find_map(|v| {
                let url = v["downloadInfoUrl"].as_str()?;
                // Never forward OAuth credentials to the XML host.
                let r = self.http.get(url).call().ok()?;
                legacy(&response(r).ok()?)
            })
    }
}
fn client(timeout: u64) -> Option<Client> {
    Some(Client {
        auth: format!("OAuth {}", token(Path::new(TOKEN))?),
        http: ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(secs(timeout)))
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into(),
    })
}
// Older on-device queues contain the track ID but no artwork.
fn artwork(id: &str) -> Option<String> {
    let data = client(3)?.get(&format!("/tracks/{}", escape(id)))?;
    cover(&data["result"][0])
}
pub fn saved_cover(track: &media::Track) -> Option<String> {
    let queue = Queue::load()?;
    let song = queue.tracks.iter().chain(&queue.previous).find(|s| {
        s.title == track.title
            && s.artist == track.artist
            && !s.key().is_empty()
            && track
                .url
                .split(|c: char| !c.is_ascii_digit())
                .any(|v| v == s.key())
    })?;
    artwork(song.key())
}
pub enum Mode {
    Play,
    Next,
}
pub fn track(mode: Mode) -> Option<media::Track> {
    let _guard = BUSY.try_lock().ok()?;
    let client = client(15)?;
    let mut q = Queue::load().unwrap_or_default();
    let fresh = matches!(mode, Mode::Play);
    if fresh || q.pos == q.tracks.len() {
        q = q
            .refill(fresh, |endpoint, body| client.batch(endpoint, body))
            .ok()?;
    }
    let mut result = q.advance(|id| client.resolve(id));
    if let Some(t) = result.as_mut()
        && t.cover.is_none()
        && let Some(song) = q.current()
        && let Some(image) = artwork(song.key())
    {
        t.cover = Some(image.clone());
        q.tracks[q.pos - 1].cover = Some(image);
    }
    // Persist skipped entries too, so a bad batch cannot stall every retry.
    store::atomic(Path::new(STATE), &serde_json::to_vec(&q).ok()?).ok()?;
    result
}

pub fn check() -> io::Result<()> {
    if token(Path::new(TOKEN)).is_none() {
        return Err(io::Error::other("missing or invalid private Wave token"));
    }
    match Queue::load() {
        Some(q) => println!("Wave token readable, queue {}/{}", q.pos, q.tracks.len()),
        None if !Path::new(STATE).exists() => println!("Wave token readable, no saved queue"),
        None => return Err(io::Error::other("invalid Wave queue")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn saved() -> Queue {
        serde_json::from_value(
            json!({"radioSessionId":"s/1","pos":1,"tracks":[{"id":"123:456","title":"Current"}]}),
        )
        .unwrap()
    }
    #[test]
    fn restore_go_state_only_for_matching_track() {
        let mut q = saved();
        let url = "https://node.strm.yandex.net/path/123.99";
        assert_eq!(q.restore(url).unwrap().title, "Current");
        assert!(q.restore("https://other.example/123").is_none());
        assert!(
            q.restore("https://node.strm.yandex.net/path/1234")
                .is_none()
        );
        q.pos = 0;
        assert!(q.restore(url).is_none());
        q.pos = 2;
        assert!(q.restore(url).is_none());
    }
    #[test]
    fn restore_after_previous_across_batches() {
        let url = "https://node.strm.yandex.net/123.xyz";
        let mut q = saved()
            .refill(false, |_, _| {
                Ok(json!({"sequence":[{"track":{"id":"43","title":"Later"}}]}))
            })
            .unwrap();
        assert_eq!(q.restore(url).unwrap().title, "Current");
        assert!(q.restore("https://node.strm.yandex.net/43").is_none());
        q.previous.clear();
        assert!(q.restore(url).unwrap().title.is_empty());
        assert!(q.restore("https://other.example/123").is_none());
    }
    #[test]
    fn continue_and_skip_duplicates() {
        let mut q=saved().refill(false,|path,body|{
            assert_eq!(path,"s%2F1/tracks");
            assert_eq!(*body,json!({"feedbacks":[],"queue":["123:456"]}));
            Ok(json!({"sequence":[{"track":{"id":"123:5","title":"Repeat"}},{"track":{"id":"123:6","title":"Duplicate"}},{"track":{"id":"2","title":"Next","artists":[{"name":"Artist"}]}}]}))
        }).unwrap();
        assert_eq!(q.tracks.len(), 2);
        assert_eq!(q.tracks[0].artist, "Artist");
        let t = q
            .advance(|id| (id == "123:5").then(|| "https://example.org/test".into()))
            .unwrap();
        assert_eq!(t.title, "Repeat");
        let state = serde_json::to_value(q).unwrap();
        assert_eq!(state["radioSessionId"], "s/1");
        assert_eq!(state["pos"], 2);
        assert!(!state.to_string().contains("https://"));
    }
    #[test]
    fn renew_only_expired_sessions() {
        let mut n = 0;
        let q = saved()
            .refill(false, |path, body| {
                n += 1;
                if n == 1 {
                    return Err(Error::Ended);
                }
                assert_eq!(path, "new");
                assert_eq!(body["queue"], json!(["123:456"]));
                Ok(json!({"radioSessionId":"new","sequence":[{"track":{"id":"7","title":"Next"}}]}))
            })
            .unwrap();
        assert_eq!(q.session, "new");
        assert_eq!(n, 2);
        assert!(
            q.refill(false, |_, _| {
                n += 1;
                Err(Error::Failed)
            })
            .is_err()
        );
        assert_eq!(n, 3);
    }
    #[test]
    fn fresh_batch_and_skip_limit() {
        let mut q = saved()
            .refill(true, |path, body| {
                assert_eq!(path, "new");
                assert_eq!(
                    *body,
                    json!({"seeds":["user:onyourwave"],"includeTracksInResponse":true})
                );
                let tracks: Vec<_> = (1..40)
                    .map(|i| json!({"track":{"id":i.to_string(),"title":"Test"}}))
                    .collect();
                Ok(json!({"sequence":tracks}))
            })
            .unwrap();
        assert_eq!(q.tracks.len(), LIMIT);
        assert!(q.advance(|_| Some("http://invalid".into())).is_none());
        assert_eq!(q.pos, 4);
    }
    #[test]
    fn api_variants() {
        let link = "https://example.org/test";
        assert_eq!(
            direct(&json!({"result":{"urls":[link]}})).as_deref(),
            Some(link)
        );
        assert_eq!(direct(&json!({"url":link})).as_deref(), Some(link));
        assert!(direct(&json!({"transport":"encraw","url":link})).is_none());
        let xml =
            b"<response><host>cdn.example</host><path>/x</path><ts>123</ts><s>abc</s></response>";
        assert!(legacy(xml).unwrap().ends_with("/123/x"));
        assert!(legacy(b"<response/>").is_none());
        let url = file_info("11:22", 1700000000);
        let raw = percent_encoding::percent_decode_str(url.split_once("&sign=").unwrap().1)
            .collect::<Vec<_>>();
        assert_eq!(STANDARD_NO_PAD.decode(raw).unwrap().len(), 32);
    }
    #[test]
    fn private_token_only() {
        use std::os::unix::fs::PermissionsExt;
        assert!(!valid_token(b""));
        assert!(!valid_token(b"two words"));
        assert!(!valid_token(&[b'a'; 8193]));
        let path = std::env::temp_dir().join(format!("wave-token-{}", std::process::id()));
        store::atomic(&path, b"fake").unwrap();
        assert_eq!(token(&path).as_deref(), Some("fake"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(token(&path).is_none());
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn cover_survives_queue_and_restoration() {
    let mut q = Queue::default()
        .refill(true, |_, _| {
            Ok(json!({"sequence":[{"track":{
                "id":"123","title":"Track","coverUri":"avatars.yandex.net/get-music-content/1/%%",
                "albums":[{"coverUri":"avatars.yandex.net/get-music-content/2/%%"}]
            }}]}))
        })
        .unwrap();
    let url = "https://node.strm.yandex.net/123.mp3";
    let t = q.advance(|_| Some(url.into())).unwrap();
    assert_eq!(
        t.cover.as_deref(),
        Some("https://avatars.yandex.net/get-music-content/1/600x600")
    );
    let saved: Queue = serde_json::from_slice(&serde_json::to_vec(&q).unwrap()).unwrap();
    assert_eq!(saved.restore(url).unwrap().cover, t.cover);
    assert_eq!(
        cover(&json!({"albums":[{"coverUri":"https://avatars.yandex.net/album/%%"}]})).as_deref(),
        Some("https://avatars.yandex.net/album/600x600")
    );
    assert_eq!(
        cover(&json!({"coverUri":"music-avatars.music.yandex.net/get-music-content/1/album-2/%%"}))
            .as_deref(),
        Some("https://music-avatars.music.yandex.net/get-music-content/1/album-2/600x600")
    );
    for invalid in [
        "music-avatars.music.yandex.net.example.org/art/%%",
        "https://example.org/%%",
        "avatars.yandex.net@example.org/x",
        "avatars.yandex.net/a?key=b",
    ] {
        assert!(cover(&json!({"coverUri":invalid})).is_none());
    }
}
