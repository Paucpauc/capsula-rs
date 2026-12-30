mod decoder;
mod media;
mod net;
mod output;
mod service;
mod tags;

use service::Player;
use std::{io, net::UdpSocket, time::Duration};

#[derive(Debug, Clone, Copy)]
enum Error {
    Network,
    Http(u16),
    BadRange,
    Format,
    Timeout,
    Decoder,
    Speaker,
    Cancelled,
}
type Result<T> = std::result::Result<T, Error>;
impl Error {
    fn kind(self) -> &'static str {
        match self {
            Self::Network | Self::BadRange => "network",
            Self::Http(_) => "http",
            Self::Format => "format",
            Self::Timeout => "timeout",
            Self::Decoder => "decoder",
            Self::Speaker | Self::Cancelled => "player",
        }
    }
    fn message(self) -> String {
        match self {
            Self::Http(n) => format!("HTTP: код {n}"),
            Self::BadRange => "invalid HTTP range".into(),
            _ => format!("{self:?}"),
        }
    }
}

fn main() -> io::Result<()> {
    let simulate = match std::env::args().nth(1).as_deref() {
        None => false,
        Some("--simulate") => true,
        _ => return Err(io::Error::other("usage: capsula-player [--simulate]")),
    };
    // ring is the provider built for the speaker toolchain.
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider()
        .install_default()
        .map_err(|_| io::Error::other("TLS provider"))?;
    let port = if simulate { 18767 } else { 8767 };
    let socket = UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, port))?;
    let mut player = Player::new(simulate);
    let mut buf = [0; 1025];
    let mut interval = 0;
    let mut last_report = std::time::Instant::now();
    let mut previous = None;
    println!("PLAYER READY 127.0.0.1 {port}");
    loop {
        let ms = if player.active() { 5 } else { 500 };
        if interval != ms {
            socket.set_read_timeout(Some(Duration::from_millis(ms)))?;
            interval = ms;
        }
        let was_loaded = player.loaded();
        match socket.recv_from(&mut buf) {
            Ok((n, addr)) => {
                let cmd = std::str::from_utf8(&buf[..n]).unwrap_or("");
                let response = player.handle(cmd);
                let _ = socket.send_to(response.as_bytes(), addr);
                if response == "ok shutdown" {
                    return Ok(());
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
        player.pump();
        if !simulate {
            let report = player.diagnostic();
            if previous != Some(report) || last_report.elapsed().as_secs() >= 60 {
                let (state, finished, underruns, reconnect, rate, channels) = report;
                println!(
                    "PLAYER state={state} rate={rate} channels={channels} underruns={underruns} reconnect={reconnect} finished={finished}"
                );
                last_report = std::time::Instant::now();
                previous = Some(report);
            }
        }
        // Return unused decoder and PCM pages to the speaker after playback.
        if was_loaded && !player.loaded() {
            #[cfg(all(target_os = "linux", target_env = "gnu"))]
            unsafe {
                libc::malloc_trim(0);
            }
        }
    }
}
