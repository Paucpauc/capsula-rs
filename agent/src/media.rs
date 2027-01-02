use super::*;
use hardware::{phone, player};
use std::sync::mpsc::{self, Receiver};
#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct Track {
    pub(super) url: String,
    pub(super) title: String,
    pub(super) artist: String,
    pub(super) cover: Option<String>,
    pub station: Option<radio::Station>,
}
enum Job {
    Start(Receiver<Option<Track>>),
    Wave(Receiver<Option<Track>>),
}
#[derive(Debug, PartialEq, Eq)]
enum Source {
    Phone,
    Radio,
    Wave,
    Idle,
}
impl Source {
    fn name(&self) -> &'static str {
        match self {
            Self::Phone => "bluetooth",
            Self::Wave => "wave",
            Self::Radio => "radio",
            Self::Idle => "idle",
        }
    }
}
fn source(track: Option<&Track>, phone: bool) -> Source {
    if phone {
        Source::Phone
    } else if let Some(t) = track {
        if t.station.is_some() {
            Source::Radio
        } else {
            Source::Wave
        }
    } else {
        Source::Idle
    }
}
const LAST_SOURCE: &str = "/home/capsula-rs/last-source";
fn remember_source(source: &str) {
    if fs::read_to_string(LAST_SOURCE).ok().as_deref() != Some(source)
        && store::atomic(Path::new(LAST_SOURCE), source.as_bytes()).is_err()
    {
        eprintln!("Failed to remember music source");
    }
}
fn fallback(last: &str, phone_connected: bool) -> Source {
    match last.trim() {
        "wave" => Source::Wave,
        "bluetooth" if phone_connected => Source::Phone,
        _ => Source::Radio,
    }
}
// Called only when the local player has neither active nor paused audio.
pub fn remote_or_resume(action: &str) -> Value {
    let result = phone::command(action);
    if !matches!(action, "Toggle" | "Play") || result["error"] != "no_active_player" {
        return result;
    }
    let last = fs::read_to_string(LAST_SOURCE).unwrap_or_default();
    match fallback(&last, phone::connected()) {
        Source::Phone => phone::resume_connected(),
        Source::Wave => prepare("play_my_wave", &json!({})),
        _ => prepare("play_radio", &json!({"query":"","favorites":false})),
    }
}
fn play(track: &Track, send: impl Fn(&str) -> Option<String>) -> bool {
    hardware::cast::play(track)
        || send(&format!("play {}", track.url)).is_some_and(|r| r.starts_with("ok "))
}

fn field<'a>(status: &'a str, key: &str) -> Option<&'a str> {
    status
        .split_whitespace()
        .find_map(|v| v.strip_prefix(key))
        .filter(|v| *v != "-")
}

