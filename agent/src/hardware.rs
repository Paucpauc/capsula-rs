use super::*;
use std::{
    io::{Read, Write},
    net::UdpSocket,
    os::unix::fs::OpenOptionsExt,
    process::{Child, Stdio},
};
pub const SETTINGS: &str = "/home/a_settings.ini";
const ROUTE: &str = "/tmp/capsula-bt-output";
pub fn option<'a>(ini: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let mut ok = false;
    for line in ini.lines().map(str::trim) {
        if line.starts_with('[') {
            ok = line.trim_matches(['[', ']']) == section
        } else if ok
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            return Some(v.trim());
        }
    }
    None
}
pub fn save_volume(n: i32) {
    let Ok(ini) = fs::read_to_string(SETTINGS) else {
        return;
    };
    let mut audio = false;
    let mut changed = false;
    let mut result = String::new();
    for line in ini.lines() {
        if line.trim().starts_with('[') {
            audio = line.trim() == "[audio]"
        }
        if audio
            && line
                .split_once('=')
                .is_some_and(|p| p.0.trim() == "last_volume")
        {
            result += &format!("last_volume={n}\n");
            changed = true
        } else {
            result += line;
            result.push('\n')
        }
    }
    if changed && ini != result && store::atomic(Path::new(SETTINGS), result.as_bytes()).is_err() {
        eprintln!("volume save failed")
    }
}
pub fn udp(port: u16, cmd: &str, reply: bool) -> Option<String> {
    let s = UdpSocket::bind(("127.0.0.1", 0)).ok()?;
    s.connect(("127.0.0.1", port)).ok()?;
    s.send(cmd.as_bytes()).ok()?;
    if !reply {
        return Some(String::new());
    }
    s.set_read_timeout(Some(ms(100))).ok()?;
    let mut buf = [0; 2048];
    let n = s.recv(&mut buf).ok()?;
    String::from_utf8(buf[..n].to_vec()).ok()
}
pub fn ui(cmd: &str) {
    udp(8766, cmd, false);
}
pub fn player(cmd: &str) -> Option<String> {
    udp(8767, cmd, true)
}
pub fn sync(ini: &str, mode: &str) {
    let val = |key, d| {
        option(ini, "ui", key)
            .and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(d)
            .min(100)
    };
    ui(&format!("sync {mode}"));
    ui(&format!(
        "bright {} {}",
        val("display_brightness", 80),
        val("ring_brightness", 24)
    ));
    ui(&format!("global {}", val("global_brightness", 100)));
    ui(if option(ini, "ui", "auto_brightness") == Some("false") {
        "auto off"
    } else {
        "auto on"
    })
}
pub fn pulse_env() -> io::Result<()> {
    let server = fs::read_dir("/tmp")?
        .flatten()
        .filter(|e| e.file_name().as_encoded_bytes().starts_with(b"pulse-"))
        .map(|e| e.path().join("native"))
        .filter(|p| p.exists())
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
        .ok_or(io::Error::other("Pulse"))?;
    // SAFETY: startup is still single threaded.
    unsafe { std::env::set_var("PULSE_SERVER", format!("unix:{}", server.display())) }
    Ok(())
}
pub fn setup() -> io::Result<()> {
    pulse_env()?;
    let modules = pactl(&["list", "short", "modules"]).ok_or(io::Error::other("pactl"))?;
    if !modules.contains("trigger_roles=capsula-live") {
        pactl(&[
            "load-module",
            "module-role-ducking",
            "trigger_roles=capsula-live",
            "ducking_roles=music",
            "volume=-15dB",
        ]);
    }
    Ok(())
}
fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(cmd)
        .args(args)
        .env("GOMAXPROCS", "1")
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}
pub fn pactl(args: &[&str]) -> Option<String> {
    run("/usr/bin/pactl", args)
}
pub fn volume() -> Option<i32> {
    pactl(&["get-sink-volume", "master"])?
        .split_whitespace()
        .find_map(|w| w.strip_suffix('%')?.parse().ok())
}
pub fn set_volume(n: i32) -> bool {
    let value = format!("{n}%");
    if pactl(&["set-sink-volume", "master", &value]).is_none() {
        return false;
    }
    if let Some((_, sink)) = route() {
        pactl(&["set-sink-volume", &sink, &value]);
    }
    ui(&format!("overlay volume {n} 5000"));
    true
}
fn parse_output(config: &str) -> Option<(&str, &str)> {
    let mut fields = config.split_whitespace();
    let mode = fields.next()?;
    let addr = fields.next()?;
    (matches!(mode, "music" | "all" | "both") && address(addr) && fields.next().is_none())
        .then_some((mode, addr))
}

