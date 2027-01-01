use crate::{Error, Result, decoder::Format};
use std::{
    fs,
    io::Write,
    os::fd::AsRawFd,
    os::unix::fs::FileTypeExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

fn pulse() -> Option<String> {
    if let Ok(addr) = std::env::var("PULSE_SERVER") {
        return Some(addr);
    }
    let search = |dir: &str, suffix: &str| {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| dir != "/tmp" || e.file_name().as_encoded_bytes().starts_with(b"pulse-"))
            .map(|e| e.path().join(suffix))
            .filter(|p| {
                p.metadata().is_ok_and(|m| {
                    m.file_type().is_socket() && std::os::unix::net::UnixStream::connect(p).is_ok()
                })
            })
            .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
    };
    let path = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .map(|p| p.join("pulse/native"))
        .filter(|p| p.exists())
        .or_else(|| search("/run/user", "pulse/native"))
        .or_else(|| search("/tmp", "native"))?;
    Some(format!("unix:{}", path.display()))
}
fn route(config: &str, sinks: &str) -> String {
    let mut fields = config.split_whitespace();
    let mode = fields.next().unwrap_or("");
    let address = fields.next().unwrap_or("");
    let target = format!("bluez_sink.{}.a2dp_sink", address.replace(':', "_"));
    let available = |s: &str| {
        sinks
            .lines()
            .any(|l| l.split_whitespace().nth(1) == Some(s))
    };
    if mode == "music" && address.starts_with("cast:") && available("capsula_cast") {
        return "capsula_cast".into();
    }
    if available(&target) {
        match mode {
            "both" if available("capsula_both") => return "capsula_both".into(),
            "music" | "all" => return target,
            _ => {}
        }
    }
    "master".into()
}
fn config() -> String {
    fs::read_to_string("/tmp/capsula-bt-output").unwrap_or_default()
}
fn sink(server: &str, config: &str) -> String {
    if !config.is_empty()
        && let Ok(out) = Command::new("/usr/bin/pactl")
            .env("PULSE_SERVER", server)
            .args(["list", "short", "sinks"])
            .output()
    {
        return route(config, &String::from_utf8_lossy(&out.stdout));
    }
    "master".into()
}

#[path = "../../src/music.rs"]
mod music;
use music::music_volume;

pub struct Output {
    child: Option<Child>,
    fmt: Format,
    route: String,
    checked: Instant,
    drain_start: Option<Instant>,
    deadline: Instant,
    bytes_per_sec: usize,
}
impl Output {
    pub fn open(fmt: Format, simulate: bool) -> Result<Self> {
        let route = if simulate { String::new() } else { config() };
        let child = if simulate {
            None
        } else {
            let server = pulse().ok_or(Error::Speaker)?;
            let volume =
                music_volume(&fs::read_to_string("/home/a_settings.ini").unwrap_or_default());
            let mut child = Command::new("/usr/bin/pacat")
                .env("PULSE_SERVER", &server)
                .args([
                    "--playback",
                    "--raw",
                    "--format=s16le",
                    "--client-name=micro_hal-spk",
                    "--property=media.role=music",
                    "--latency-msec=120",
                ])
                .arg(format!("--volume={volume}"))
                .arg(format!("--device={}", sink(&server, &route)))
                .arg(format!("--rate={}", fmt.rate))
                .arg(format!("--channels={}", fmt.channels))
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .map_err(|_| Error::Speaker)?;
            let fd = child.stdin.as_ref().unwrap().as_raw_fd();
            // SAFETY: the descriptor belongs to this child pipe and remains open.
            if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Speaker);
            }
            Some(child)
        };
        Ok(Self {
            child,
            fmt,
            route,
            checked: Instant::now(),
            deadline: Instant::now(),
            drain_start: None,
            bytes_per_sec: fmt.bytes(1000),
        })
    }

    pub fn write(&mut self, buf: &[u8]) -> Result<usize> {
        if self.child.is_some() && self.checked.elapsed() >= Duration::from_millis(150) {
            self.checked = Instant::now();
            if config() != self.route {
                *self = Self::open(self.fmt, false)?;
            }
        }
        if Instant::now() < self.deadline {
            return Ok(0);
        }
        let n = if let Some(child) = &mut self.child {
            match child.stdin.as_mut().ok_or(Error::Speaker)?.write(buf) {
                Ok(n) if n > 0 => n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(0),
                _ => return Err(Error::Speaker),
            }
        } else {
            buf.len()
        };
        // Pace writes instead of using a large OS pipe as a second audio queue.
        self.deadline = self
            .deadline
            .max(Instant::now() - Duration::from_millis(80))
            + Duration::from_secs_f64(n as f64 / self.bytes_per_sec as f64);
        Ok(n)
    }

    pub fn drained(&mut self) -> Result<bool> {
        let Some(child) = &mut self.child else {
            return Ok(Instant::now() >= self.deadline);
        };
        child.stdin.take();
        let since = self.drain_start.get_or_insert_with(Instant::now);
        match child.try_wait().map_err(|_| Error::Speaker)? {
            Some(exit) if exit.success() => Ok(true),
            None if since.elapsed() < Duration::from_secs(4) => Ok(false),
            _ => Err(Error::Speaker),
        }
    }
}
impl Drop for Output {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
#[test]
fn routes() {
    let sinks = "1 master\n2 bluez_sink.AA_BB.a2dp_sink\n3 capsula_both";
    assert_eq!(route("music cast:abc", sinks), "master");
    assert_eq!(
        route("music cast:abc", &format!("{sinks}\n4 capsula_cast")),
        "capsula_cast"
    );
    assert_eq!(route("local -\nall AA:BB", sinks), "master");
    assert_eq!(route("both AA:BB", sinks), "capsula_both");
    assert_eq!(route("music AA:BB", sinks), "bluez_sink.AA_BB.a2dp_sink");
    assert_eq!(route("all AA:CC", sinks), "master");
}
