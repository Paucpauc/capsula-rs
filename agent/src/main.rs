use serde_json::{Value, json};
use std::{
    fs, io,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}
fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}
mod hardware;
mod live;
mod network;
mod profile;
mod radio;
mod store;
mod wake;
mod web;
mod yawave;
fn string(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn err(s: &str) -> Value {
    json!({"error":s})
}
mod capture;
mod detect;
mod devices;
mod diagnostics;
mod media;
mod stream;
mod tools;
use capture::Capture;
use hardware::{Keys, SETTINGS, Sound, option, pactl, ui};
use live::{Event, Live, Turn};
use std::{
    net::UdpSocket,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
};
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Relaxed)
}

struct Agent {
    ini: String,
    network: network::Network,
    keys: Keys,
    source: Option<Capture>,
    worker: Option<wake::Worker>,
    retry: Instant,
    live: Option<Live>,
    parked: Option<Live>,
    output: Option<Sound>,
    duck: Option<Sound>,
    beep: Option<Sound>,
    last_beep: Option<Instant>,
    data: store::Store,
    media: media::Media,
    jobs: Vec<Receiver<tools::Results>>,
    scheduled: Vec<Receiver<tools::Results>>,
    save: Option<(i32, Instant)>,
    volume_step: i32,
    last_ui: Instant,
    mode: &'static str,
    timer: u64,
    muted: bool,
    frames: u64,
    interrupt: Option<Instant>,
    prebuffer: Vec<u8>,
    first_output: Option<Instant>,
}
impl Agent {
    fn open() -> io::Result<Self> {
        hardware::setup()?;
        let ini = fs::read_to_string(SETTINGS)?;
        if option(&ini, "agent", "mic_source") != Some("speex")
            || option(&ini, "ww", "recent_context") != Some("true")
            || !Path::new("/home/tinyasr/streaming").exists()
        {
            return Err(io::Error::other("expected Speex and streaming TinyASR"));
        }
        let muted = pactl(&["get-source-mute", "mics"])
            .ok_or(io::Error::other("mute status"))?
            .contains("yes");
        let volume_step = option(&ini, "keys", "volume_step")
            .and_then(|s| s.parse().ok())
            .unwrap_or(5i32)
            .clamp(1, 50);
        if let Some(n) = option(&ini, "audio", "last_volume")
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|n| *n <= 100)
        {
            pactl(&["set-sink-volume", "master", &format!("{n}%")]);
        }
        let mut a = Self {
            network: network::Network::new(&ini),
            ini,
            keys: Keys::open()?,
            source: None,
            worker: None,
            retry: Instant::now(),
            live: None,
            parked: None,
            output: None,
            duck: None,
            beep: None,
            last_beep: None,
            data: store::Store::open(),
            media: media::Media::restore(),
            jobs: vec![],
            scheduled: vec![],
            save: None,
            volume_step,
            last_ui: Instant::now() - secs(11),
            mode: "",
            timer: u64::MAX,
            muted,
            frames: 0,
            interrupt: None,
            prebuffer: vec![],
            first_output: None,
        };
        if !muted {
            a.source = Some(Capture::load().ok_or(io::Error::other("Speex"))?)
        }
        Ok(a)
    }
    fn sync(&mut self) {
        let mode = if self.muted {
            "muted"
        } else if self.output.is_some() {
            "speak"
        } else if let Some(l) = &self.live {
            if l.pending || l.waiting_for_voice || l.turn == Turn::Continuing {
                "think"
            } else if l.ready {
                "asr"
            } else {
                "wake"
            }
        } else if self.network.offline() {
            "netlost"
        } else if self.media.playing() {
            "music"
        } else {
            "base"
        };
        if mode != self.mode {
            println!("AGENT mode {mode}");
            ui(&format!("mode {mode}"));
            self.mode = mode
        }
        let n = self.data.remaining();
        if n != self.timer {
            self.timer = n;
            ui(&format!("timer {n}"))
        }
        if self.last_ui.elapsed() >= secs(10) {
            self.last_ui = Instant::now();
            hardware::sync(&self.ini, mode);
            std::thread::spawn(hardware::watch_route);
        }
        if let Some((n, t)) = self.save
            && t.elapsed() >= secs(5)
        {
            hardware::save_volume(n);
            self.save = None
        }
    }
    fn finish(&mut self) {
        self.live = None;
        self.output = None;
        self.duck = None;
        self.interrupt = None;
        self.first_output = None;
        self.prebuffer.clear();
        self.jobs.clear();
    }
    fn begin(&mut self, voice: bool) {
        if self.data.ringing.take().is_some() {
            self.beep = None;
            return;
        }
        if self.muted {
            return;
        }
        self.finish();
        let (background, count) = if voice {
            self.worker
                .as_ref()
                .map(wake::Worker::context)
                .unwrap_or_default()
        } else {
            Default::default()
        };
        let audio = self
            .source
            .as_ref()
            .map(|mic| mic.history(count))
            .unwrap_or_default();
        if let Some(w) = &mut self.worker {
            w.park()
        }
        self.duck = Sound::open(true);
        let live = self
            .parked
            .take()
            .and_then(|mut s| s.resume().then_some(s))
            .unwrap_or_else(|| Live::start(self.data.context(), background, None));
        if !audio.is_empty() {
            live.audio(audio);
        }
        self.live = Some(live);
        println!(
            "WAKE source={} wake_ms={}",
            if voice { "TinyASR" } else { "button" },
            count / 16
        )
    }
    fn volume(&mut self, n: i32) {
        let n = n.clamp(0, 100);
        if hardware::set_volume(n) {
            println!("VOLUME percent={n}");
            self.save = Some((n, Instant::now()))
        }
    }
    fn button(&mut self, k: u16) {
        if k == 248 {
            let muted = !self.muted;
            if muted {
                self.finish();
                self.parked = None;
                self.source = None;
                self.worker = None;
            }
            let ok = pactl(&["set-source-mute", "mics", if muted { "1" } else { "0" }]).is_some();
            self.muted = muted || !ok;
            println!("MUTE active={} pulse_ok={ok}", self.muted);
            if self.muted {
                ui("face flat 3000")
            }
            return;
        }
        if matches!(k, 114 | 115) {
            if let Some(n) = hardware::volume() {
                self.volume(
                    n + if k == 115 {
                        self.volume_step
                    } else {
                        -self.volume_step
                    },
                )
            }
            return;
        }
        if self.data.ringing.take().is_some() {
            self.beep = None;
            return;
        }
        if k == 1000 || k == 704 {
            if self.live.is_some() {
                self.finish();
            }
            self.media.command("Toggle");
            return;
        }
        if self.muted {
            return;
        }
        match k {
            164 if self.live.is_some() => self.finish(),
            164 => self.begin(false),
            1115 => self.media.command("Next"),
            1114 => self.media.command("Previous"),
            _ => {}
        }
    }
    fn observe(&mut self, pcm: &[u8]) {
        if self.worker.is_none() && Instant::now() >= self.retry {
            self.retry = Instant::now() + secs(5);
            self.worker = wake::Worker::start()
                .map_err(|e| eprintln!("ASR start {}", e.kind()))
                .ok();
        }
        let Some(w) = &mut self.worker else { return };
        let Some(code) = w.tick(pcm) else {
            eprintln!("ASR disconnected");
            self.worker = None;
            self.frames = 0;
            return;
        };
        self.frames = w.session.sent();
        use detect::Action::*;
        let Some(code) = code else { return };
        println!("TinyASR command {code:?}");
        match code {
            Wake => self.begin(true),
            Up | Down
                if self.media.playing()
                    // The player can outlive an agent restart.
                    || hardware::player("status").is_some_and(|status| {
                        status.split_whitespace().any(|field| field == "state=playing")
                    }) =>
            {
                if let Some(n) = hardware::volume() {
                    self.volume(n + if code == Up { 5 } else { -5 })
                }
            }
            Pause => self.media.command("Pause"),
            Play => self.media.command("Play"),
            Next => self.media.command("Next"),
            Previous => self.media.command("Previous"),
            Device(id) => {
                std::thread::spawn(move || {
                    devices::execute(&id);
                });
            }
            _ => {}
        }
    }
    fn apply_result(&mut self, name: &str, answer: &mut Value) {
        if matches!(name, "play_radio" | "play_my_wave" | "control_player")
            && answer.get("track").is_some()
        {
            *answer = match serde_json::from_value(answer["track"].take()) {
                Ok(t) => self.media.start(t),
                Err(_) => err("media_unavailable"),
            }
        }
    }
    fn schedules(&mut self) {
        // These jobs outlive Live sessions. Never send their results into a dialogue.
        for i in (0..self.scheduled.len()).rev() {
            match self.scheduled[i].try_recv() {
                Ok(results) => {
                    for (_, name, mut answer) in results {
                        self.apply_result(&name, &mut answer);
                        println!("Scheduled tool {name} ok={}", answer.get("error").is_none());
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => continue,
                Err(_) => eprintln!("Scheduled tool disconnected"),
            }
            self.scheduled.swap_remove(i);
        }
        self.data.tick();
        if self.data.ringing.is_none() {
            self.beep = None;
            self.last_beep = None
        }
        if self.data.ringing.is_some() && self.last_beep.is_none_or(|t| t.elapsed() > ms(1500)) {
            self.beep = Sound::beep();
            self.last_beep = Some(Instant::now())
        }
        if let Some(pos) = self.data.due.iter().position(|i| {
            self.live.is_none() || !matches!(string(&i["action"]), "say" | "ask" | "radio")
        }) {
            let item = self.data.due.remove(pos).unwrap();
            let value = string(&item["value"]);
            match string(&item["action"]) {
                "ring" => {
                    self.finish();
                    self.data.ringing = Some((Instant::now(), item["id"].as_i64().unwrap_or(0)))
                }
                "volume" => {
                    if let Ok(n) = value.parse() {
                        self.volume(n)
                    }
                }
                "say" | "ask" => {
                    self.live = Some(Live::start(
                        Value::Null,
                        String::new(),
                        Some((item["action"] == "ask", value.into())),
                    ));
                    self.duck = Sound::open(true);
                }
                "radio" if option(&self.ini, "radio", "enabled") == Some("true") => {
                    self.media.radio(value.into())
                }
                "radio" => eprintln!("scheduled radio disabled"),
                _ => {
                    if let Some(call) = tools::scheduled_call(&item) {
                        self.scheduled.push(tools::dispatch(
                            vec![call],
                            &mut self.media,
                            &mut self.data,
                            &mut self.save,
                        ));
                    } else {
                        eprintln!("Invalid scheduled action");
                    }
                }
            }
        }
    }
    fn playout(&mut self) -> bool {
        if self.prebuffer.is_empty() {
            return true;
        }
        if self.output.is_none() {
            if self.first_output.is_none_or(|t| t.elapsed() < ms(200))
                && self.prebuffer.len() < 6400
            {
                return true;
            }
            println!("Live playback start");
            self.output = Sound::open(false);
            if !self.output.as_mut().is_some_and(Sound::nonblocking) {
                return false;
            }
        }
        let Some(written) = self
            .output
            .as_mut()
            .and_then(|out| out.try_write(&self.prebuffer))
        else {
            return false;
        };
        self.prebuffer.drain(..written);
        true
    }
    fn dialog(&mut self) -> bool {
        let Some(mut live) = self.live.take() else {
            return true;
        };
        while let Ok(event) = live.events.try_recv() {
            match event {
                Event::Failed => {
                    eprintln!("Live unavailable");
                    return false;
                }
                Event::Ready => {
                    println!(
                        "Live ready ms={} announcement={}",
                        live.since.elapsed().as_millis(),
                        live.announcement
                    );
                    live.ready = true;
                    live.since = Instant::now();
                    live.silence = live.since
                }
                Event::HangUp => {
                    println!("Live hang up");
                    return false;
                }
                Event::Speech => {
                    live.track_reply = false;
                    live.schedule_reply = false;
                    if self.output.is_some()
                        || self.first_output.is_some_and(|t| t.elapsed() >= ms(200))
                    {
                        self.output = None;
                        self.prebuffer.clear();
                        self.first_output = None;
                        self.interrupt = Some(Instant::now())
                    }
                    live.waiting_for_voice = false;
                    live.turn = Turn::Listening;
                    live.silence = Instant::now()
                }
                Event::Transcript(delta) => {
                    live.turn = live.turn.transcript(&delta);
                    live.silence = Instant::now()
                }
                Event::Pending(flag) => {
                    println!("Live delegation pending={flag}");
                    live.delegation(flag)
                }
                Event::Calls(calls) => {
                    if self.jobs.len() >= 4 {
                        return false;
                    }
                    live.track_reply = self.jobs.is_empty()
                        && calls.len() == 1
                        && calls[0]["name"] == "get_current_track";
                    self.jobs.push(tools::dispatch(
                        calls,
                        &mut self.media,
                        &mut self.data,
                        &mut self.save,
                    ));
                }
                Event::Audio(pcm) => {
                    if self.interrupt.is_some_and(|t| t.elapsed() < ms(350)) {
                        continue;
                    }
                    let audible = pcm
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .any(|b| b[1] != 0 && b[1] != 255);
                    if audible {
                        live.audible();
                        self.first_output.get_or_insert_with(Instant::now);
                    }
                    if audible || live.talking.is_some_and(|t| t.elapsed() < ms(500)) {
                        if self.prebuffer.len() + pcm.len() > 512000 {
                            return false;
                        }
                        self.prebuffer.extend(pcm);
                    }
                }
            }
        }
        if !self.playout() {
            return false;
        }
        if self.prebuffer.is_empty()
            && live.talking.is_some_and(|t| t.elapsed() > ms(500))
            && let Some(out) = self.output.take()
        {
            println!("Live playback end turn={:?}", live.turn);
            out.drain();
            self.first_output = None;
            live.since = Instant::now();
            live.silence = live.since
        }
        for i in (0..self.jobs.len()).rev() {
            if let Ok(results) = self.jobs[i].try_recv() {
                self.jobs.swap_remove(i);
                live.schedule_reply = self.jobs.is_empty()
                    && results.iter().any(|(_, name, _)| {
                        matches!(name.as_str(), "set_timer" | "set_alarm" | "cancel_alarm")
                    })
                    && results.iter().all(|(_, name, answer)| {
                        matches!(
                            name.as_str(),
                            "get_alarms" | "set_timer" | "set_alarm" | "cancel_alarm"
                        ) && answer.get("error").is_none()
                    });
                let mut answers = vec![];
                let mut silent = true;
                for (id, name, mut answer) in results {
                    self.apply_result(&name, &mut answer);
                    if tools::known(&name) {
                        println!("Live tool {name} ok={}", answer.get("error").is_none())
                    }
                    // The next wake must start with a fresh memory snapshot.
                    if matches!(name.as_str(), "save_note" | "delete_note")
                        && matches!(string(&answer["status"]), "saved" | "updated" | "deleted")
                    {
                        live.notes_changed = true;
                    }
                    silent &= matches!(
                        name.as_str(),
                        "control_player"
                            | "play_my_wave"
                            | "play_radio"
                            | "control_device"
                            | "set_volume"
                            | "adjust_volume"
                    ) && answer.get("error").is_none();
                    answers.push((id, answer));
                }
                if silent && self.jobs.is_empty() {
                    return false;
                }
                if !live.reply(answers) {
                    return false;
                }
            }
        }
        let drained = self.output.is_none() && self.jobs.is_empty();
        let track_done = drained && live.track_answer_done();
        let schedule_done = drained && live.schedule_answer_done();
        if (track_done || schedule_done || live.expired()) && self.prebuffer.is_empty() {
            println!(
                "Live mic off track_done={track_done} schedule_done={schedule_done} turn={:?} pending={}",
                live.turn, live.pending
            );
            if live.park() {
                self.parked = Some(live)
            }
            return false;
        }
        self.live = Some(live);
        true
    }
    fn tick(&mut self) -> io::Result<()> {
        if self
            .parked
            .as_ref()
            .is_some_and(|s| s.since.elapsed() >= secs(60))
        {
            self.parked = None
        }
        for k in self.keys.poll() {
            println!("KEYS event={k}");
            self.button(k)
        }
        self.schedules();
        self.media.tick(self.duck.is_some());
        self.sync();
        let announcement = self.live.as_ref().is_some_and(|l| l.announcement);
        if self.muted {
            std::thread::sleep(ms(20))
        } else {
            if self.source.is_none() {
                self.source = Capture::load()
            }
            let pcm = self
                .source
                .as_mut()
                .and_then(Capture::frame)
                .ok_or(io::Error::other("mic stalled"))?;
            if announcement || self.live.is_none() {
                self.observe(&pcm)
            } else if !self.live.as_ref().unwrap().audio(pcm.to_vec()) {
                self.finish()
            }
        }
        if announcement
            && let Some(l) = &self.live
            && l.announcement
        {
            l.audio(vec![0; 640]);
        }
        if !self.dialog() {
            self.finish()
        }
        Ok(())
    }
}
fn main() -> io::Result<()> {
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider()
        .install_default()
        .map_err(|_| io::Error::other("TLS provider"))?;
    if std::env::args().nth(1).as_deref() == Some("--check-wave") {
        return yawave::check();
    }
    if std::env::args().nth(1).as_deref() == Some("--import-wave-token") {
        return yawave::import();
    }
    if std::env::args().nth(1).as_deref() == Some("--radio-search") {
        for q in std::env::args().skip(2) {
            println!(
                "{}",
                radio::tool("search_radio", &json!({"query":q,"offset":0}), None)
            );
        }
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("--current-track") {
        let _ = hardware::pulse_env();
        println!(
            "{}",
            media::current_track(media::Media::restore().track.as_ref())
        );
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("--check-tls") {
        if !live::check_tls() {
            return Err(io::Error::other("proxy or TLS"));
        }
        println!("Live TLS OK");
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("--check") {
        return check(true);
    }
    if std::env::args().nth(1).as_deref() == Some("--probe") {
        return check(false);
    }
    unsafe {
        libc::signal(libc::SIGTERM, stop as *const () as libc::sighandler_t);
    }
    let socket = UdpSocket::bind(("127.0.0.1", 8768))?;
    socket.set_nonblocking(true)?;
    let mut a = Agent::open()?;
    let mut bridge = web::Bridge::new();
    web::start();
    println!("AGENT READY");
    while !STOP.load(Ordering::Relaxed) {
        a.tick()?;
        bridge.tick(&mut a);
        let mut buf = [0; 16];
        if let Ok((n, addr)) = socket.recv_from(&mut buf)
            && &buf[..n] == b"status"
        {
            let _ = socket.send_to(
                format!(
                    "status mode={} samples={} muted={} alarms={} timer={} source={}",
                    a.mode,
                    a.frames,
                    a.muted,
                    a.data.valid(),
                    a.timer,
                    a.media.source_name()
                )
                .as_bytes(),
                addr,
            );
        }
    }
    if let Some((n, _)) = a.save {
        hardware::save_volume(n)
    }
    Ok(())
}
fn check(agent: bool) -> io::Result<()> {
    let mut ready = !agent;
    for port in [8766, 8767, 8768] {
        if port == 8768 && !agent {
            break;
        }
        let reply = hardware::udp(port, "status", true).ok_or(io::Error::other("UDP status"))?;
        if !reply.starts_with("status ") {
            return Err(io::Error::other("status"));
        }
        if port == 8768 {
            ready = reply.contains("muted=true")
                || reply.split_whitespace().any(|v| {
                    v.strip_prefix("samples=")
                        .and_then(|s| s.parse::<u64>().ok())
                        .is_some_and(|n| n >= 32000)
                });
            println!("{reply}");
        } else {
            println!("{port} {}", reply.split_whitespace().nth(1).unwrap_or("-"))
        }
    }
    if ready {
        Ok(())
    } else {
        Err(io::Error::other("warming"))
    }
}
