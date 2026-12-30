use crate::{Error, Result, tags};
use std::{
    collections::VecDeque,
    ffi::{CString, c_void},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Format {
    pub rate: u32,
    pub channels: u32,
}
impl Format {
    fn checked(rate: u32, channels: u32) -> Result<Self> {
        if !(8000..=192000).contains(&rate) || !(1..=2).contains(&channels) {
            return Err(Error::Format);
        }
        Ok(Self { rate, channels })
    }
    pub fn bytes(self, ms: u32) -> usize {
        (self.rate as u64 * self.channels as u64 * 2 * ms as u64 / 1000) as usize
    }
}

#[derive(Default)]
pub struct Decoder {
    pending: Vec<u8>,
    skip: usize,
    tags: u8,
    inner: Option<Codec>,
    pub format: Option<Format>,
    pub title: Option<String>,
    pub flac: bool,
}
enum Codec {
    Wave(usize),
    Native(Native),
}

impl Decoder {
    pub fn feed(&mut self, mut bytes: &[u8], out: &mut VecDeque<u8>) -> Result<()> {
        let skip = self.skip.min(bytes.len());
        self.skip -= skip;
        bytes = &bytes[skip..];
        if bytes.is_empty() {
            return Ok(());
        }
        if self.inner.is_none() {
            self.pending.extend_from_slice(bytes);
            if self.pending.len() > 128 * 1024 {
                return Err(Error::Format);
            }
            let b = &self.pending[..];
            if b.len() < 12 {
                return Ok(());
            }
            if b.starts_with(b"ID3") {
                if self.tags >= 8 {
                    return Err(Error::Format);
                }
                let n = tags::size(b).ok_or(Error::Format)?;
                if n > 65536 && n > b.len() {
                    self.tags += 1;
                    self.skip = n - b.len();
                    self.pending.clear();
                    return Ok(());
                }
                if b.len() < n {
                    return Ok(());
                }
                self.tags += 1;
                self.title = tags::id3(&b[..n]);
                let rest = b[n..].to_vec();
                self.pending.clear();
                return self.feed(&rest, out);
            }
            let mut offset = 0;
            if b.starts_with(b"RIFF") && &b[8..12] == b"WAVE" {
                let Some((fmt, pos, len)) = wave(b)? else {
                    return Ok(());
                };
                self.format = Some(fmt);
                self.inner = Some(Codec::Wave(len));
                offset = pos;
            } else {
                let (name, prefix, hint) = if b.starts_with(b"fLaC") {
                    // miniflac may stall when a read ends in metadata padding.
                    // Deliver the complete header with the start of the first frame.
                    let mut pos = 4;
                    loop {
                        let Some(header) = b.get(pos..pos + 4) else {
                            return Ok(());
                        };
                        pos +=
                            4 + u32::from_be_bytes([0, header[1], header[2], header[3]]) as usize;
                        if pos > 120 * 1024 {
                            return Err(Error::Format);
                        }
                        if header[0] & 128 != 0 {
                            break;
                        }
                    }
                    if b.len() < pos + 8 {
                        return Ok(());
                    }
                    self.flac = true;
                    ("flac", "flac", 44100)
                } else if b.starts_with(b"OggS") {
                    if b.len() < 64 {
                        return Ok(());
                    }
                    if b.windows(5).any(|w| w == b"\x7fFLAC") {
                        self.flac = true;
                        ("flac", "flac", 44100)
                    } else if b.windows(8).any(|w| w == b"OpusHead") {
                        ("opus", "op", 48000)
                    } else {
                        ("ogg", "ogg", 44100)
                    }
                } else {
                    let Some(i) = b.windows(2).position(|w| w[0] == 255 && w[1] & 224 == 224)
                    else {
                        if b.len() >= 4096 {
                            return Err(Error::Format);
                        }
                        return Ok(());
                    };
                    offset = i;
                    if b[i + 1] & 6 == 0 {
                        ("aac", "aac", 44100)
                    } else {
                        ("player", "pl", 24000)
                    }
                };
                self.inner = Some(Codec::Native(Native::open(name, prefix, hint)?));
            }
            let initial = std::mem::take(&mut self.pending);
            return self.feed(&initial[offset..], out);
        }
        match self.inner.as_mut().unwrap() {
            Codec::Wave(left) => {
                let n = bytes.len().min(*left);
                out.extend(&bytes[..n]);
                *left -= n;
            }
            Codec::Native(codec) => {
                if codec.comments && self.title.is_none() && self.format.is_none() {
                    self.title = tags::comments(bytes);
                }
                for block in bytes.chunks(if self.flac { 128 * 1024 } else { 4096 }) {
                    // SAFETY: decoder is only used by the UDP thread. Feed borrows this block until it returns.
                    if unsafe { (codec.feed)(block.as_ptr(), block.len() as i32) } != 0 {
                        return Err(Error::Decoder);
                    }
                    codec.read(out, &mut self.format)?;
                }
            }
        }
        Ok(())
    }
    pub fn finish(&mut self, out: &mut VecDeque<u8>) -> Result<()> {
        if let Some(Codec::Native(codec)) = &self.inner
            && let Some(flush) = codec.flush
        {
            if unsafe { flush() } != 0 {
                return Err(Error::Decoder);
            }
            codec.read(out, &mut self.format)?;
        }
        if self.format.is_none() || matches!(self.inner, Some(Codec::Wave(1..))) {
            return Err(Error::Format);
        }
        Ok(())
    }
}

fn wave(b: &[u8]) -> Result<Option<(Format, usize, usize)>> {
    let mut pos = 12;
    let mut fmt = None;
    while pos + 8 <= b.len() {
        let n = u32::from_le_bytes(b[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let chunk = &b[pos..pos + 4];
        pos += 8;
        if chunk == b"data" {
            return Ok(Some((fmt.ok_or(Error::Format)?, pos, n)));
        }
        if pos + n > b.len() {
            break;
        }
        if chunk == b"fmt " && n >= 16 {
            if b[pos..pos + 2] != [1, 0] || b[pos + 14..pos + 16] != [16, 0] {
                return Err(Error::Format);
            }
            fmt = Some(Format::checked(
                u32::from_le_bytes(b[pos + 4..pos + 8].try_into().unwrap()),
                u16::from_le_bytes(b[pos + 2..pos + 4].try_into().unwrap()) as u32,
            )?);
        }
        pos += n + (n & 1);
    }
    Ok(None)
}

// All five device codecs implement the same single-instance streaming ABI.
// available and consume count i16 samples, not bytes or stereo frames.
struct Library(*mut c_void);
impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            libc::dlclose(self.0);
        }
    }
}
type Query = unsafe extern "C" fn() -> i32;
struct Native {
    _lib: Library,
    feed: unsafe extern "C" fn(*const u8, i32) -> i32,
    available: Query,
    pcm: unsafe extern "C" fn() -> *const u8,
    consume: unsafe extern "C" fn(i32) -> i32,
    rate: Query,
    channels: Query,
    flush: Option<Query>,
    close: unsafe extern "C" fn(),
    comments: bool,
}
impl Native {
    fn open(name: &str, prefix: &str, hint: i32) -> Result<Self> {
        let path = CString::new(format!("/home/microp/micro_player/bins/libc_{name}.so")).unwrap();
        // SAFETY: only fixed device library names and matching signatures from
        // micro_player/decode are used. Library outlives every function pointer.
        unsafe {
            let handle = libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if handle.is_null() {
                return Err(Error::Decoder);
            }
            let lib = Library(handle);
            macro_rules! symbol {
                ($n:literal,$ty:ty) => {{
                    let sym = CString::new(format!("{}_{}", prefix, $n)).unwrap();
                    let addr = libc::dlsym(handle, sym.as_ptr());
                    if addr.is_null() {
                        return Err(Error::Decoder);
                    }
                    std::mem::transmute::<*mut c_void, $ty>(addr)
                }};
            }
            let open = symbol!("open", unsafe extern "C" fn(i32) -> i32);
            let codec = Self {
                feed: symbol!("feed", unsafe extern "C" fn(*const u8, i32) -> i32),
                available: symbol!("available", Query),
                pcm: symbol!("pcm", unsafe extern "C" fn() -> *const u8),
                consume: symbol!("consume", unsafe extern "C" fn(i32) -> i32),
                rate: symbol!("rate", Query),
                channels: symbol!("channels", Query),
                close: symbol!("close", unsafe extern "C" fn()),
                flush: if name == "flac" {
                    Some(symbol!("flush", Query))
                } else {
                    None
                },
                comments: matches!(name, "flac" | "ogg" | "opus"),
                _lib: lib,
            };
            if open(hint) != 0 {
                return Err(Error::Decoder);
            }
            Ok(codec)
        }
    }
    fn read(&self, out: &mut VecDeque<u8>, fmt: &mut Option<Format>) -> Result<()> {
        // SAFETY: pcm points to available interleaved samples until consume.
        unsafe {
            let n = (self.available)();
            if n == 0 {
                return Ok(());
            }
            if !(1..=1024 * 1024).contains(&n) {
                return Err(Error::Decoder);
            }
            let next = Format::checked((self.rate)() as u32, (self.channels)() as u32)?;
            if fmt.is_some_and(|old| old != next) {
                return Err(Error::Format);
            }
            *fmt = Some(next);
            let data = (self.pcm)();
            if data.is_null() {
                return Err(Error::Decoder);
            }
            out.extend(std::slice::from_raw_parts(data, n as usize * 2));
            (self.consume)(n);
        }
        Ok(())
    }
}
impl Drop for Native {
    fn drop(&mut self) {
        unsafe {
            (self.close)();
        }
    }
}
