use super::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use ureq::http::Request;

#[derive(Clone, Serialize, Deserialize)]
pub struct Device {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    pub actions: Vec<Action>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Action {
    pub id: String,
    name: String,
    pub phrases: Vec<String>,
    method: String,
    url: String,
    #[serde(default)]
    body: String,
}

impl Action {
    fn request(&self) -> Option<Request<&str>> {
        let uri = self.url.parse::<ureq::http::Uri>().ok()?;
        if !matches!(uri.scheme_str(), Some("http" | "https"))
            || uri.host()?.is_empty()
            || uri.authority()?.as_str().contains('@')
            || self.url.contains('#')
            || self.url.len() > 2048
            || self.body.len() > 8192
            || !matches!(
                self.method.as_str(),
                "GET" | "POST" | "PUT" | "PATCH" | "DELETE"
            )
            || (self.method == "GET" && !self.body.is_empty())
        {
            return None;
        }
        let mut req = Request::builder().method(self.method.as_str()).uri(uri);
        if !self.body.is_empty() {
            serde_json::from_str::<Value>(&self.body).ok()?;
            req = req.header("Content-Type", "application/json");
        }
        req.body(self.body.as_str()).ok()
    }
    fn send(&self) -> bool {
        let Some(req) = self.request() else {
            return false;
        };
        let client: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(secs(4)))
            .max_redirects(0)
            .proxy(None)
            .build()
            .into();
        client.run(req).is_ok_and(|r| r.status().is_success())
    }
}

fn label(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && s.chars().count() <= 48 && !s.chars().any(char::is_control)
}
pub fn validate(devices: &[Device]) -> bool {
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    devices.len() <= 24
        && devices.iter().all(|d| {
            let mut actions = HashSet::new();
            label(&d.name)
                && label(&d.kind)
                && names.insert(profile::fold(&d.name))
                && !d.actions.is_empty()
                && d.actions.iter().all(|a| {
                    label(&a.name)
                        && actions.insert(profile::fold(&a.name))
                        && !a.id.is_empty()
                        && a.id.len() <= 64
                        && a.id
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                        && ids.insert(&a.id)
                        && ids.len() <= 64
                        && a.request().is_some()
                })
        })
}

pub fn catalog(devices: &[Device]) -> Vec<Value> {
    devices
        .iter()
        .map(|d| {
            let actions = d
                .actions
                .iter()
                .map(|a| json!({"id":a.id, "name":a.name, "phrases":a.phrases}))
                .collect::<Vec<_>>();
            json!({"name":d.name, "type":d.kind, "actions":actions})
        })
        .collect()
}

pub fn action_label(devices: &[Device], id: &str) -> Option<String> {
    devices.iter().find_map(|d| {
        d.actions
            .iter()
            .find(|a| a.id == id)
            .map(|a| format!("{} · {}", d.name, a.name))
    })
}

pub fn execute(id: &str) -> Value {
    let p = profile::current();
    let Some(action) = p.actions().find(|a| a.id == id) else {
        return err("unknown_device_action");
    };
    if action.send() {
        json!({"status":"accepted"})
    } else {
        err("device_unavailable")
    }
}

#[cfg(test)]
pub fn test_device() -> Device {
    serde_json::from_value(json!({
        "name":"Свет", "type":"Освещение",
        "actions":[{"id":"light_on", "name":"Включить", "phrases":["включи свет"],
                    "method":"GET", "url":"http://localhost/on"}]
    }))
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    #[test]
    fn catalog_omits_requests() {
        let mut d = vec![test_device()];
        let a = &mut d[0].actions[0];
        a.method = "POST".into();
        a.body = r#"{"token":"secret"}"#.into();
        assert!(validate(&d));
        let data = json!(catalog(&d));
        assert_eq!(data[0]["actions"][0]["id"], "light_on");
        assert!(!data.to_string().contains("secret"));
        assert!(!data.to_string().contains("http"));
        d[0].actions[0].url = "file:///foo".into();
        assert!(!validate(&d));
        assert_eq!(execute("missing")["error"], "unknown_device_action");
    }

    #[test]
    fn http_requests() {
        for (method, body, status) in [
            ("GET", "", "204 No Content"),
            ("POST", r#"{"speed":2}"#, "200 OK"),
            ("PUT", "{}", "400 Bad Request"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut a = test_device().actions.remove(0);
            a.url = format!(
                "http://{}/control?cmd=event,cmdon",
                listener.local_addr().unwrap()
            );
            a.method = method.into();
            a.body = body.into();
            let worker = std::thread::spawn(move || a.send());
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(secs(3))).unwrap();
            let mut reader = BufReader::new(&socket);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert!(reader.read_line(&mut headers).unwrap() > 0);
            }
            assert!(headers.starts_with(&format!("{method} /control?cmd=event,cmdon HTTP/1.1")));
            let mut sent = vec![0; body.len()];
            reader.read_exact(&mut sent).unwrap();
            assert_eq!(sent, body.as_bytes());
            write!(socket, "HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n").unwrap();
            assert_eq!(worker.join().unwrap(), status.starts_with('2'));
        }
    }
}