fn output() -> Option<(String, String)> {
    let config = fs::read_to_string(ROUTE).ok()?;
    let (mode, addr) = parse_output(&config)?;
    Some((mode.into(), addr.into()))
}

pub fn audio_output() -> Value {
    match output() {
        Some((mode, addr)) => json!({"mode":mode,"address":addr}),
        None => json!({"mode":"local","address":""}),
    }
}
fn route() -> Option<(String, String)> {
    let (mode, addr) = output()?;
    Some((
        mode,
        format!("bluez_sink.{}.a2dp_sink", addr.replace(':', "_")),
    ))
}
fn address(s: &str) -> bool {
    s.len() == 17
        && s.split(':')
            .all(|w| w.len() == 2 && w.bytes().all(|b| b.is_ascii_hexdigit()))
}
fn sink(music: bool) -> String {
    if let Some((mode, target)) = route() {
        match mode.as_str() {
            "both" => return "capsula_both".into(),
            "all" => return target,
            "music" if music => return target,
            _ => {}
        }
    }
    "master".into()
}
pub struct Sound(Child);
impl Sound {
    pub fn open(duck: bool) -> Option<Self> {
        let mut cmd = Command::new("/usr/bin/pacat");
        cmd.args([
            "--playback",
            "--raw",
            "--rate=16000",
            "--channels=1",
            "--format=s16le",
            "--latency-msec=120",
        ])
        .arg(format!("--device={}", sink(duck)));
        if duck {
            cmd.args([
                "--client-name=capsula-live-duck",
                "--property=media.role=capsula-live",
            ]);
        } else {
            cmd.arg("--client-name=micro_hal-spk");
        }
        Some(Self(cmd.stdin(Stdio::piped()).spawn().ok()?))
    }
    pub fn nonblocking(&mut self) -> bool {
        use std::os::fd::AsRawFd;
        let Some(pipe) = self.0.stdin.as_ref() else {
            return false;
        };
        // SAFETY: the child pipe stays open during this call.
        unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) >= 0 }
    }
    pub fn try_write(&mut self, data: &[u8]) -> Option<usize> {
        match self.0.stdin.as_mut()?.write(data) {
            Ok(n) if n > 0 => Some(n),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Some(0),
            _ => None,
        }
    }
    pub fn write(&mut self, data: &[u8]) -> bool {
        self.0
            .stdin
            .as_mut()
            .is_some_and(|p| p.write_all(data).is_ok())
    }
    pub fn drain(mut self) {
        self.0.stdin.take();
        std::thread::spawn(move || {
            let _ = self.0.wait();
        });
    }
    pub fn beep() -> Option<Self> {
        let mut out = Self::open(false)?;
        let buf: Vec<u8> = (0..6400)
            .flat_map(|i| {
                ((f32::sin(i as f32 * std::f32::consts::TAU * 880. / 16000.) * 4500.) as i16)
                    .to_le_bytes()
            })
            .collect();
        out.write(&buf);
        out.0.stdin.take();
        Some(out)
    }
}
impl Drop for Sound {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
pub struct Keys {
    file: fs::File,
    down: std::collections::HashMap<u16, Instant>,
    repeat: Option<Instant>,
    circle: Option<Instant>,
    combo: bool,
}
impl Keys {
    pub fn open() -> io::Result<Self> {
        let p = fs::read_dir("/sys/class/input")?
            .flatten()
            .find(|e| {
                e.file_name().as_encoded_bytes().starts_with(b"event")
                    && fs::read_to_string(e.path().join("device/name"))
                        .is_ok_and(|v| v.trim() == "csk05t")
            })
            .ok_or(io::Error::other("keys"))?;
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(Path::new("/dev/input").join(p.file_name()))?;
        Ok(Self {
            file,
            down: Default::default(),
            repeat: None,
            circle: None,
            combo: false,
        })
    }
    pub fn poll(&mut self) -> Vec<u16> {
        let mut buf = [0; 24];
        let mut result = vec![];
        while let Ok(24) = self.file.read(&mut buf) {
            if buf[16] != 1 {
                continue;
            }
            let k = u16::from_le_bytes([buf[18], buf[19]]);
            if buf[20] == 1 {
                self.down.insert(k, Instant::now());
            } else if buf[20] == 0
                && let Some(start) = self.down.remove(&k)
            {
                if !self.combo && start.elapsed() < ms(600) {
                    match k {
                        164 if self.circle.take().is_some() => result.push(1000),
                        164 => self.circle = Some(Instant::now()),
                        114 | 115 if self.repeat.is_none() => result.push(k),
                        704 | 248 => result.push(k),
                        _ => {}
                    }
                }
                if self.down.is_empty() {
                    self.combo = false;
                    self.repeat = None
                }
            }
        }
        if self.circle.is_some_and(|t| t.elapsed() >= ms(350)) {
            result.push(164);
            self.circle = None
        }
        for k in [114, 115] {
            if let Some(t) = self.down.get(&k) {
                if let Some(c) = self.down.get(&164) {
                    if !self.combo && t.elapsed().min(c.elapsed()) >= ms(750) {
                        self.combo = true;
                        result.push(k + 1000)
                    }
                } else if !self.combo
                    && self.down.len() == 1
                    && t.elapsed() >= ms(100)
                    && self
                        .repeat
                        .is_none_or(|r| t.elapsed() >= ms(600) && r.elapsed() >= ms(150))
                {
                    self.repeat = Some(Instant::now());
                    result.push(k)
                }
            }
        }
        result
    }
}
const ADAPTER: &str = "/org/bluez/hci0";
fn dbus(path: &str, method: &str, args: &[&str]) -> Option<String> {
    run(
        "/usr/bin/gdbus",
        &[
            &[
                "call",
                "--system",
                "--dest",
                "org.bluez",
                "--object-path",
                path,
                "--method",
                method,
            ][..],
            args,
        ]
        .concat(),
    )
}
pub fn update_alias() -> bool {
    property("Alias", &format!("<'{}'>", profile::current().name))
}
fn property(k: &str, v: &str) -> bool {
    dbus(
        ADAPTER,
        "org.freedesktop.DBus.Properties.Set",
        &["org.bluez.Adapter1", k, v],
    )
    .is_some()
}
#[path = "../../src/music.rs"]
mod music;
pub mod phone;
fn bluez() -> bool {
    if !property("Powered", "<true>") {
        return false;
    }
    let list = pactl(&["list", "short", "modules"]).unwrap_or_default();
    for m in ["module-bluetooth-policy", "module-bluez5-discover"] {
        if !list.contains(m) && pactl(&["load-module", m]).is_none() {
            return false;
        }
    }
    true
}
fn move_streams() {
    let list = pactl(&["list", "sink-inputs"]).unwrap_or_default();
    let modules = pactl(&["list", "short", "modules"]).unwrap_or_default();
    for block in list.split("Sink Input #").skip(1) {
        let id = block.lines().next().unwrap_or("").trim();
        let trigger = block.contains("media.role = \"capsula-live\"");
        let phone = phone::is_input(block, &modules);
        if trigger || phone || block.contains("application.name = \"micro_hal-spk\"") {
            pactl(&[
                "move-sink-input",
                id,
                &sink(phone || trigger || block.contains("media.role = \"music\"")),
            ]);
        }
    }
}
fn local() {
    let _ = fs::remove_file(ROUTE);
    move_streams();
    for l in pactl(&["list", "short", "modules"])
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains("module-combine-sink") && l.contains("sink_name=capsula_both"))
    {
        if let Some(id) = l.split_whitespace().next() {
            pactl(&["unload-module", id]);
        }
    }
}
pub fn watch_route() {
    if let Some((_, target)) = route()
        && pactl(&["list", "short", "sinks"]).is_some_and(|s| !s.contains(&target))
    {
        local()
    }
}
fn bt_helper(args: &[&str]) -> Option<Value> {
    let path = if Path::new("/home/capsula-rs/btoutput").exists() {
        "/home/capsula-rs/btoutput"
    } else {
        "/home/microp/micro_hal/bins/btoutput"
    };
    serde_json::from_str(&run(path, args)?).ok()
}

