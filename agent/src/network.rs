//! Let wpa_supplicant retry saved networks. Never bring down a healthy link.
use super::*;
pub struct Network {
    checked: Option<Instant>,
    lost: Option<Instant>,
    interval: Duration,
    delay: Duration,
}
impl Network {
    pub fn new(ini: &str) -> Self {
        let setting = |k, d| {
            ms(option(ini, "network", k)
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(d)
                .max(1000))
        };
        Self {
            checked: None,
            lost: None,
            interval: setting("watchdog_ms", 30000),
            delay: setting("ap_after_ms", 180000),
        }
    }
    pub fn offline(&mut self) -> bool {
        if self.checked.is_none_or(|t| t.elapsed() >= self.interval) {
            self.checked = Some(Instant::now());
            if let Ok(state) = fs::read_to_string("/sys/class/net/wlan0/operstate") {
                if state.trim() == "up" {
                    self.lost = None
                } else if self.lost.get_or_insert_with(Instant::now).elapsed() >= self.delay {
                    std::thread::spawn(|| {
                        let _ = Command::new("/usr/sbin/wpa_cli")
                            .args(["-i", "wlan0", "reconnect"])
                            .output();
                    });
                }
            }
        }
        self.lost.is_some()
    }
}
