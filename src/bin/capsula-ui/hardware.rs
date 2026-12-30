//! AArch64 glibc ABI of the three drivers already installed on the speaker.
use crate::display::Clock;
use std::ffi::{CStr, CString, c_char};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io, process, ptr};

use std::ffi::c_void;
use std::sync::OnceLock;

#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> i32;
    fn localtime_r(t: *const i64, out: *mut LocalTime) -> *mut LocalTime;
}

// Resolve the ABI once. These libraries ship without SONAMEs and live outside
// the loader's system search path. Successful handles live until process exit.
macro_rules! driver {
    ($ty:ident, $path:literal, $(fn $name:ident($($arg:ident:$t:ty),* $(,)?) -> $ret:ty;)+) => {
        struct $ty { $($name:unsafe extern "C" fn($($t),*) -> $ret,)+ }
        impl $ty {
            fn load()->io::Result<&'static Self> {
                static INSTANCE:OnceLock<Result<$ty,&'static str>>=OnceLock::new();
                INSTANCE.get_or_init(|| {
                    // SAFETY: the symbol names and signatures match the device HAL.
                    unsafe {
                        let handle=dlopen($path.as_ptr(),2);
                        if handle.is_null(){return Err(stringify!($ty));}
                        Ok(Self {
                            $($name: {
                                let sym=dlsym(handle,concat!(stringify!($name),"\0").as_ptr().cast());
                                if sym.is_null(){dlclose(handle);return Err(stringify!($name));}
                                std::mem::transmute::<*mut c_void,unsafe extern "C" fn($($t),*) -> $ret>(sym)
                            },)+
                        })
                    }
                }).as_ref().map_err(|name|io::Error::other(format!("driver unavailable: {name}")))
            }
        }
    };
}
#[rustfmt::skip]
driver!(
    DisplayApi,
    c"/home/microp/micro_hal/bins/libc_display.so",
    fn display_open(path: *const c_char) -> i32;
    fn display_count(fd: i32) -> i32;
    fn display_frame() -> *mut u8;
    fn display_write_frame(fd: i32) -> i32;
    fn display_close(fd: i32) -> i32;
);
#[rustfmt::skip]
driver!(
    RingApi,
    c"/home/microp/micro_hal/bins/libc_ring.so",
    fn ring_open(path: *const c_char) -> i32;
    fn ring_count(fd: i32) -> i32;
    fn ring_frame() -> *mut u8;
    fn ring_write_frame(fd: i32, len: i32) -> i32;
    fn ring_close(fd: i32) -> i32;
);
#[rustfmt::skip]
driver!(
    SpectrumApi,
    c"/home/microp/micro_ui/bins/libc_spectrum.so",
    fn spectrum_start(
        server: *const c_char,
        source: *const c_char,
        rate: i32,
        channels: i32,
        hop: i32,
    ) -> i32;
    fn spectrum_stop() -> i32;
    fn spectrum_count() -> i32;
    fn spectrum_bands() -> *const u8;
    fn spectrum_state() -> i32;
    fn spectrum_age_ms() -> i32;
    fn spectrum_latency_ms() -> i32;
    fn spectrum_error() -> *const c_char;
);

#[repr(C)]
#[derive(Default)]
struct LocalTime {
    sec: i32,
    min: i32,
    hour: i32,
    day: i32,
    month: i32,
    year: i32,
    weekday: i32,
    yearday: i32,
    dst: i32,
    offset: i64,
    zone: *const c_char,
}
pub fn clock() -> Clock {
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let mut tm = LocalTime::default();
    // SAFETY: time_t is i64 and LocalTime has the glibc struct tm layout on ARM64.
    unsafe {
        localtime_r(&epoch, &mut tm);
    }
    Clock {
        day: tm.day as u8,
        month: (tm.month + 1) as u8,
        hour: tm.hour as u8,
        minute: tm.min as u8,
        second: tm.sec as u8,
    }
}

