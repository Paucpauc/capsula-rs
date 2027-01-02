use super::*;
use std::{
    io::{BufRead, BufReader},
    sync::Mutex,
};
struct Session {
    child: Child,
    last: Value,
}
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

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
    if SESSION.lock().unwrap().is_none() {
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
        *session = None;
    }
    false
}
pub fn stop() {
    if let Some(Session { mut child, .. }) = SESSION.lock().unwrap().take() {
        child.stdin.take();
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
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
    let info = media::current_track(media::Media::restore().track.as_ref());
    let mut last = update_message(&info);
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
    if reader.read_line(&mut line).is_err() || line.trim() != "READY" {
        child.stdin.take();
        let _ = child.wait();
        return Err("cast_unavailable");
    }
    stop();
    remote::listen(id.into(), reader);
    *SESSION.lock().unwrap() = Some(Session { child, last });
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
