use super::*;
const LOG: &str = "/home/micro_agent.syslog";
const KEY: &str = "OPENAI_API_KEY";
const PROXY: &str = "OPENAI_HTTP_PROXY";
const ENV: &str = "/home/.env";
const FAILED: &str = "Не удалось сохранить настройки";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Default)]
struct Proxy<'a> {
    addr: &'a str,
    user: &'a str,
    password: &'a str,
}
fn parse(value: &str) -> Proxy<'_> {
    let url = value
        .strip_prefix("http://")
        .unwrap_or(value)
        .trim_end_matches('/');
    let (login, addr) = url.rsplit_once('@').unwrap_or(("", url));
    if addr.contains(['/', '?', '#']) || addr.matches(':').count() != 1 {
        return Proxy::default();
    }
    let (user, password) = login.split_once(':').unwrap_or((login, ""));
    Proxy {
        addr,
        user,
        password,
    }
}
fn safe(v: &str) -> bool {
    v.len() <= 8192
        && v.bytes()
            .all(|c| c.is_ascii_graphic() && !matches!(c, b'"' | b'\''))
}
fn proxy(value: &Value, old: &Proxy) -> Result<String> {
    let addr = string(&value["address"]).trim();
    let addr = addr
        .strip_prefix("http://")
        .unwrap_or(addr)
        .trim_end_matches('/');
    let user = string(&value["login"]).trim();
    let mut password = string(&value["password"]);
    let (host, port) = addr.rsplit_once(':').ok_or("Введите адрес и порт")?;
    if host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.'))
        || port.parse::<u16>().unwrap_or(0) == 0
    {
        return Err("Проверьте адрес и порт прокси");
    }
    if value["clear"] == true {
        password = ""
    } else if password.is_empty() && !old.password.is_empty() {
        if user != old.user || addr != old.addr {
            return Err("Для нового адреса или логина введите пароль или выберите «Без пароля»");
        }
        password = old.password;
    }
    if !safe(user)
        || !safe(password)
        || user.contains([':', '@', '/', '?', '#'])
        || password.contains(['/', '?', '#'])
        || (user.is_empty() && !password.is_empty())
    {
        return Err("Проверьте логин и пароль прокси");
    }
    Ok(if user.is_empty() {
        format!("http://{addr}")
    } else {
        format!("http://{user}:{password}@{addr}")
    })
}
fn update(text: &str, name: &str, value: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        if !line.split_once('=').is_some_and(|(k, _)| k.trim() == name) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(&format!("{name}={value}\n"));
    out
}
fn write(name: &str, value: &str) -> Result<()> {
    if std::env::var(name).is_ok_and(|s| !s.trim().is_empty()) {
        return Err("Настройка задана окружением службы");
    }
    let text = match fs::read_to_string(ENV) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        _ => return Err(FAILED),
    };
    store::atomic(Path::new(ENV), update(&text, name, value).as_bytes()).map_err(|_| FAILED)
}
fn list_path() -> Option<std::path::PathBuf> {
    let path = radio::source_path()?;
    (path.parent() == Some(Path::new("/home"))
        && path.file_name()?.to_str()?.ends_with(".txt")
        && !path.is_symlink())
    .then_some(path)
}
fn validate_radio(text: &str) -> Result<()> {
    let mut lists = 0;
    for line in text
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#') && !l.is_empty())
    {
        if let Some((name, url)) = line.split_once(" | ") {
            if !name.contains("://")
                && !name.trim().is_empty()
                && name.chars().count() <= 120
                && radio::valid_url(url.trim())
            {
                continue;
            }
        } else if radio::valid_url(line) {
            lists += 1;
            if lists > 12 {
                return Err("Максимум 12 плейлистов");
            }
            continue;
        }
        return Err("Ожидается ссылка на плейлист или строка «Название | https://…»");
    }
    Ok(())
}
pub(super) fn settings(path: &str, data: &Value) -> Result<Value> {
    let value = live::setting(PROXY).unwrap_or_default();
    let old = parse(&value);
    match path {
        "/api/profile" => profile::save_profile(data)?,
        "/api/devices" => profile::save_devices(data)?,
        "/api/log" => {
            let addr = string(&data["address"])
                .parse::<std::net::SocketAddrV4>()
                .map_err(|_| "Введите IPv4 и порт")?;
            if addr.port() == 0
                || addr.ip().is_unspecified()
                || addr.ip().is_multicast()
                || addr.ip().is_broadcast()
            {
                return Err("Проверьте адрес сервера");
            }
            let dest = if data["enabled"] == true {
                format!("udp://{addr}")
            } else {
                format!("off://{addr}")
            };
            store::atomic(Path::new(LOG), dest.as_bytes()).map_err(|_| FAILED)?;
        }
        "/api/status" => {
            let dest = fs::read_to_string(LOG).unwrap_or_default();
            let (protocol, addr) = dest.trim().split_once("://").unwrap_or(("off", ""));
            let radio = list_path().and_then(|p| match fs::read_to_string(p) {
                Ok(s) => Some(s),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Some(String::new()),
                _ => None,
            });
            return Ok(
                json!({"profile":&*profile::current(),"log":addr,"logging":protocol=="udp","key":live::setting(KEY).is_some_and(|v|!v.is_empty()),"address":old.addr,"login":old.user,"password":!old.password.is_empty(),"music":yawave::configured(),"radio":radio}),
            );
        }
        "/api/key" => {
            let key = string(&data["key"]).trim();
            if !safe(key) || key.is_empty() {
                return Err("Введите ключ OpenAI");
            }
            write(KEY, key)?;
        }
        "/api/proxy" => write(PROXY, &proxy(data, &old)?)?,
        "/api/radio" => {
            let text = data["radio"].as_str().ok_or(FAILED)?;
            validate_radio(text)?;
            let path = list_path().ok_or("Проверьте путь к списку радио")?;
            radio::save_sources(&path, text).map_err(|_| FAILED)?;
        }
        "/api/music" => yawave::save_token(string(&data["token"]).trim().as_bytes())
            .map_err(|_| "Проверьте токен и повторите попытку")?,
        _ => return Err("Неизвестная команда"),
    }
    Ok(json!({"ok":true}))
}

#[test]
fn write_only_password() {
    let old = parse("http://alice:dummy:password@proxy.local:8000");
    assert_eq!((old.addr, old.user), ("proxy.local:8000", "alice"));
    let mut v = json!({"address":old.addr,"login":"alice","password":""});
    assert_eq!(
        proxy(&v, &old).unwrap(),
        "http://alice:dummy:password@proxy.local:8000"
    );
    v["address"] = json!("other.local:3128");
    assert!(proxy(&v, &old).is_err());
    v["clear"] = json!(true);
    assert_eq!(proxy(&v, &old).unwrap(), "http://alice:@other.local:3128");
    assert!(!safe("key\nINJECT=value"));
    assert_eq!(update("X=1\nK=old\nK=other\n", "K", "new"), "X=1\nK=new\n");
}
#[test]
fn playlists_and_custom_stations() {
    assert!(
        validate_radio("# list\nhttps://example.org/radio.m3u\nТест | http://example.org/live")
            .is_ok()
    );
    assert!(validate_radio("file:///home/.env").is_err());
    assert!(validate_radio(&"https://example.org/list\n".repeat(13)).is_err());
}
