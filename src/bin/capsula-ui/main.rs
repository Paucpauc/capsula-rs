mod display;
#[cfg(all(target_arch = "aarch64", target_env = "gnu", target_os = "linux"))]
mod hardware;
mod ring;
mod state;

// The loopback simulator never opens driver handles.
#[cfg(not(all(target_arch = "aarch64", target_env = "gnu", target_os = "linux")))]
mod hardware {
    use std::io;
    pub struct Devices;
    impl Devices {
        pub fn open() -> io::Result<Self> {
            Err(io::Error::other("use --simulate on the host"))
        }
        pub fn display(&mut self, _: &[u8; 30]) -> io::Result<()> {
            Ok(())
        }
        pub fn ring(&mut self, _: &[u8; 36]) -> io::Result<()> {
            Ok(())
        }
    }
    #[derive(Default)]
    pub struct Spectrum {}
    impl Spectrum {
        pub fn tick(&mut self, _: u64, _: bool) {}
        pub fn sample(&mut self) -> Option<[u8; 6]> {
            None
        }
        pub fn status(&self) -> String {
            super::OFF.into()
        }
    }
    pub fn clock() -> super::Clock {
        super::Clock::default()
    }
    pub fn lux() -> Option<f64> {
        None
    }
}
use display::{Clock, Display};
use state::{Mode, Ui};
use std::io;
use std::net::UdpSocket;
use std::time::{Duration, Instant};

const OFF: &str = "spec_state=-1 spec_ready=off spec_age=-1 spec_lat=-1 spec_bands=- spec_error=";

fn main() -> io::Result<()> {
    let simulate = match std::env::args().nth(1).as_deref() {
        Some("--simulate") => true,
        None => false,
        _ => return Err(io::Error::other("usage: capsula-ui [--simulate]")),
    };
    let port = if simulate { 18766 } else { 8766 };
    let socket = UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, port))?;
    socket.set_read_timeout(Some(Duration::from_millis(10)))?;
    let mut dev = if simulate {
        None
    } else {
        Some(hardware::Devices::open()?)
    };
    let mut ui = Ui::default();
    let mut display = Display::default();
    let mut spectrum = hardware::Spectrum::default();
    let mut residual = [0; 36];
    let mut previous = None;
    let mut previous_ring = None;
    let mut last_report = 0;
    let mut last_state = None;
    let mut buf = [0; 257];
    let start = Instant::now();
    println!("UI READY 127.0.0.1 {port}");
    loop {
        let recv = socket.recv_from(&mut buf);
        let now = start.elapsed().as_millis() as u64;
        let clock = if simulate {
            Clock {
                month: 12,
                day: 30,
                hour: 12,
                minute: 34,
                second: 0,
            }
        } else {
            hardware::clock()
        };
        ui.expire(now);
        match recv {
            Ok((n, peer)) if n <= 256 => {
                if let Ok(line) = std::str::from_utf8(&buf[..n]) {
                    let cmd = line.trim().to_ascii_lowercase();
                    if cmd == "status" {
                        let reply = format!("{} {}", ui.status(), spectrum.status());
                        let _ = socket.send_to(reply.as_bytes(), peer);
                    } else if ui.apply(&cmd, now, clock).is_none() {
                        eprintln!("UI invalid command");
                    }
                }
            }
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
        ui.sample(now, || if simulate { Some(50.) } else { hardware::lux() });
        let state = (ui.mode, ui.persistent, ui.overlay, ui.timer != 0);
        if !simulate && (last_state != Some(state) || now - last_report >= 60000) {
            println!(
                "UI {} {} timer={}",
                ui.status(),
                spectrum.status(),
                ui.timer
            );
            last_state = Some(state);
            last_report = now;
        }
        let frame = display.frame(&ui, clock, now);
        if previous != Some(frame) {
            if let Some(hw) = &mut dev {
                hw.display(&frame)?;
            }
            previous = Some(frame);
        }
        if !simulate {
            spectrum.tick(now, ui.mode.spectrum() || ui.persistent.spectrum());
        }
        if now >= ui.next_frame {
            let bands = if ui.mode.spectrum() {
                spectrum.sample()
            } else {
                None
            };
            let colors = ring::colors(ui.mode, ui.phase, bands);
            let data = ring::frame(colors, ui.ring_level(), ui.dither.then_some(&mut residual));
            if previous_ring != Some(data) {
                if let Some(hw) = &mut dev {
                    hw.ring(&data)?;
                }
                previous_ring = Some(data);
            }
            ui.phase += 1;
            ui.next_frame = now + if ui.mode == Mode::Netlost { 80 } else { 40 };
        }
    }
}

#[cfg(test)]
mod tests;