fn switch_output(mode: &str, addr: &str) -> Result<(), &'static str> {
    let target = format!("bluez_sink.{}.a2dp_sink", addr.replace(':', "_"));
    let ready = || pactl(&["list", "short", "sinks"]).is_some_and(|s| s.contains(&target));
    if !ready() {
        bt_helper(&["connect", addr]);
        for _ in 0..15 {
            if ready() {
                break;
            }
            std::thread::sleep(ms(200))
        }
        if !ready() {
            return Err("no_audio_sink");
        }
    }
    local();
    if let Some(n) = volume() {
        pactl(&["set-sink-volume", &target, &format!("{n}%")]);
    }
    if mode == "both"
        && pactl(&[
            "load-module",
            "module-combine-sink",
            "sink_name=capsula_both",
            &format!("slaves=master,{target}"),
            "rate=44100",
            "channels=2",
        ])
        .is_none()
    {
        return Err("bluetooth_unavailable");
    }
    if store::atomic(Path::new(ROUTE), format!("{mode} {addr}\n").as_bytes()).is_err() {
        local();
        return Err("bluetooth_unavailable");
    }
    move_streams();
    Ok(())
}

fn paired_outputs(devices: Value) -> Option<Vec<Value>> {
    let Value::Array(mut devices) = devices else {
        return None;
    };
    devices.retain(|d| {
        address(string(&d["address"])) && (d["paired"] == true || d["connected"] == true)
    });
    Some(devices)
}