pub fn lux() -> Option<f64> {
    fs::read_to_string("/sys/devices/platform/soc/ffd00000.cbus/ffd1e000.i2c/i2c-0/0-0029/iio:device0/in_illuminance_both_input").ok()?.trim().parse().ok()
}

// Keep micro_hal's directory lock protocol so the Python fallback can take over.
struct Lock(PathBuf);
impl Lock {
    fn acquire(name: &str) -> io::Result<Self> {
        let path = PathBuf::from(format!("/tmp/micro_hal_{name}.lock"));
        let pid = path.join("pid");
        let create = || fs::DirBuilder::new().mode(0o700).create(&path);
        if let Err(e) = create() {
            let meta = fs::symlink_metadata(&path)?;
            if !meta.is_dir() {
                return Err(e);
            }
            let owner = fs::read_to_string(&pid)
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok());
            let busy = match owner {
                Some(id) => Path::new(&format!("/proc/{id}")).exists(),
                None => meta
                    .modified()?
                    .elapsed()
                    .is_ok_and(|age| age.as_secs() < 11),
            };
            if busy {
                return Err(io::Error::other(format!("{name} busy")));
            }
            if pid.exists() {
                fs::remove_file(&pid)?;
            }
            fs::remove_dir(&path)?;
            create()?;
        }
        let lock = Self(path);
        fs::write(pid, process::id().to_string())?;
        Ok(lock)
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("pid"));
        let _ = fs::remove_dir(&self.0);
    }
}

pub struct Devices {
    _locks: [Lock; 2],
    display_api: &'static DisplayApi,
    ring_api: &'static RingApi,
    display: i32,
    ring: i32,
    digits: *mut u8,
    pixels: *mut u8,
}
impl Devices {
    pub fn open() -> io::Result<Self> {
        if process::Command::new("pgrep")
            .args(["-x", "voice-agent"])
            .output()?
            .status
            .success()
        {
            return Err(io::Error::other("stock voice-agent is active"));
        }
        let display_api = DisplayApi::load()?;
        let ring_api = RingApi::load()?;
        let locks = [Lock::acquire("ring")?, Lock::acquire("display")?];
        // SAFETY: NUL-terminated device paths. Check counts and pointers before writing.
        unsafe {
            let dev = Self {
                _locks: locks,
                display_api,
                ring_api,
                display: (display_api.display_open)(c"/dev/is31fl32xx".as_ptr()),
                ring: (ring_api.ring_open)(c"/dev/topleds".as_ptr()),
                digits: (display_api.display_frame)(),
                pixels: (ring_api.ring_frame)(),
            };
            if dev.display < 0
                || dev.ring < 0
                || (dev.display_api.display_count)(dev.display) != 30
                || (dev.ring_api.ring_count)(dev.ring) != 36
                || dev.digits.is_null()
                || dev.pixels.is_null()
            {
                return Err(io::Error::other("unexpected LED device or channel count"));
            }
            Ok(dev)
        }
    }
    pub fn display(&mut self, data: &[u8; 30]) -> io::Result<()> {
        // SAFETY: stable driver-owned frame, exclusive access from the event loop.
        unsafe {
            ptr::copy_nonoverlapping(data.as_ptr(), self.digits, 30);
            if (self.display_api.display_write_frame)(self.display) != 0 {
                return Err(io::Error::other("display ioctl"));
            }
        }
        Ok(())
    }
    pub fn ring(&mut self, data: &[u8; 36]) -> io::Result<()> {
        // SAFETY: same invariant as display, with 36 channels.
        unsafe {
            ptr::copy_nonoverlapping(data.as_ptr(), self.pixels, 36);
            if (self.ring_api.ring_write_frame)(self.ring, 36) != 0 {
                return Err(io::Error::other("ring ioctl"));
            }
        }
        Ok(())
    }
}
impl Drop for Devices {
    fn drop(&mut self) {
        // SAFETY: only close valid handles held by this instance.
        unsafe {
            if self.display >= 0 {
                (self.display_api.display_close)(self.display);
            }
            if self.ring >= 0 {
                (self.ring_api.ring_close)(self.ring);
            }
        }
    }
}

