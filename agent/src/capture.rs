//! One continuous Speex stream for wake detection and Live.
use std::{
    ffi::c_void,
    time::{Duration, Instant},
};

const FRAME: usize = 640;
const HISTORY: usize = 100;
const BATCH: usize = 5;

struct Ring {
    audio: Box<[[u8; FRAME]]>,
    written: usize,
    read: usize,
}
impl Default for Ring {
    fn default() -> Self {
        Self {
            audio: vec![[0; FRAME]; HISTORY + BATCH].into_boxed_slice(),
            written: 0,
            read: 0,
        }
    }
}
impl Ring {
    fn push(&mut self, buf: &[u8]) -> bool {
        if self.read != self.written
            || buf.len() > FRAME * BATCH
            || !buf.len().is_multiple_of(FRAME)
        {
            return false;
        }
        for chunk in buf.as_chunks::<FRAME>().0 {
            self.audio[self.written % (HISTORY + BATCH)].copy_from_slice(chunk);
            self.written += 1;
        }
        true
    }
    // Negative offsets select captured history. Zero and positive offsets
    // select unread frames that must be transferred when Live takes over.
    fn at(&self, index: i32) -> *const u8 {
        let pos = self.read.checked_add_signed(index as isize);
        match pos {
            Some(p) if p >= self.read.saturating_sub(HISTORY) && p < self.written => {
                self.audio[p % (HISTORY + BATCH)].as_ptr()
            }
            _ => std::ptr::null(),
        }
    }
}

pub struct Capture {
    close: unsafe extern "C" fn() -> i32,
    handle: *mut c_void,
    read: unsafe extern "C" fn() -> i32,
    raw: unsafe extern "C" fn() -> *const u8,
    ring: Ring,
}
impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: paired with one successful dlopen. The handle stays open until capture stops.
        unsafe {
            (self.close)();
            libc::dlclose(self.handle);
        }
    }
}
impl Capture {
    pub fn load() -> Option<Self> {
        // SAFETY: the two signatures match live_mic.py. Load the library
        // once for both wake detection and live streaming.
        unsafe {
            let handle = libc::dlopen(
                c"/home/microp/micro_hal/bins/liblive_mic.so".as_ptr(),
                libc::RTLD_NOW,
            );
            if handle.is_null() {
                return None;
            }
            let read = libc::dlsym(handle, c"live_read".as_ptr());
            let raw = libc::dlsym(handle, c"live_raw".as_ptr());
            let open = libc::dlsym(handle, c"live_open_speex".as_ptr());
            let close = libc::dlsym(handle, c"live_close".as_ptr());
            if read.is_null()
                || raw.is_null()
                || open.is_null()
                || close.is_null()
                || std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(open)() != 0
            {
                libc::dlclose(handle);
                return None;
            }
            Some(Self {
                handle,
                close: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(close),
                read: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> i32>(read),
                raw: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> *const u8>(raw),
                ring: Ring::default(),
            })
        }
    }
    pub fn frame(&mut self) -> Option<[u8; 640]> {
        if self.next() != 0 {
            return None;
        }
        Some(self.ring.audio[(self.ring.read - 1) % (HISTORY + BATCH)])
    }
    pub fn history(&self, samples: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for i in (1..=samples.min(32000).div_ceil(320)).rev() {
            let p = self.ring.at(-(i as i32));
            if !p.is_null() {
                out.extend_from_slice(unsafe { std::slice::from_raw_parts(p, 640) })
            }
        }
        out.drain(..out.len().saturating_sub(samples * 2));
        out
    }
    fn next(&mut self) -> i32 {
        let start = Instant::now();
        while self.ring.read == self.ring.written {
            // SAFETY: called only between LiveMic.open and close/handoff on
            // the mic thread. The driver publishes up to 1600 mono samples.
            let samples = unsafe { (self.read)() };
            if samples == 0 {
                if start.elapsed() > Duration::from_millis(1500) {
                    return -1;
                }
                std::thread::sleep(Duration::from_millis(3));
                continue;
            }
            if !(320..=1600).contains(&samples) || samples % 320 != 0 {
                return -1;
            }
            let p = unsafe { (self.raw)() };
            if p.is_null() {
                return -1;
            }
            let data = unsafe { std::slice::from_raw_parts(p, samples as usize * 2) };
            if !self.ring.push(data) {
                return -1;
            }
        }
        self.ring.read += 1;
        0
    }
}

#[test]
fn handoff_after_wrap() {
    let mut ring = Ring::default();
    for i in 0..210 {
        assert!(ring.push(&[i as u8; FRAME]));
        ring.read += 1;
    }
    assert!(ring.push(&[211; FRAME * 5]));
    assert!(!ring.push(&[0; FRAME]));
    assert!(ring.at(-101).is_null());
    assert!(ring.at(5).is_null());
    for i in -100..5 {
        assert_eq!(
            unsafe { *ring.at(i) },
            if i < 0 { (210 + i) as u8 } else { 211 }
        );
    }
}