pub(crate) fn describe(status: &str, track: Option<&Track>) -> Value {
    let state = match field(status, "state=") {
        Some("idle") => return json!({"status":"idle"}),
        Some("suspended") => "paused",
        Some("playing") => "playing",
        Some("opening" | "buffering" | "ready") => "buffering",
        _ => return err("player_unavailable"),
    };
    let track = track.filter(|t| Some(t.url.as_str()) == field(status, "url="));
    let mut result = json!({"status":state});
    if track.is_some() {
        result["source"] = json!(source(track, false).name());
    }
    if let Some(station) = track.and_then(|t| t.station.as_ref()) {
        result["station"] = json!(station.name);
    }
    if let Some(t) = track.filter(|t| !t.title.trim().is_empty()) {
        result["title"] = json!(t.title.trim().chars().take(200).collect::<String>());
        if !t.artist.trim().is_empty() {
            result["artist"] = json!(t.artist.trim().chars().take(200).collect::<String>());
        }
    } else if let Some(raw) = field(status, "title=")
        && let Ok(text) = percent_encoding::percent_decode_str(raw).decode_utf8()
        && !text.trim().is_empty()
    {
        result["display_title"] = json!(text.trim());
    }
    result
}
fn choose_info(local: Value, remote: Option<Value>) -> Value {
    match remote {
        Some(phone)
            if phone["status"] == "playing"
                || local["status"] == "idle"
                || local.get("error").is_some() =>
        {
            phone
        }
        _ => local,
    }
}
pub fn current_track(track: Option<&Track>) -> Value {
    let local = player("status").map_or_else(|| err("player_unavailable"), |s| describe(&s, track));
    choose_info(local, phone::info())
}
// Both explicit starts resolve in a worker. Only the main loop commits playback.
pub fn prepare(name: &str, args: &Value) -> Value {
    let t = if name == "play_radio" {
        let mut answer = radio::tool(name, args, None);
        if answer.get("error").is_some() {
            return answer;
        }
        let Ok(s) = serde_json::from_value(answer["station"].take()) else {
            return err("station_not_found");
        };
        Media::station_track(s)
    } else if let Some(t) = yawave::track(yawave::Mode::Play) {
        t
    } else {
        return err("wave_unavailable");
    };
    if !phone::pause_for_start() {
        return err("phone_pause_failed");
    }
    json!({"track":t})
}
#[derive(Default)]
pub struct Media {
    pub track: Option<Track>,
    history: std::collections::VecDeque<Track>,
    forward: Vec<Track>,
    phone: phone::State,
    recorded: bool,
    paused: bool,
    job: Option<Job>,
    last: Option<Instant>,
    failures: u8,
    checking: Option<Receiver<phone::State>>,
    last_check: Option<Instant>,
}
impl Media {
    pub fn restore() -> Self {
        let mut media = Self::default();

        if let Some(status) = player("status")
            && matches!(
                field(&status, "state="),
                Some("playing" | "buffering" | "suspended")
            )
            && let Some(url) = field(&status, "url=")
        {
            if let Some(s) = radio::last().filter(|s| s.url == url) {
                media.adopt(Self::station_track(s));
            } else if let Some(t) = yawave::restore(url) {
                media.adopt(t);
            } else {
                return media;
            }

            media.paused = field(&status, "state=") == Some("suspended");
        }
        media
    }

