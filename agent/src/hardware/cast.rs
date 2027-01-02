use super::*;
use std::{
    io::{BufRead, BufReader},
    sync::Mutex,
};
struct Session {
    child: Child,
    last: Value,
    level: i32,
}
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn direct(track: &media::Track, level: i32) -> Option<Value> {
    let url = &track.url;
    if !radio::valid_url(url) || url.split('/').nth(2)?.contains('@') {
        return None;
    }
    let (title, mime, live) = if let Some(station) = &track.station {
        // Plain playlists and private station links stay on the local player.
        if url.contains(['?', '#']) {
            return None;
        }
        let lower = url.to_ascii_lowercase();
        let mime = match lower.rsplit('.').next()? {
            "m3u" | "pls" | "asx" | "ogg" => return None,
            "m3u8" => "application/x-mpegURL",
            "aac" | "aacp" => "audio/aac",
            "flac" => "audio/flac",
            _ => "audio/mpeg",
        };
        (&station.name, mime, true)
    } else {
        let host = url.strip_prefix("https://")?.split_once('/')?.0;
        if !host.ends_with(".strm.yandex.net") {
            return None;
        }
        (&track.title, "audio/mpeg", false)
    };
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Some(
        json!({"title":clean(&json!(title)).unwrap_or_else(||"Капсула".into()),
        "artist":clean(&json!(track.artist)).unwrap_or_default(),"cover":track.cover,
        "url":url,"mime":mime,"live":live,"seq":seq,"volume":level,"status":"playing"}),
    )
}

fn resume_local(data: &Value) {
    if let Some(url) = data["url"].as_str() {
        local_player(&format!("play {url}"));
        if data["status"] == "paused" {
            local_player("pause");
        }
    }
}

impl Session {
    fn send(&mut self, next: Value) -> bool {
        if publish(&mut self.child, &next).is_err() {
            return false;
        }
        self.last = next;
        true
    }
}
pub fn play(track: &media::Track) -> bool {
    let mut guard = SESSION.lock().unwrap();
    let Some(s) = guard.as_mut() else {
        return false;
    };
    if let Some(next) = direct(track, s.level)
        && s.send(next)
    {
        local_player("stop");
        return true;
    }
    if s.last["url"].is_string() {
        s.send(json!({"status":"playing","title":track.station.as_ref().map_or("Капсула",|s|s.name.as_str())}));
    } else {
        s.last = Value::Null;
    }
    false
}
pub fn control(cmd: &str) -> Option<String> {
    let mut guard = SESSION.lock().unwrap();
    let s = guard.as_mut()?;
    let url = s.last["url"].as_str()?;
    let mut next = s.last.clone();
    match cmd {
        "status" => {
            let state = if next["status"] == "paused" {
                "suspended"
            } else {
                "playing"
            };
            return Some(format!("status state={state} url={url}"));
        }
        "pause" => next["status"] = json!("paused"),
        "continue" => next["status"] = json!("playing"),
        "stop" => next = json!({"status":"idle","title":"Капсула"}),
        _ => return None,
    }
    Some(if s.send(next) {
        format!("ok {cmd}")
    } else {
        "err cast".into()
    })
}
pub fn volume(n: i32) {
    if let Some(s) = SESSION.lock().unwrap().as_mut() {
        s.level = n;
        if s.last["url"].is_string() {
            let mut data = s.last.clone();
            data["volume"] = json!(n);
            s.send(data);
        }
    }
}
pub fn relay(seq: u64) {
    if let Some(s) = SESSION.lock().unwrap().as_mut()
        && s.last["seq"] == seq
    {
        eprintln!("Cast direct playback unavailable, switching to relay");
        resume_local(&s.last);
        let mut data = s.last.clone();
        for k in ["url", "seq", "live", "mime", "volume"] {
            data.as_object_mut().unwrap().remove(k);
        }
        s.send(data);
    }
}

fn clean(value: &Value) -> Option<String> {
    let s = string(value).trim();
    if s.is_empty() || s.contains("://") {
        return None;
    }
    Some(s.chars().filter(|c| !c.is_control()).take(200).collect())
}

// Only send display fields. Player URLs may contain credentials.
fn metadata(info: &Value) -> Option<Value> {
    if info["status"] != "playing" {
        return None;
    }
    let station = clean(&info["station"]);
    let title = clean(&info["title"]).or_else(|| clean(&info["display_title"]));
    let (title, artist) = match title {
        Some(t) => (t, clean(&info["artist"]).or(station)),
        None => (station?, None),
    };
    Some(json!({"title":title,"artist":artist.unwrap_or_default()}))
}

fn publish(child: &mut Child, data: &Value) -> io::Result<()> {
    let pipe = child.stdin.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
    writeln!(pipe, "{data}")
}

// Called in the existing background media worker, never on the capture thread.
pub fn update(track: Option<&media::Track>, phone_playing: bool) {
    if SESSION
        .lock()
        .unwrap()
        .as_ref()
        .is_none_or(|s| s.last["url"].is_string())
    {
        return;
    }
    let info = if phone_playing {
        phone::info()
    } else {
        player("status").map(|s| media::describe(&s, track))
    };
    if let Some(info) = info
        && matches!(string(&info["status"]), "playing" | "paused" | "idle")
        && let next = update_message(&info)
        && let Some(session) = SESSION.lock().unwrap().as_mut()
        && !session.last["url"].is_string()
        && session.last != next
        && publish(&mut session.child, &next).is_ok()
    {
        session.last = next;
    }
}

fn update_message(info: &Value) -> Value {
    let mut next = metadata(info).unwrap_or_else(|| json!({}));
    next["status"] = info["status"].clone();
    next
}

