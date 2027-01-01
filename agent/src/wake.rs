use super::*;
use crate::stream::Session;
use std::{
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    process::{Child, Stdio},
};

#[cfg(target_os = "linux")]
use std::os::unix::process::CommandExt;
static SHERPA: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| Path::new("/home/sherpa/start.sh").is_file());
pub fn engine() -> &'static str {
    if *SHERPA { "Sherpa" } else { "TinyASR" }
}
pub fn root() -> &'static Path {
    Path::new(if *SHERPA {
        "/home/sherpa"
    } else {
        "/home/tinyasr"
    })
}
pub fn installed() -> bool {
    if *SHERPA {
        root().join("stream").is_file()
    } else {
        root().join("streaming").exists()
    }
}
const RUNTIME: &str = "/tmp/capsula-asr";

fn private_listener(dir: &Path) -> io::Result<(String, UnixListener)> {
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other("ASR runtime permissions"));
    }
    // Only our process can own this PID. A leftover socket may survive SIGKILL.
    let path = dir.join(format!("worker-{}", std::process::id()));
    if path
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_socket())
    {
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    listener.set_nonblocking(true)?;
    Ok((path.to_string_lossy().into_owned(), listener))
}

pub struct Worker {
    child: Child,
    path: String,
    listener: UnixListener,
    conn: Option<UnixStream>,
    pub session: Session,
    started: Instant,
}
impl Worker {
    pub fn start() -> io::Result<Self> {
        if fs::metadata(root())?.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other("ASR permissions"));
        }
        let avail = fs::read_to_string("/proc/meminfo")?
            .lines()
            .find_map(|l| {
                l.strip_prefix("MemAvailable:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
            .unwrap_or(0);
        if avail < (if *SHERPA { 125 } else { 78 }) * 1024 {
            return Err(io::Error::other("ASR memory"));
        }
        let (path, listener) = private_listener(Path::new(RUNTIME))?;
        let warm = !*SHERPA && root().join("stream-warm").exists();
        let mut cmd = Command::new(if *SHERPA {
            "/bin/sh"
        } else if warm {
            "/home/tinyasr/stream-warm"
        } else {
            "/home/tinyasr/stream"
        });
        let profile = profile::current();
        let hints = profile.commands();
        println!("{} command hints={}", engine(), hints.lines().count());
        if *SHERPA {
            cmd.arg("start.sh");
        }
        cmd.env("CAPSULA_COMMANDS", hints)
            .current_dir(root())
            .arg(&path)
            .env("MALLOC_ARENA_MAX", "1")
            .stdout(Stdio::null())
            .stderr(if *SHERPA {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .stdin(Stdio::null());
        if warm {
            cmd.arg("--reuse");
        }
        // SAFETY: only async-signal-safe platform calls between fork and exec.
        #[cfg(target_os = "linux")]
        unsafe {
            let bytes = if *SHERPA {
                180 * 1024 * 1024
            } else {
                110000 * 1024
            };
            cmd.pre_exec(move || {
                let limit = libc::rlimit {
                    rlim_cur: bytes,
                    rlim_max: bytes,
                };
                if libc::setrlimit(libc::RLIMIT_AS, &limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
                libc::nice(10);
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0);
                Ok(())
            });
        }
        let child = cmd.spawn().inspect_err(|_| {
            let _ = fs::remove_file(&path);
        })?;
        Ok(Self {
            path,
            child,
            listener,
            session: Session::new(profile.recent_context),
            conn: None,
            started: Instant::now(),
        })
    }
    pub fn park(&mut self) {
        self.conn = None;
        self.session = Session::new(profile::current().recent_context);
        self.started = Instant::now();
    }
    pub fn tick(&mut self, pcm: &[u8]) -> Option<Option<detect::Action>> {
        if self.conn.is_none() {
            match self.listener.accept() {
                Ok((c, _)) => {
                    c.set_nonblocking(true).ok()?;
                    self.conn = Some(c);
                }
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        && self.started.elapsed().as_secs() < if *SHERPA { 90 } else { 5 }
                        && self.child.try_wait().ok()?.is_none() =>
                {
                    return Some(None);
                }
                _ => return None,
            }
        }
        let code = self.session.step(self.conn.as_ref()?, pcm).ok()?;
        web::preview_frame(pcm);
        Some(code)
    }
    pub fn wake_samples(&self) -> usize {
        let start = self.session.detector.last_name;
        let samples = self
            .session
            .frames
            .saturating_sub((start * 16000.).round() as u64);
        if start >= 0. && samples <= 32000 {
            samples as usize
        } else {
            0
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.path);
    }
}

#[test]
fn listener_survives_stale_socket() {
    let dir = std::env::temp_dir().join(format!("capsula-test-{}", std::process::id()));
    let (path, socket) = private_listener(&dir).unwrap();
    drop(socket);
    let (next, socket) = private_listener(&dir).unwrap();
    assert_eq!(path, next);
    drop(socket);
    fs::remove_file(&path).unwrap();
    fs::write(&path, b"keep").unwrap();
    assert!(private_listener(&dir).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"keep");
    fs::remove_file(&path).unwrap();
    fs::remove_dir(dir).unwrap();
}