    pub fn source_name(&self) -> &'static str {
        source(
            self.track.as_ref(),
            self.phone == phone::State::Playing
                || (self.phone == phone::State::Paused && self.track.is_none()),
        )
        .name()
    }
    // Query the player and AVRCP in parallel with the Live handshake.
    // Never send Track itself: the URL can contain access credentials.
    pub fn snapshot(&self) -> Option<Receiver<Value>> {
        if self.source_name() == "idle" {
            return None;
        }
        let track = self.track.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(current_track(track.as_ref()));
        });
        Some(rx)
    }
    fn is_radio(&self) -> bool {
        self.track.as_ref().is_some_and(|t| t.station.is_some())
    }
    pub fn playing(&self) -> bool {
        self.phone == phone::State::Playing || (self.track.is_some() && !self.paused)
    }
    pub fn adopt(&mut self, track: Track) {
        *self = Self {
            track: Some(track),
            last: Some(Instant::now()),
            last_check: Some(Instant::now()),
            ..Default::default()
        }
    }
    fn station_track(s: radio::Station) -> Track {
        Track {
            url: s.url.clone(),
            station: Some(s),
            ..Track::default()
        }
    }
    pub fn start(&mut self, t: Track) -> Value {
        if !play(&t, player) {
            return err("player_unavailable");
        }
        if let Some(s) = &t.station {
            radio::remember(s);
        }
        self.adopt(t);
        json!({"status":"starting","source":self.source_name()})
    }
    pub fn radio(&mut self, query: String) {
        self.tune(query, false)
    }
    fn tune(&mut self, query: String, back: bool) {
        let previous = self
            .track
            .as_ref()
            .and_then(|t| t.station.as_ref())
            .map(|s| s.url.clone())
            .unwrap_or_default();
        let (tx, rx) = mpsc::channel();
        self.job = Some(Job::Start(rx));
        std::thread::spawn(move || {
            let _ = tx.send(
                radio::resolve(&query, &previous, back)
                    .filter(|_| phone::pause_for_start())
                    .map(Self::station_track),
            );
        });
    }
    fn next(&mut self) {
        if self.is_radio() {
            self.radio(String::new());
            return;
        }

        if self.job.is_some() || self.paused {
            return;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(yawave::track(yawave::Mode::Next));
        });
        self.job = Some(Job::Wave(rx))
    }
    fn remember(&mut self, track: Track) {
        if self.history.len() == 10 {
            self.history.pop_front();
        }
        self.history.push_back(track);
    }
    fn advance(&mut self, track: Track) {
        let old = self.track.replace(track);
        if !self.is_radio()
            && let Some(old) = old
        {
            self.remember(old);
        }
        self.paused = false;
        self.last = Some(Instant::now());
        self.failures = 0;
    }
    pub fn command(&mut self, action: &'static str) {
        if self.local(action, player).is_none() {
            let (tx, rx) = mpsc::channel();
            self.job = Some(Job::Start(rx));
            std::thread::spawn(move || {
                let mut answer = remote_or_resume(action);
                if answer.get("error").is_some() {
                    eprintln!("Media command {action} unavailable");
                }
                let _ = tx.send(serde_json::from_value(answer["track"].take()).ok());
            });
        }
    }
    // None routes the command to BlueZ outside the audio loop.
    pub fn local(&mut self, action: &str, send: impl Fn(&str) -> Option<String>) -> Option<Value> {
        if self.phone == phone::State::Playing && self.track.is_none() && self.job.is_none() {
            return None;
        }
        if self.track.is_none() && self.job.is_some() {
            return Some(err("switch_in_progress"));
        }
        let accepted = |cmd: &str| send(cmd).is_some_and(|s| s.starts_with("ok "));
        if self.track.is_none() && self.job.is_none() {
            let Some(status) = send("status") else {
                return Some(err("player_unavailable"));
            };
            match field(&status, "state=") {
                Some("playing" | "opening" | "buffering" | "ready" | "suspended") => {
                    if matches!(action, "Next" | "Previous") {
                        return Some(err("queue_unavailable"));
                    }
                    let paused = field(&status, "state=") == Some("suspended");
                    let cmd = match action {
                        "Stop" => "stop",
                        "Toggle" if paused => "continue",
                        "Toggle" | "Pause" => "pause",
                        "Play" if paused => "continue",
                        "Play" => return Some(json!({"status":"playing"})),
                        _ => return Some(err("invalid_action")),
                    };
                    return Some(if accepted(cmd) {
                        json!({"status":"accepted"})
                    } else {
                        err("player_unavailable")
                    });
                }
                _ => return None,
            }
        }
        Some(match action {
            "Next" | "Previous" if self.job.is_some() => err("switch_in_progress"),
            "Previous" if self.is_radio() => {
                self.tune(String::new(), true);
                json!({"status":"switching"})
            }
            "Previous" => {
                let Some(previous) = self.history.back() else {
                    return Some(err("no_previous_track"));
                };
                if !play(previous, &send) {
                    return Some(err("player_unavailable"));
                }
                if let Some(old) = self.track.take() {
                    self.forward.push(old);
                }
                let previous = self.history.pop_back().unwrap();
                self.advance(previous);
                json!({"status":"switching"})
            }
            "Next" => {
                if let Some(t) = self.forward.last() {
                    if !play(t, &send) {
                        return Some(err("player_unavailable"));
                    }
                    let t = self.forward.pop().unwrap();
                    self.advance(t);
                } else {
                    self.paused = false;
                    self.next();
                }
                json!({"status":"switching"})
            }
            "Toggle" | "Pause" | "Play" => {
                let pause = if action == "Toggle" {
                    !self.paused
                } else {
                    action == "Pause"
                };
                if pause != self.paused && !accepted(if pause { "pause" } else { "continue" }) {
                    return Some(err("player_unavailable"));
                }
                self.paused = pause;
                json!({"status": if pause {"paused"} else {"playing"}})
            }
            "Stop" if accepted("stop") => {
                *self = Self::default();
                json!({"status":"stopped"})
            }
            "Stop" => err("player_unavailable"),
            _ => err("invalid_action"),
        })
    }
    pub fn tick(&mut self, duck: bool) {
        if let Some(state) = self.checking.as_ref().and_then(|r| r.try_recv().ok()) {
            let active = state == phone::State::Playing;
            self.checking = None;
            if active && self.track.is_some() && self.job.is_none() {
                self.local("Stop", player);
            }
            if active && self.phone != phone::State::Playing {
                remember_source("bluetooth");
            }
            self.phone = state;
        }
        if self.checking.is_none() && self.last_check.is_none_or(|t| t.elapsed() > ms(700)) {
            self.last_check = Some(Instant::now());
            let (tx, rx) = mpsc::channel();
            self.checking = Some(rx);
            let status = if self.playing() {
                "playing"
            } else if self.paused || self.phone == phone::State::Paused {
                "paused"
            } else {
                "idle"
            };
            let track = hardware::cast::streaming().then(|| self.track.clone());
            std::thread::spawn(move || {
                hardware::remote::bluetooth(status);
                let phone = phone::watch(duck);
                if let Some(track) = track {
                    hardware::cast::update(track.as_ref(), phone == phone::State::Playing);
                }
                let _ = tx.send(phone);
            });
        }
        if self.paused && !matches!(self.job, Some(Job::Start(_))) {
            return;
        }
        if let Some(job) = &self.job {
            let result = match job {
                Job::Wave(rx) | Job::Start(rx) => rx.try_recv(),
            };
            let t = match result {
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => None,
                Ok(t) => t,
            };
            if matches!(self.job.take(), Some(Job::Start(_))) {
                if let Some(t) = t {
                    self.start(t);
                }
            } else if let Some(t) = t
                && play(&t, player)
            {
                self.advance(t);
            } else {
                self.failures += 1;
                if self.failures >= 3 {
                    *self = Self::default();
                } else {
                    self.next();
                }
            }
            return;
        }
        if self.track.is_none() {
            return;
        }
        if self.last.is_some_and(|t| t.elapsed() < ms(250)) {
            return;
        }
        self.last = Some(Instant::now());
        if let Some(status) = player("status") {
            if !self.recorded
                && field(&status, "state=") == Some("playing")
                && field(&status, "url=") == self.track.as_ref().map(|t| t.url.as_str())
            {
                remember_source(self.source_name());
                self.recorded = true;
            }
            if let Some(url) = field(&status, "url=")
                && Some(url) != self.track.as_ref().map(|t| t.url.as_str())
            {
                *self = Self::default()
            } else if matches!(field(&status, "state="), Some("idle" | "error")) {
                if self.is_radio() {
                    // Never silently replace an unavailable named station with an unrelated one.
                    *self = Self::default();
                } else {
                    self.command("Next")
                }
            }
        }
    }
}