pub fn valid(id: &str) -> bool {
    id.strip_prefix("cast:")
        .is_some_and(|v| v.len() == 32 && v.bytes().all(|c| c.is_ascii_hexdigit()))
}
pub fn devices() -> Vec<Value> {
    let mut devices = match bt_helper(&["cast-list"]) {
        Some(Value::Array(v)) => v,
        _ => return vec![],
    };
    devices.retain(|v| valid(string(&v["address"])));
    for d in &mut devices {
        d["type"] = json!("cast");
    }
    devices
}
pub fn streaming() -> bool {
    SESSION.try_lock().is_ok_and(|s| s.is_some())
}
pub fn active() -> bool {
    let mut session = SESSION.lock().unwrap();
    if let Some(c) = session.as_mut() {
        if matches!(c.child.try_wait(), Ok(None)) {
            return true;
        }
        resume_local(&c.last);
        *session = None;
    }
    false
}
pub fn stop() {
    if let Some(Session {
        mut child, last, ..
    }) = SESSION.lock().unwrap().take()
    {
        resume_local(&last);
        child.stdin.take();
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}
fn player_matches(last: &Value) -> bool {
    local_player("status").is_some_and(|v| {
        v.starts_with(if last["status"] == "paused" {
            "status state=suspended "
        } else {
            "status state=playing "
        }) && v
            .split_whitespace()
            .any(|f| f.strip_prefix("url=") == last["url"].as_str())
    })
}
pub fn start(id: &str) -> Result<(), &'static str> {
    if !valid(id) {
        return Err("unknown_music_output");
    }
    if !pactl(&["list", "short", "sinks"]).is_some_and(|s| s.contains("capsula_cast"))
        && pactl(&[
            "load-module",
            "module-null-sink",
            "sink_name=capsula_cast",
            "rate=44100",
            "channels=2",
            "format=s16le",
        ])
        .is_none()
    {
        return Err("cast_sink");
    }
    if active() && audio_output()["address"] == id {
        return Ok(());
    }
    let mut child = Command::new(helper_path())
        .args(["cast", id])
        .env("GOMAXPROCS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "cast_start")?;
    let mut restored = media::Media::restore();
    if let Some(t) = restored.track.as_mut()
        && t.station.is_none()
        && t.cover.is_none()
    {
        t.cover = yawave::saved_cover(t);
    }
    let info = media::current_track(restored.track.as_ref());
    let level = levels::saved(id);
    let initial = update_message(&info);
    let mut last = restored
        .track
        .as_ref()
        .filter(|_| {
            matches!(string(&info["status"]), "playing" | "paused")
                && (info["source"] == "wave" || info["source"] == "radio")
        })
        .and_then(|t| direct(t, level))
        .unwrap_or_else(|| initial.clone());
    if last["url"].is_string() {
        last["status"] = info["status"].clone();
    }
    if last.get("title").is_none() {
        last["title"] = json!("Капсула")
    }
    if publish(&mut child, &last).is_err() {
        child.stdin.take();
        let _ = child.wait();
        return Err("cast_start");
    }
    let mut line = String::new();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    if reader.read_line(&mut line).is_err() || !matches!(line.trim(), "READY" | "RELAY") {
        child.stdin.take();
        let _ = child.wait();
        return Err("cast_unavailable");
    }
    stop();
    if line.trim() == "RELAY" {
        last = initial;
    }
    let mut guard = SESSION.lock().unwrap();
    if last["url"].is_string() {
        if !player_matches(&last) {
            child.stdin.take();
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Err("track_changed");
        }
        local_player("stop");
    }
    *guard = Some(Session { child, last, level });
    remote::listen(id.into(), reader);
    Ok(())
}

#[test]
fn display_fields_only() {
    let v = json!({"status":"playing","title":" Песня ","artist":"Группа","url":"https://example.org/private"});
    assert_eq!(
        metadata(&v),
        Some(json!({"title":"Песня","artist":"Группа"}))
    );
    assert_eq!(
        metadata(&json!({"status":"playing","station":"Jazz","display_title":"A - B"})),
        Some(json!({"title":"A - B","artist":"Jazz"}))
    );
    assert_eq!(
        metadata(&json!({"status":"playing","station":"Jazz"})),
        Some(json!({"title":"Jazz","artist":""}))
    );
    for s in ["paused", "idle", "buffering"] {
        assert!(metadata(&json!({"status":s,"title":"X"})).is_none());
    }
    assert!(
        metadata(&json!({"status":"playing","display_title":"https://example.org/private"}))
            .is_none()
    );
}

#[test]
fn direct_sources() {
    let mut t = media::Track {
        url: "https://cdn.strm.yandex.net/123.mp3?sig=x".into(),
        title: "Song".into(),
        cover: Some("https://avatars.yandex.net/art/600x600".into()),
        ..Default::default()
    };
    let v = direct(&t, 24).unwrap();
    assert_eq!(v["volume"], 24);
    assert_eq!(v["live"], false);
    assert_eq!(v["url"], t.url);
    assert_eq!(v["cover"], t.cover.as_deref().unwrap());
    assert_ne!(v["seq"], direct(&t, 24).unwrap()["seq"]);
    t.url = "https://example.org/file.mp3".into();
    assert!(direct(&t, 24).is_none());
    t.station = Some(serde_json::from_value(json!({"name":"Jazz","url":t.url})).unwrap());
    t.url = "https://example.org/jazz.m3u8".into();
    let v = direct(&t, 50).unwrap();
    assert_eq!(v["title"], "Jazz");
    assert_eq!(v["live"], true);
    assert_eq!(v["mime"], "application/x-mpegURL");
    for url in [
        "https://user:pass@example.org/live",
        "http://example.org/s.pls",
        "https://example.org/a?token=value",
    ] {
        t.url = url.into();
        assert!(direct(&t, 50).is_none());
    }
}