fn player_outputs() -> Result<Vec<Value>, &'static str> {
    bt_helper(&["list"])
        .and_then(paired_outputs)
        .ok_or("Не удалось получить список аудиовыходов")
}

// Called only from an authenticated HTTPS worker. Pairing can take up to 40s.
pub fn bluetooth_panel(data: &Value) -> Result<Value, &'static str> {
    static BUSY: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _lock = BUSY
        .try_lock()
        .map_err(|_| "Дождитесь завершения операции Bluetooth")?;
    let command = string(&data["command"]);
    let addr = string(&data["address"]);
    match command {
        "outputs" => return Ok(json!({"devices":player_outputs()?, "output":audio_output()})),
        "output" => {
            let mode = string(&data["mode"]);
            if mode == "local" && addr.is_empty() {
                local();
            } else if matches!(mode, "music" | "all" | "both") && address(addr) {
                if !player_outputs()?.iter().any(|d| d["address"] == addr) {
                    return Err("Сначала создайте пару во вкладке Bluetooth");
                }
                if !bluez() {
                    return Err("Не удалось включить Bluetooth");
                }
                switch_output(mode, addr).map_err(|reason| match reason {
                    "no_audio_sink" => {
                        "Устройство недоступно. Проверьте питание и подключение Bluetooth."
                    }
                    _ => "Не удалось переключить аудиовыход",
                })?;
            } else {
                return Err("Проверьте режим и аудиовыход");
            }
            return Ok(audio_output());
        }
        "status" | "discover" => (),
        "power" => {
            if !data["enabled"].is_boolean() {
                return Err("Укажите состояние Bluetooth");
            }
            if bt("set_bluetooth", data).get("error").is_some() {
                return Err("Не удалось переключить Bluetooth");
            }
        }
        "pair" | "remove" | "link" | "disconnect" if address(addr) => {
            if bt_helper(&[command, addr]) != Some(Value::Bool(true)) {
                return Err(match command {
                    "pair" => {
                        "Не удалось создать пару. Включите режим сопряжения на устройстве и повторите поиск."
                    }
                    "remove" => "Не удалось удалить устройство",
                    "link" => "Не удалось подключить устройство",
                    _ => "Не удалось отключить устройство",
                });
            }
            if matches!(command, "remove" | "disconnect") {
                watch_route();
            }
        }
        _ => return Err("Проверьте команду и адрес Bluetooth"),
    }
    let op = if command == "discover" {
        "discover"
    } else {
        "status"
    };
    bt_helper(&[op])
        .filter(|v| v["enabled"].is_boolean() && v["devices"].is_array())
        .ok_or(if op == "discover" {
            "Поиск не удался. Проверьте, включён ли Bluetooth."
        } else {
            "Не удалось прочитать состояние Bluetooth"
        })
}

