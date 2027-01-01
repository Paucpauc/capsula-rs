//! One authenticated, bounded preview of the PCM fed to ASR.
//! Never wait for the browser on the capture thread.
use super::*;
use std::sync::mpsc::{self, SyncSender};

type Frame = [u8; 640]; // 20 ms, mono PCM16LE at 16 kHz
static TAP: Mutex<Option<SyncSender<Frame>>> = Mutex::new(None);

pub(crate) fn feed(pcm: &[u8]) {
    if let Ok(tap) = TAP.try_lock()
        && let Some(sender) = tap.as_ref()
        && let Ok(frame) = pcm.try_into()
    {
        let _ = sender.try_send(frame);
    }
}

struct Subscription;
impl Drop for Subscription {
    fn drop(&mut self) {
        if let Ok(mut tap) = TAP.lock() {
            *tap = None;
        }
    }
}

pub(super) fn preview(s: &mut impl Write, state: &Mutex<State>, cookie: &str) -> Result<(), Error> {
    let (tx, rx) = mpsc::sync_channel(25);
    {
        let mut tap = TAP.lock().map_err(|_| "microphone lock")?;
        if tap.is_some() {
            drop(tap);
            return Ok(reply(
                s,
                409,
                "application/json",
                r#"{"error":"Микрофон уже проверяют"}"#,
                "",
            )?);
        }
        *tap = Some(tx);
    }
    let _subscription = Subscription;
    let deadline = Instant::now() + secs(10);
    let mut started = false;
    // HTTP/1.1 close-delimited body. Send 100 ms at a time and end on
    // mute, dialogue takeover, disconnect, logout or timeout.
    for _ in 0..100 {
        let mut batch = [0; 3200];
        let mut used = 0;
        while used < batch.len() && Instant::now() < deadline {
            let Ok(frame) = rx.recv_timeout(ms(500)) else {
                break;
            };
            batch[used..used + frame.len()].copy_from_slice(&frame);
            used += frame.len();
        }
        if !state
            .lock()
            .map_err(|_| "lock")?
            .allowed(cookie, Instant::now())
        {
            break;
        }
        if used == 0 {
            break;
        }
        if !started {
            write!(
                s,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-ASR-Engine: {}\r\n\r\n",
                crate::wake::engine()
            )?;
            started = true;
        }
        s.write_all(&batch[..used])?;
        s.flush()?;
        if used < batch.len() {
            break;
        }
    }
    if !started {
        reply(
            s,
            409,
            "application/json",
            r#"{"error":"Нет сигнала ASR. Включите микрофон и дождитесь окончания диалога."}"#,
            "",
        )?;
    }
    Ok(())
}

#[test]
fn preview_is_private_and_preserves_speex_bytes() {
    let state = Mutex::new(State {
        session: Some(("test".into(), Instant::now() + secs(60))),
        ..Default::default()
    });
    let raw = "POST /api/microphone HTTP/1.1\r\nHost: local\r\nOrigin: https://local\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}";
    let mut anonymous = io::Cursor::new(raw.as_bytes().to_vec());
    request(&mut anonymous, "local", &state).unwrap();
    assert!(anonymous.get_ref()[raw.len()..].starts_with(b"HTTP/1.1 403"));
    let frame = [0x8b; 640];
    let cookie = "__Host-capsula=test";
    std::thread::scope(|scope| {
        let client = scope.spawn(|| {
            let mut response = Vec::new();
            preview(&mut response, &state, cookie).unwrap();
            response
        });
        for _ in 0..100 {
            if TAP.lock().unwrap().is_some() {
                break;
            }
            std::thread::sleep(ms(1));
        }
        let mut busy = Vec::new();
        preview(&mut busy, &state, cookie).unwrap();
        assert!(busy.starts_with(b"HTTP/1.1 409"));
        for _ in 0..5 {
            feed(&frame);
        }
        let response = client.join().unwrap();
        assert!(response.starts_with(b"HTTP/1.1 200"));
        assert!(response.ends_with(&frame.repeat(5)));
        assert!(TAP.lock().unwrap().is_none());
    });
}
