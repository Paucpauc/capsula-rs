//! One supervisor per service. The child never waits for the network.
mod syslog;

use std::fs;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use syslog::Logger;

static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
    fn kill(pid: i32, sig: i32) -> i32;
}

extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Relaxed);
}

fn stopping() -> bool {
    STOP.load(Ordering::Relaxed)
}

fn pause(seconds: u64) {
    for _ in 0..seconds * 5 {
        if stopping() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

struct Output<'a> {
    stream: UnixStream,
    child: &'a mut Child,
}

impl Read for Output<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while !stopping() {
            match self.stream.read(buf) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    // A grandchild may have inherited a copy of the output fd.
                    if self.child.try_wait()?.is_some() {
                        break;
                    }
                }
                result => return result,
            }
        }
        Ok(0)
    }
}

fn run(
    cmd: &mut Command,
    pid_file: &std::path::Path,
    log: &mut Logger,
    sup: &mut Logger,
) -> io::Result<()> {
    let (input, output) = UnixStream::pair()?;
    input.set_read_timeout(Some(Duration::from_millis(500)))?;
    let stdout = OwnedFd::from(output);
    let stderr = stdout.try_clone()?;
    let mut child = cmd.stdout(stdout).stderr(stderr).process_group(0).spawn()?;
    // Command retains its Stdio descriptors unless explicitly replaced.
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    let pid = child.id();
    let result = (|| {
        fs::write(pid_file, format!("{pid}\n"))?;
        sup.send(format!("started pid={pid}").as_bytes());
        syslog::messages(
            Output {
                stream: input,
                child: &mut child,
            },
            |line| log.send(line),
        )
    })();
    // Terminate only this service's process group, including audio helpers.
    // SAFETY: process_group(0) made the child its own process group leader.
    unsafe {
        kill(-(pid as i32), 15);
    }
    for _ in 0..20 {
        if child.try_wait()?.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if child.try_wait()?.is_none() {
        child.kill()?;
    }
    let status = child.wait()?;
    let _ = fs::remove_file(pid_file);
    sup.send(format!("stopped pid={pid} {status}").as_bytes());
    result
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let tag = args.next().unwrap_or_default();
    let url = args.next().unwrap_or_default();
    if !matches!(tag.as_str(), "micro_agent" | "micro_ui" | "micro_player") {
        return Err(io::Error::other("unknown service"));
    }
    let mut log = Logger::new(&url, &tag);
    let mut sup = Logger::new(&url, &format!("{tag}_sup"));
    let program = args
        .next()
        .ok_or_else(|| io::Error::other("missing command"))?;
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null());
    let pid_file = std::env::temp_dir().join(format!("{tag}.pid"));
    // SAFETY: the handler only sets a lock-free atomic flag.
    unsafe {
        if signal(15, stop) == usize::MAX || signal(2, stop) == usize::MAX {
            return Err(io::Error::last_os_error());
        }
    }
    let mut delay = 1;
    while !stopping() {
        if tag == "micro_agent"
            && Command::new("pgrep")
                .args(["-x", "voice-agent"])
                .stdout(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        {
            sup.send(b"waiting for voice-agent to stop");
            pause(10);
            continue;
        }
        let start = Instant::now();
        if let Err(e) = run(&mut cmd, &pid_file, &mut log, &mut sup) {
            sup.send(format!("service error: {e}").as_bytes());
        }
        if stopping() {
            break;
        }
        if start.elapsed().as_secs() >= 60 {
            delay = 1;
        }
        sup.send(format!("restarting in {delay}s").as_bytes());
        pause(delay);
        delay = (delay * 2).min(60);
    }
    Ok(())
}