#[test]
fn bluetooth_panel_rejects_invalid_inputs() {
    for payload in [
        json!({"command":"output","mode":"music","address":"invalid"}),
        json!({"command":"output","mode":"local","address":"AA:BB:CC:DD:EE:FF"}),
        json!({"command":"output","mode":"remote","address":"AA:BB:CC:DD:EE:FF"}),
        json!({"command":"pair","address":"invalid"}),
        json!({"command":"remove","address":"AA:BB:CC:DD:EE:ZZ"}),
        json!({"command":"power","enabled":"false"}),
        json!({"command":"connect","address":"AA:BB:CC:DD:EE:FF"}),
    ] {
        assert!(bluetooth_panel(&payload).is_err());
    }
}
pub fn bt(name: &str, a: &Value) -> Value {
    let fail = err("bluetooth_unavailable");
    if name == "set_bluetooth" {
        let Some(enabled) = a["enabled"].as_bool() else {
            return err("invalid_arguments");
        };
        if !enabled {
            if route().is_some() {
                local()
            }
            property("Discoverable", "<false>");
            property("Pairable", "<false>");
            if !property("Powered", "<false>") {
                return fail;
            }
            return json!({"bluetooth_enabled":false});
        }
        if !bluez()
            || !update_alias()
            || !property("Discoverable", "<true>")
            || !property("Pairable", "<true>")
        {
            return fail;
        }
        return json!({"bluetooth_enabled":true,"pairing_name":profile::current().name,"connected":pactl(&["list","short","cards"]).is_some_and(|v|v.contains("bluez_card."))});
    }
    let mode = string(&a["mode"]);
    if mode == "local" {
        local();
        return json!({"mode":"local"});
    }
    if !bluez() {
        return fail;
    }
    let helper = |args: &[&str]| bt_helper(args).unwrap_or_else(|| err("bluetooth_unavailable"));
    let label = string(&a["device"]).trim().to_lowercase();
    for cmd in ["list", "scan"] {
        if name == "find_audio_outputs" && cmd == "list" {
            continue;
        }
        let data = helper(&[cmd]);
        let Some(devices) = data.as_array() else {
            return data;
        };
        let choices: Vec<_> = devices
            .iter()
            .take(12)
            .map(|v| json!({"name":v["name"],"paired":v["paired"],"connected":v["connected"]}))
            .collect();
        if name == "find_audio_outputs" {
            return json!({"devices":choices});
        }
        if !matches!(mode, "all" | "both" | "music") {
            return err("invalid_arguments");
        }
        let found: Vec<_> = devices
            .iter()
            .filter(|d| {
                if label.is_empty() {
                    d["paired"] == true
                } else {
                    label
                        .split_whitespace()
                        .all(|w| string(&d["name"]).to_lowercase().contains(w))
                }
            })
            .collect();
        if found.is_empty() && cmd == "list" && !label.is_empty() {
            continue;
        }
        if found.len() != 1 {
            return json!({"error":"choose_receiver","devices":choices});
        }
        let addr = string(&found[0]["address"]);
        if !address(addr) {
            return fail;
        }
        if let Err(reason) = switch_output(mode, addr) {
            return err(reason);
        }
        return json!({"device":found[0]["name"],"mode":mode});
    }
    fail
}

#[test]
fn double_press_emits_only_one_toggle() {
    use std::{
        io::Write,
        os::{fd::OwnedFd, unix::net::UnixStream},
    };
    let (input, mut events) = UnixStream::pair().unwrap();
    input.set_nonblocking(true).unwrap();
    let mut keys = Keys {
        file: fs::File::from(OwnedFd::from(input)),
        down: Default::default(),
        repeat: None,
        circle: None,
        combo: false,
    };
    let mut click = || {
        for value in [1, 0] {
            let mut event = [0; 24];
            event[16] = 1;
            event[18] = 164;
            event[20] = value;
            events.write_all(&event).unwrap();
        }
    };
    click();
    assert!(keys.poll().is_empty());
    click();
    assert_eq!(keys.poll(), [1000]);
    assert!(keys.circle.is_none());
    click();
    assert!(keys.poll().is_empty());
    keys.circle = Some(Instant::now() - ms(351));
    assert_eq!(keys.poll(), [164]);
}

#[test]
fn player_output_selection() {
    for mode in ["all", "both", "music"] {
        let route = format!("{mode} AA:BB:CC:DD:EE:FF\n");
        assert_eq!(parse_output(&route), Some((mode, "AA:BB:CC:DD:EE:FF")));
    }
    assert!(parse_output("music unknown").is_none());
    assert!(parse_output("unknown AA:BB:CC:DD:EE:FF").is_none());
    let list = json!([
        {"name":"Speaker","address":"AA:BB:CC:DD:EE:FF","paired":true},
        {"name":"Speaker","address":"AA:BB:CC:DD:EE:01","connected":true},
        {"name":"Speaker","address":"AA:BB:CC:DD:EE:02","paired":false},
    ]);
    assert_eq!(
        paired_outputs(list.clone()).unwrap(),
        vec![list[0].clone(), list[1].clone()]
    );
}