fn pulse() -> CString {
    if let Ok(addr) = std::env::var("PULSE_SERVER") {
        return CString::new(addr).unwrap_or_default();
    }
    let sockets = |folder: &str, sub: &str| {
        fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| folder != "/tmp" || e.file_name().as_encoded_bytes().starts_with(b"pulse-"))
            .map(|e| e.path().join(sub))
            .filter(|p| p.metadata().is_ok_and(|m| m.file_type().is_socket()))
            .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
    };
    sockets("/run/user", "pulse/native")
        .or_else(|| sockets("/tmp", "native"))
        .and_then(|p| CString::new(format!("unix:{}", p.display())).ok())
        .unwrap_or_default()
}

#[derive(Default)]
pub struct Spectrum {
    api: Option<&'static SpectrumApi>,
    running: bool,
    last_need: u64,
    retry: u64,
    check: u64,
    last: Option<[u8; 6]>,
    server: CString,
}

impl Spectrum {
    fn stop(&mut self) {
        // SAFETY: the driver is only operated by this event loop.
        if self.running
            && let Some(api) = self.api
        {
            unsafe {
                (api.spectrum_stop)();
            }
        }
        self.running = false;
        self.last = None;
    }
    pub fn tick(&mut self, now: u64, need: bool) {
        if !need {
            if now.saturating_sub(self.last_need) >= 5000 {
                self.stop();
                self.retry = 0;
            }
            return;
        }
        self.last_need = now;
        if now < self.retry {
            return;
        }
        let api = match SpectrumApi::load() {
            Ok(api) => api,
            Err(e) => {
                eprintln!("{e}");
                self.retry = now + 10000;
                return;
            }
        };
        self.api = Some(api);
        // SAFETY: all pointers live at least until the corresponding stop.
        unsafe {
            if self.running && now >= self.check {
                self.check = now + 5000;
                if (api.spectrum_state)() == 3 {
                    self.stop();
                }
            }
            if !self.running && now >= self.retry {
                self.server = pulse();
                self.running = (api.spectrum_count)() == 6
                    && (api.spectrum_start)(
                        self.server.as_ptr(),
                        c"master.monitor".as_ptr(),
                        48000,
                        2,
                        0,
                    ) == 0;
                self.check = now + 5000;
                if !self.running {
                    self.retry = now + 10000;
                    eprintln!("spectrum unavailable");
                }
            }
        }
    }
    pub fn sample(&mut self) -> Option<[u8; 6]> {
        if !self.running {
            return None;
        }
        let api = self.api?;
        // SAFETY: the checked ABI returns six bytes owned by the driver.
        unsafe {
            if (0..=2000).contains(&(api.spectrum_age_ms)()) {
                let ptr = (api.spectrum_bands)();
                if !ptr.is_null() {
                    self.last = Some(ptr.cast::<[u8; 6]>().read());
                    return self.last;
                }
            }
        }
        self.last.map(|_| [0; 6])
    }
    pub fn status(&self) -> String {
        if !self.running {
            return crate::OFF.to_string();
        }
        let Some(api) = self.api else {
            return crate::OFF.into();
        };
        let bands = self
            .last
            .map_or_else(|| "-".into(), |b| b.map(|v| v.to_string()).join(","));
        // SAFETY: the driver's error is a nullable NUL-terminated string.
        unsafe {
            let err = (api.spectrum_error)();
            let error = if err.is_null() {
                String::new()
            } else {
                CStr::from_ptr(err).to_string_lossy().replace(' ', "_")
            };
            format!(
                "spec_state={} spec_ready={} spec_age={} spec_lat={} spec_bands={bands} spec_error={error}",
                (api.spectrum_state)(),
                if self.last.is_some() { "on" } else { "off" },
                (api.spectrum_age_ms)(),
                (api.spectrum_latency_ms)()
            )
        }
    }
}
impl Drop for Spectrum {
    fn drop(&mut self) {
        self.stop();
    }
}
