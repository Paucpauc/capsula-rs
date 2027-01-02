use super::*;
use std::{
    io::BufRead,
    sync::{
        LazyLock, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
};

struct Event {
    output: String,
    action: &'static str,
}
static COMMANDS: LazyLock<(SyncSender<Event>, Mutex<Receiver<Event>>)> = LazyLock::new(|| {
    let (tx, rx) = mpsc::sync_channel(16);
    (tx, Mutex::new(rx))
});

fn decode(action: &str) -> Option<&'static str> {
    Some(match action {
        "Play" => "Play",
        "Pause" => "Pause",
        "PlayPause" => "Toggle",
        "Next" => "Next",
        "Previous" => "Previous",
        "Stop" => "Stop",
        _ => return None,
    })
}
pub fn listen(output: String, reader: impl BufRead + Send + 'static) {
    std::thread::spawn(move || {
        for line in reader.lines().map_while(Result::ok) {
            if let Some(seq) = line.strip_prefix("Relay ").and_then(|v| v.parse().ok()) {
                cast::relay(seq);
            } else if let Some(action) = decode(&line) {
                let _ = COMMANDS.0.try_send(Event {
                    output: output.clone(),
                    action,
                });
            }
        }
    });
}
pub fn poll() -> Option<&'static str> {
    let evt = COMMANDS.1.try_lock().ok()?.try_recv().ok()?;
    if select_route(&config_output(), true)?.1 != evt.output {
        return None;
    }
    println!(
        "REMOTE source={} action={}",
        if cast::valid(&evt.output) {
            "cast"
        } else {
            "avrcp"
        },
        evt.action
    );
    Some(evt.action)
}

struct Controller {
    id: String,
    child: Child,
    last: String,
}
impl Drop for Controller {
    fn drop(&mut self) {
        self.child.stdin.take();
        let _ = self.child.wait();
    }
}
static BT: Mutex<Option<Controller>> = Mutex::new(None);

// Invoked on the media worker. Never register a remote player for a phone input.
pub fn bluetooth(status: &str) {
    let mut controller = BT.lock().unwrap();
    let config = config_output();
    let Some((_, id)) = select_route(&config, true).filter(|(_, id)| address(id)) else {
        *controller = None;
        return;
    };
    if let Some(bt) = controller.as_mut() {
        if bt.id == id && matches!(bt.child.try_wait(), Ok(None)) {
            if bt.last != status
                && let Some(pipe) = bt.child.stdin.as_mut()
            {
                if writeln!(pipe, "{}", json!({"status":status})).is_ok() {
                    bt.last = status.into()
                } else {
                    *controller = None
                }
            }
            return;
        }
        *controller = None;
    }
    let Ok(mut child) = Command::new(helper_path())
        .arg("avrcp")
        .env("GOMAXPROCS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
    else {
        return;
    };
    listen(id.into(), io::BufReader::new(child.stdout.take().unwrap()));
    let mut bt = Controller {
        id: id.into(),
        child,
        last: status.into(),
    };
    if writeln!(
        bt.child.stdin.as_mut().unwrap(),
        "{}",
        json!({"status":status})
    )
    .is_ok()
    {
        *controller = Some(bt)
    }
}

#[test]
fn remote_command_allowlist() {
    assert_eq!(decode("PlayPause"), Some("Toggle"));
    for cmd in ["Play", "Pause", "Next", "Previous", "Stop"] {
        assert_eq!(decode(cmd), Some(cmd))
    }
    for cmd in ["READY", "CLOSE", "Interrupted", "Next URL", ""] {
        assert_eq!(decode(cmd), None)
    }
}
