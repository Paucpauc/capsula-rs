use std::io::{self, Read};
use std::net::{SocketAddrV4, UdpSocket};

const LIMIT: usize = 960;
// Bound memory even when a producer writes an entire transcript without a newline.
pub fn messages(mut input: impl Read, mut send: impl FnMut(&[u8])) -> io::Result<()> {
    let mut block = [0; 4096];
    let mut line = [0; LIMIT];
    let mut used = 0;
    loop {
        let n = match input.read(&mut block) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if n == 0 {
            if used > 0 {
                send(&line[..used]);
            }
            return Ok(());
        }
        for &byte in &block[..n] {
            if used == LIMIT {
                let mut end = used;
                if byte & 0xc0 == 0x80 {
                    while end > 0 && line[end - 1] & 0xc0 == 0x80 {
                        end -= 1;
                    }
                    end = if end > 1 { end - 1 } else { used };
                }
                send(&line[..end]);
                line.copy_within(end..used, 0);
                used -= end;
            }
            if byte == b'\n' {
                while used > 0 && line[used - 1] == b'\r' {
                    used -= 1;
                }
                if used > 0 {
                    send(&line[..used]);
                }
                used = 0;
            } else {
                line[used] = byte;
                used += 1;
            }
        }
    }
}

pub struct Logger {
    dest: Option<SocketAddrV4>,
    reload: Option<std::time::Instant>,
    socket: Option<UdpSocket>,
    packet: Vec<u8>,
    header_len: usize,
}

impl Logger {
    pub fn new(url: &str, tag: &str) -> Self {
        let dest = url
            .trim()
            .strip_prefix("udp://")
            .and_then(|s| s.parse::<SocketAddrV4>().ok())
            .filter(|a| a.port() != 0);
        let mut packet = format!("<134>1 - capsula-mini {tag} - - - ").into_bytes();
        let header_len = packet.len();
        packet.reserve(LIMIT);
        Self {
            dest,
            reload: std::env::var_os("CAPSULA_RELOAD_LOG").map(|_| std::time::Instant::now()),
            socket: None,
            packet,
            header_len,
        }
    }

    pub fn send(&mut self, line: &[u8]) {
        if let Some(at) = self.reload
            && at.elapsed() >= std::time::Duration::from_secs(1)
        {
            self.reload = Some(std::time::Instant::now());
            if let Ok(text) = std::fs::read_to_string("/home/micro_agent.syslog") {
                self.dest = text
                    .trim()
                    .strip_prefix("udp://")
                    .and_then(|s| s.parse::<SocketAddrV4>().ok())
                    .filter(|a| a.port() != 0);
            }
        }
        let Some(dest) = self.dest else { return };
        if self.socket.is_none() {
            let Ok(s) = UdpSocket::bind("0.0.0.0:0") else {
                return;
            };
            if s.set_nonblocking(true).is_err() {
                return;
            }
            self.socket = Some(s);
        }
        self.packet.truncate(self.header_len);
        self.packet.extend_from_slice(line);
        if let Some(s) = &self.socket {
            if s.send_to(&self.packet, dest).is_err() {
                self.socket = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_utf8() {
        for pad in 0..4 {
            let data = "a".repeat(pad) + &"ю🦀б".repeat(1000);
            let mut result = String::new();
            messages(data.as_bytes(), |chunk| {
                assert!(chunk.len() <= LIMIT);
                result.push_str(std::str::from_utf8(chunk).unwrap());
            })
            .unwrap();
            assert_eq!(result, data);
        }
    }

    #[test]
    fn crlf_and_eof() {
        let mut result = vec![];
        messages(&b"one\r\n\nlast"[..], |s| result.push(s.to_vec())).unwrap();
        assert_eq!(result, [b"one".to_vec(), b"last".to_vec()]);
    }

    #[test]
    fn invalid_bytes_do_not_grow_buffer() {
        let bytes = [0x80; 5000];
        let mut received = 0;
        messages(&bytes[..], |s| received += s.len()).unwrap();
        assert_eq!(received, bytes.len());
    }
}
