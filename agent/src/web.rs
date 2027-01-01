//! Local HTTPS settings. Only a short-lived physical display code grants access.
use super::*;
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{Arc, Mutex},
};
mod bridge;
pub use bridge::Bridge;
mod mic;
pub(crate) use mic::feed as preview_frame;
mod oauth;
mod settings;
const PORT: u16 = 8443;
const CERT: &str = "/home/capsula-rs/web-tls.json";
type Error = Box<dyn std::error::Error>;
fn tls(ip: Ipv4Addr) -> Result<rustls::ServerConfig, Error> {
    let (cert, key): (Vec<u8>, Vec<u8>) = match fs::read(CERT) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let pair =
                rcgen::generate_simple_self_signed(vec![ip.to_string(), "capsula.local".into()])?;
            let data = (pair.cert.der().to_vec(), pair.signing_key.serialize_der());
            store::atomic(Path::new(CERT), &serde_json::to_vec(&data)?)?;
            data
        }
        Err(e) => return Err(e.into()),
    };
    Ok(rustls::ServerConfig::builder_with_provider(
        rustls::crypto::CryptoProvider::get_default()
            .ok_or("missing TLS provider")?
            .clone(),
    )
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.into()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(key).into(),
    )?)
}
fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut data = [0; N];
    SystemRandom::new()
        .fill(&mut data)
        .map_err(|_| io::Error::other("random"))?;
    Ok(data)
}
#[derive(Default)]
struct State {
    challenge: Option<(String, Instant)>,
    attempts: u8,
    wait: Option<Instant>,
    session: Option<(String, Instant)>,
    flow: Option<oauth::Flow>,
}
impl State {
    fn challenge(&mut self, now: Instant) -> Result<String, &'static str> {
        if self.wait.is_some_and(|t| now < t) {
            return Err("Подождите перед повторным запросом кода");
        }
        let n = u32::from_le_bytes(random().map_err(|_| "Ошибка генерации")?) % 10000;
        let pin = format!("{n:04}");
        self.challenge = Some((pin.clone(), now + secs(60)));
        self.wait = Some(now + secs(30));
        Ok(pin)
    }
    fn login(&mut self, pin: &str, now: Instant) -> bool {
        let Some((code, until)) = &self.challenge else {
            return false;
        };
        if now >= *until {
            return false;
        }
        if pin != code {
            self.attempts += 1;
            if self.attempts >= 3 {
                self.challenge = None;
                self.wait = Some(now + secs(300));
                self.attempts = 0;
            }
            return false;
        }
        self.challenge = None;
        self.flow = None;
        self.wait = None;
        self.attempts = 0;
        let Ok(bytes) = random::<32>() else {
            return false;
        };
        let id = bytes.iter().map(|v| format!("{v:02x}")).collect();
        self.session = Some((id, now + secs(900)));
        true
    }
    fn allowed(&self, cookie: &str, now: Instant) -> bool {
        self.session.as_ref().is_some_and(|(id, until)| {
            now < *until
                && cookie
                    .split(';')
                    .any(|s| s.trim().strip_prefix("__Host-capsula=") == Some(id))
        })
    }
}
fn reply(s: &mut impl Write, code: u16, typ: &str, body: &str, cookie: &str) -> io::Result<()> {
    write!(
        s,
        "HTTP/1.1 {code} {}\r\nConnection: close\r\nContent-Type: {typ}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'self'; media-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'; object-src 'none'\r\n{cookie}\r\n{body}",
        if code == 200 { "OK" } else { "Error" },
        body.len()
    )?;
    s.flush()
}
fn request(s: &mut (impl Read + Write), host: &str, state: &Mutex<State>) -> Result<(), Error> {
    let mut raw = [0u8; 8192];
    let mut used = 0;
    let mut headers = [httparse::EMPTY_HEADER; 40];
    let end = loop {
        if used == raw.len() {
            return Err("header limit".into());
        }
        let n = s.read(&mut raw[used..])?;
        if n == 0 {
            return Ok(());
        }
        used += n;
        if let Some(i) = raw[..used].windows(4).position(|v| v == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let mut req = httparse::Request::new(&mut headers);
    if !req.parse(&raw[..end])?.is_complete() {
        return Ok(());
    }
    let header = |name: &str| {
        req.headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .and_then(|h| std::str::from_utf8(h.value).ok())
            .unwrap_or("")
    };
    let path = req.path.unwrap_or("");
    let deny = |s: &mut _| {
        reply(
            s,
            403,
            "application/json",
            r#"{"error":"Войдите по коду с колонки"}"#,
            "",
        )
    };
    if header("Host") != host {
        return Ok(deny(s)?);
    }
    if req.method == Some("GET") {
        let (mime, text) = match path {
            "/" => ("text/html", include_str!("web/index.html")),
            "/app.js" => ("text/javascript", include_str!("web/app.js")),
            "/app.css" => ("text/css", include_str!("web/app.css")),
            _ => return Ok(reply(s, 404, "text/plain", "", "")?),
        };
        return Ok(reply(s, 200, mime, text, "")?);
    }
    if req.method != Some("POST")
        || header("Origin") != format!("https://{host}")
        || header("Content-Type") != "application/json"
        || !header("Transfer-Encoding").is_empty()
    {
        return Ok(deny(s)?);
    }
    let len: usize = header("Content-Length").parse()?;
    if len > 65536 || used - end > len {
        return Ok(reply(s, 413, "text/plain", "", "")?);
    }
    let mut body = vec![0; len];
    body[..used - end].copy_from_slice(&raw[end..used]);
    s.read_exact(&mut body[used - end..])?;
    let data: Value = serde_json::from_slice(&body)?;
    let mut cookie = String::new();
    let mut st = state.lock().map_err(|_| "lock")?;
    let now = Instant::now();
    let result = match path {
        "/api/code" => st.challenge(now).map(|pin| {
            hardware::ui(&format!("overlay pin {pin}"));
            json!({"ok":true})
        }),
        "/api/login" => {
            if !st.login(string(&data["pin"]), now) {
                Err("Неверный или просроченный код")
            } else {
                if let Some((id, _)) = &st.session {
                    cookie = format!(
                        "Set-Cookie: __Host-capsula={id}; Max-Age=900; Path=/; Secure; HttpOnly; SameSite=Strict\r\n"
                    );
                }
                hardware::ui("overlay pin-clear");
                Ok(json!({"ok":true}))
            }
        }
        _ if !st.allowed(header("Cookie"), now) => {
            drop(st);
            return Ok(deny(s)?);
        }
        "/api/microphone" => {
            drop(st);
            return mic::preview(s, state, header("Cookie"));
        }
        "/api/logout" => {
            *st = State {
                wait: st.wait,
                ..Default::default()
            };
            cookie="Set-Cookie: __Host-capsula=; Max-Age=0; Path=/; Secure; HttpOnly; SameSite=Strict\r\n".into();
            Ok(json!({"ok":true}))
        }
        "/api/action" | "/api/bluetooth" => {
            drop(st);
            let r = if path == "/api/bluetooth" {
                hardware::bluetooth_panel(&data)
            } else {
                bridge::call(string(&data["name"]), data["args"].clone())
            };
            let (status, body) = match r {
                Ok(v) => (200, v),
                Err(msg) => (400, json!({"error":msg})),
            };
            return Ok(reply(s, status, "application/json", &body.to_string(), "")?);
        }
        "/api/costs" => store::costs::report(),
        "/api/ping" => Ok(json!({"ok":true})),
        "/api/yandex" => oauth::start(&mut st.flow),
        "/api/poll" => oauth::poll(&mut st.flow),
        _ => {
            let r = settings::settings(path, &data);
            if r.is_ok()
                && matches!(
                    path,
                    "/api/devices" | "/api/profile" | "/api/key" | "/api/proxy"
                )
            {
                bridge::RESET.store(true, Ordering::Relaxed);
            }
            if r.is_ok() && matches!(path, "/api/devices" | "/api/profile") {
                bridge::RELOAD_COMMANDS.store(true, Ordering::Relaxed);
            }
            if path == "/api/music" && r.is_ok() {
                st.flow = None;
            }
            r
        }
    };
    drop(st);
    let (code, v) = match result {
        Ok(v) => (200, v),
        Err(msg) => (400, json!({"error":msg})),
    };
    Ok(reply(s, code, "application/json", &v.to_string(), &cookie)?)
}
fn handle(
    tcp: TcpStream,
    cfg: Arc<rustls::ServerConfig>,
    state: &Mutex<State>,
) -> Result<(), Error> {
    let host = tcp.local_addr()?.to_string();
    tcp.set_read_timeout(Some(secs(4)))?;
    tcp.set_write_timeout(Some(secs(4)))?;
    let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(cfg)?, tcp);
    request(&mut tls, &host, state)?;
    tls.conn.send_close_notify();
    tls.flush()?;
    Ok(())
}
pub fn start() {
    let _ = std::thread::Builder::new()
        .name("settings".into())
        .spawn(|| {
            let Ok(listener) = TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT)) else {
                eprintln!("Settings bind failed");
                return;
            };
            let mut config = None;
            let state = Arc::new(Mutex::new(State::default()));
            for tcp in listener.incoming().flatten() {
                let Ok(std::net::SocketAddr::V4(peer)) = tcp.peer_addr() else {
                    continue;
                };
                if !(peer.ip().is_private() || peer.ip().is_loopback())
                    || Arc::strong_count(&state) > 4
                {
                    continue;
                }
                if config.is_none() {
                    let Ok(std::net::SocketAddr::V4(local)) = tcp.local_addr() else {
                        continue;
                    };
                    let Ok(cfg) = tls(*local.ip()) else {
                        eprintln!("Settings TLS failed");
                        continue;
                    };
                    config = Some(Arc::new(cfg));
                }
                if let Some(cfg) = config.clone() {
                    let state = state.clone();
                    let _ = std::thread::Builder::new().spawn(move || {
                        let _ = handle(tcp, cfg, &state);
                    });
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn code_is_one_time_and_session_expires() {
        let mut state = State::default();
        let now = Instant::now();
        let pin = state.challenge(now).unwrap();
        assert!(state.challenge(now).is_err());
        assert!(state.login(&pin, now));
        assert!(!state.login(&pin, now));
        let auth = format!("__Host-capsula={}", state.session.as_ref().unwrap().0);
        assert!(state.allowed(&auth, now));
        assert!(!state.allowed(&auth, now + secs(901)));
        assert!(!state.allowed("wrong", now));
    }
    #[test]
    fn limit_guesses() {
        let mut s = State::default();
        let now = Instant::now();
        let pin = s.challenge(now).unwrap();
        for _ in 0..3 {
            assert!(!s.login("no", now));
        }
        assert!(!s.login(&pin, now));
        assert!(s.challenge(now + secs(299)).is_err());
        assert!(s.challenge(now + secs(301)).is_ok());
    }
    #[test]
    fn status_needs_same_origin_and_session() {
        let mut state = State::default();
        let now = Instant::now();
        let pin = state.challenge(now).unwrap();
        assert!(state.login(&pin, now));
        let cookie = format!("__Host-capsula={}", state.session.as_ref().unwrap().0);
        let state = Mutex::new(state);
        for (host, auth, expected) in [
            ("bad", cookie.as_str(), 403),
            ("local", "", 403),
            ("local", cookie.as_str(), 200),
        ] {
            for path in ["status", "costs"] {
                let raw = format!(
                    "POST /api/{path} HTTP/1.1\r\nHost: local\r\nOrigin: https://{host}\r\nContent-Length: 2\r\nCookie: {auth}\r\nContent-Type: application/json\r\n\r\n{{}}"
                );
                let start = raw.len();
                let mut stream = io::Cursor::new(raw.into_bytes());
                request(&mut stream, "local", &state).unwrap();
                let result = String::from_utf8(stream.into_inner()[start..].to_vec()).unwrap();
                assert!(result.starts_with(&format!("HTTP/1.1 {expected} ")));
                let v: Value =
                    serde_json::from_str(result.split_once("\r\n\r\n").unwrap().1).unwrap();
                if path == "costs" {
                    assert_eq!(v["days"].is_object(), expected == 200);
                    continue;
                }
                for key in ["key", "password", "music"] {
                    assert_eq!(v[key].is_boolean(), expected == 200);
                }
            }
        }
    }
}
