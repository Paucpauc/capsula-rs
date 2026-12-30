//! Only the short user code goes to the browser. Device and access tokens stay here.
use super::*;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
type Result<T> = std::result::Result<T, &'static str>;
const FAILED: &str = "Не удалось связаться с Яндексом. Попробуйте снова или введите токен вручную.";
const EXPIRED: &str = "Вход не подтверждён. Запросите новый код.";
#[derive(Deserialize)]
struct App {
    client_id: String,
    client_secret: String,
}
pub(super) struct Flow {
    app: App,
    device: String,
    until: Instant,
    next: Instant,
    interval: Duration,
}
fn post(path: &str, params: &[(&str, &str)]) -> Result<Value> {
    let body = params
        .iter()
        .map(|(key, val)| format!("{key}={}", utf8_percent_encode(val, NON_ALPHANUMERIC)))
        .collect::<Vec<_>>()
        .join("&");
    let http: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(secs(8)))
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    let mut res = http
        .post(format!("https://oauth.yandex.ru/{path}"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(body.as_bytes())
        .map_err(|_| FAILED)?;
    let status = res.status().as_u16();
    if !matches!(status, 200 | 400) {
        return Err(FAILED);
    }
    let bytes = res
        .body_mut()
        .with_config()
        .limit(65536)
        .read_to_vec()
        .map_err(|_| FAILED)?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
    if status != 200 && v["error"].as_str().is_none() {
        return Err(FAILED);
    }
    Ok(v)
}
pub(super) fn start(slot: &mut Option<Flow>) -> Result<Value> {
    *slot = None;
    let app: App = fs::read("/home/capsula-rs/yandex-app.json")
        .ok()
        .and_then(|v| serde_json::from_slice(&v).ok())
        .ok_or("Клиент OAuth не настроен. Введите токен вручную.")?;
    let id = random::<12>()
        .map_err(|_| FAILED)?
        .iter()
        .map(|n| format!("{n:02x}"))
        .collect::<String>();
    let v = post(
        "device/code",
        &[
            ("client_id", &app.client_id),
            ("device_name", "Capsula Mini"),
            ("device_id", &id),
            ("scope", "music:read"),
        ],
    )?;
    let device = v["device_code"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(FAILED)?;
    let user = v["user_code"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 32 && *s != device)
        .ok_or(FAILED)?;
    let interval = secs(v["interval"].as_u64().unwrap_or(5).clamp(5, 60));
    let ttl = secs(v["expires_in"].as_u64().unwrap_or(300).min(600));
    let now = Instant::now();
    *slot = Some(Flow {
        app,
        device: device.into(),
        until: now + ttl,
        next: now + interval,
        interval,
    });
    Ok(json!({"code":user,"delay":interval.as_secs()}))
}
fn access(v: &Value) -> Result<&str> {
    if let Some(scope) = v.get("scope")
        && scope.as_str().map(str::trim) != Some("music:read")
    {
        return Err("Яндекс вернул неожиданные права доступа");
    }
    v["access_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(EXPIRED)
}
pub(super) fn poll(slot: &mut Option<Flow>) -> Result<Value> {
    let f = slot.as_mut().ok_or(EXPIRED)?;
    let now = Instant::now();
    if now >= f.until {
        *slot = None;
        return Err(EXPIRED);
    }
    if now < f.next {
        return Ok(json!({"delay":(f.next-now).as_secs()+1}));
    }
    f.next = now + f.interval;
    let v = post(
        "token",
        &[
            ("client_id", &f.app.client_id),
            ("client_secret", &f.app.client_secret),
            ("grant_type", "device_code"),
            ("code", &f.device),
        ],
    )?;
    match v["error"].as_str() {
        Some("authorization_pending" | "slow_down") => {
            if v["error"] == "slow_down" {
                f.interval += secs(5);
            }
            f.next = Instant::now() + f.interval;
            Ok(json!({"delay":f.interval.as_secs()}))
        }
        _ => {
            *slot = None;
            let token = access(&v)?;
            yawave::save_token(token.as_bytes())
                .map_err(|_| "Не удалось сохранить токен. Повторите вход.")?;
            Ok(json!({"ok":true}))
        }
    }
}

#[test]
fn restricted_scope() {
    assert!(access(&json!({"access_token":"fake","scope":"music:read music:write"})).is_err());
    assert!(access(&json!({"access_token":"fake","scope":"music:read"})).is_ok());
    assert!(access(&json!({"error":"access_denied"})).is_err());
}