#[test]
fn now_playing() {
    let wave = Track {
        url: "https://signed".into(),
        title: "Песня".into(),
        artist: "Группа".into(),
        cover: None,
        station: None,
    };
    let check = |s| describe(s, Some(&wave));
    assert_eq!(
        check("status state=playing url=https://signed title=-"),
        json!({"status":"playing","source":"wave","title":"Песня","artist":"Группа"})
    );
    assert_eq!(
        check("status state=suspended url=other title=DJ%20%2D%20%D0%AF"),
        json!({"status":"paused","display_title":"DJ - Я"})
    );
    assert_eq!(
        check("status state=playing url=other title=-"),
        json!({"status":"playing"})
    );
    assert_eq!(
        check("status state=idle url=https://signed title=old"),
        json!({"status":"idle"})
    );
    assert_eq!(
        check("status state=error url=https://signed"),
        err("player_unavailable")
    );
}

#[cfg(test)]
mod controls {
    use super::*;
    #[test]
    fn toggle_preserves_queue_then_restores_last_source() {
        let mut m = Media::default();
        m.adopt(song(1));
        m.advance(song(2));
        let call = |expect: &str, cmd: &str| {
            assert_eq!(cmd, expect);
            Some(format!("ok {cmd}"))
        };
        m.local("Toggle", |cmd| call("pause", cmd));
        assert!(!m.playing());
        assert_eq!(m.history.len(), 1);
        assert_eq!(m.source_name(), "wave");
        m.local("Toggle", |cmd| call("continue", cmd));
        assert!(m.playing());
        assert_eq!(m.track.unwrap().url, song(2).url);
        assert_eq!(fallback("bluetooth", false), Source::Radio);
        assert_eq!(fallback("bluetooth", true), Source::Phone);
        assert_eq!(fallback("radio", true), Source::Radio);
        assert_eq!(fallback("wave", false), Source::Wave);
        assert_eq!(fallback("", false), Source::Radio);
    }
    #[test]
    fn phone_and_local_priority() {
        let mut m = Media {
            phone: phone::State::Playing,
            ..Default::default()
        };
        assert!(m.playing());
        assert_eq!(m.source_name(), "bluetooth");
        assert!(m.local("Toggle", |_| panic!("not local")).is_none());
        m.phone = phone::State::Paused;
        assert!(!m.playing());
        assert_eq!(m.source_name(), "bluetooth");
        let remote = json!({"source":"bluetooth","status":"paused"});
        let local = json!({"source":"radio","status":"playing"});
        assert_eq!(choose_info(local.clone(), Some(remote.clone())), local);
        assert_eq!(
            choose_info(json!({"status":"idle"}), Some(remote.clone())),
            remote
        );
        let active = json!({"source":"bluetooth","status":"playing"});
        assert_eq!(choose_info(local, Some(active.clone())), active);
    }
    fn song(n: usize) -> Track {
        Track {
            url: format!("https://example.org/{n}"),
            ..Track::default()
        }
    }
    #[test]
    fn playback_and_history() {
        let mut m = Media::default();
        m.adopt(song(0));
        let ok = |cmd: &str| Some(format!("ok {cmd}"));
        assert_eq!(m.local("Previous", ok), Some(err("no_previous_track")));
        assert_eq!(m.local("Pause", |_| None), Some(err("player_unavailable")));
        assert!(m.playing());
        assert_eq!(
            m.local("Pause", |cmd| {
                assert_eq!(cmd, "pause");
                ok(cmd)
            })
            .unwrap()["status"],
            "paused"
        );
        assert!(!m.playing());
        m.local("Pause", |_| panic!("duplicate pause"));
        m.local("Play", |cmd| {
            assert_eq!(cmd, "continue");
            ok(cmd)
        });
        assert!(m.playing());
        for i in 1..=12 {
            m.advance(song(i));
        }
        assert_eq!(m.history.len(), 10);
        assert_eq!(
            m.local("Previous", |_| Some("err".into())),
            Some(err("player_unavailable"))
        );
        assert_eq!(m.track.as_ref().unwrap().url, song(12).url);
        m.local("Previous", |cmd| {
            assert_eq!(cmd, "play https://example.org/11");
            ok(cmd)
        });
        m.local("Previous", ok);
        assert_eq!(m.track.as_ref().unwrap().url, song(10).url);
        m.local("Next", ok);
        assert_eq!(m.track.as_ref().unwrap().url, song(11).url);
        m.local("Stop", |cmd| {
            assert_eq!(cmd, "stop");
            ok(cmd)
        });
        assert!(m.track.is_none() && m.history.is_empty() && m.forward.is_empty());
    }
    #[test]
    fn route_existing_player_before_phone() {
        let mut m = Media::default();
        assert!(
            m.local("Pause", |_| Some("status state=idle".into()))
                .is_none()
        );
        let player = |cmd: &str| {
            Some(
                match cmd {
                    "status" => "status state=suspended",
                    "continue" => "ok continue",
                    _ => panic!("unexpected command"),
                }
                .into(),
            )
        };
        assert_eq!(m.local("Play", player).unwrap()["status"], "accepted");
        assert_eq!(m.local("Next", player), Some(err("queue_unavailable")));
    }
}
