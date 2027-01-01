pub(crate) mod costs;
mod notes;
use super::*;
use std::{
    collections::VecDeque,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    time::{SystemTime, UNIX_EPOCH},
};
const ROOT: &str = "/home/.live-memory";
const FIELDS: [&str; 4] = ["name", "city", "timezone", "gender"];
pub fn atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| {
        f.write_all(data)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
fn load(name: &str, empty: Value) -> Value {
    match fs::read(format!("{ROOT}/{name}.json")) {
        Ok(data) if data.len() <= 196608 => serde_json::from_slice(&data).unwrap_or_default(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => empty,
        _ => Value::Null,
    }
}
fn save(name: &str, data: &Value) -> bool {
    if !Path::new(ROOT).exists() && fs::DirBuilder::new().mode(0o700).create(ROOT).is_err() {
        return false;
    }
    atomic(
        &Path::new(ROOT).join(format!("{name}.json")),
        data.to_string().as_bytes(),
    )
    .is_ok()
}
fn key(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 32
        && k.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
fn valid(v: &str) -> bool {
    let s = v.to_lowercase();
    !s.trim().is_empty()
        && v.chars().count() <= 128
        && !v.chars().any(char::is_control)
        && v.bytes().filter(u8::is_ascii_digit).count() < 7
        && ![
            "sk-",
            "password",
            "пароль",
            "bearer ",
            "://",
            "api_key",
            "токен",
        ]
        .iter()
        .any(|w| s.contains(w))
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
fn offset(zone: &str, time: i64) -> Option<i64> {
    if zone == "UTC" {
        return Some(0);
    }
    let b = zone.as_bytes();
    if b.len() == 9 && zone.starts_with("UTC") && matches!(b[3], b'+' | b'-') && b[6] == b':' {
        let h = zone.get(4..6)?.parse::<u32>().ok()?;
        let m = zone.get(7..)?.parse::<u32>().ok()?;
        return (m < 60 && h * 60 + m <= 840)
            .then_some((h * 60 + m) as i64 * if b[3] == b'+' { 60 } else { -60 });
    }
    if zone.is_empty()
        || zone.len() > 80
        || zone.starts_with('/')
        || !b
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || b"/_-+".contains(c))
    {
        return None;
    }
    let data = fs::read(format!("/usr/share/zoneinfo/{zone}")).ok()?;
    if !data.starts_with(b"TZif") {
        return None;
    }
    let num = |i: usize| Some(u32::from_be_bytes(data.get(i..i + 4)?.try_into().ok()?) as usize);
    let (base, width) = if matches!(data[4], b'2'..=b'4') {
        (
            44 + num(20)? + num(24)? + num(28)? * 8 + num(32)? * 5 + num(36)? * 6 + num(40)?,
            8,
        )
    } else {
        (0, 4)
    };
    let count = num(base + 32)?;
    let start = base + 44;
    let mut index = 0;
    for i in 0..count {
        let p = start + i * width;
        let t = if width == 8 {
            i64::from_be_bytes(data.get(p..p + 8)?.try_into().ok()?)
        } else {
            num(p)? as i32 as i64
        };
        if t > time {
            break;
        }
        index = *data.get(start + width * count + i)? as usize;
    }
    if index >= num(base + 36)? {
        return None;
    }
    Some(num(start + (width + 1) * count + 6 * index)? as i32 as i64)
}
fn local(zone: &str, t: i64) -> Option<(i32, i32, i32)> {
    let stamp = t + offset(zone, t)?;
    // SAFETY: gmtime_r initializes the caller-provided tm on success.
    let tm = unsafe {
        let mut out = std::mem::zeroed();
        if libc::gmtime_r(&stamp, &mut out).is_null() {
            return None;
        }
        out
    };
    Some((
        (tm.tm_year + 1900) * 10000 + (tm.tm_mon + 1) * 100 + tm.tm_mday,
        tm.tm_hour * 60 + tm.tm_min,
        (tm.tm_wday + 6) % 7 + 1,
    ))
}
fn action(i: &Value) -> bool {
    let Some(v) = i["value"].as_str() else {
        return false;
    };
    if v.chars().any(char::is_control) {
        return false;
    }
    match string(&i["action"]) {
        "ring" => v.is_empty(),
        "volume" => v.len() <= 3 && v.parse::<u8>().is_ok_and(|n| n <= 100),
        "say" | "ask" | "radio" => !v.trim().is_empty() && v.chars().count() <= 384,
        _ => tools::scheduled_call(i).is_some(),
    }
}
fn public(i: &Value) -> Value {
    let m = i["minute"].as_i64().unwrap_or(0);
    json!({"id":i["id"],"time":format!("{:02}:{:02}",m/60,m%60),"date_yyyymmdd":if i["date"]==0{Value::Null}else{i["date"].clone()},"weekdays":i["weekdays"],"action":i["action"],"value":i["value"]})
}
pub struct Store {
    facts: Value,
    notes: Value,
    alarms: Value,
    timer: Option<(Instant, Value)>,
    last: i64,
    pub due: VecDeque<Value>,
    pub ringing: Option<(Instant, i64)>,
}
impl Store {
    pub fn open() -> Self {
        let mut facts = load("facts", json!({}));
        if !facts
            .as_object()
            .is_some_and(|m| m.len() <= 32 && m.iter().all(|(k, v)| key(k) && valid(string(v))))
        {
            facts = Value::Null
        }
        let mut alarms = load("alarms", json!({"alarms":[],"next":1}));
        if !alarms["next"]
            .as_i64()
            .is_some_and(|n| n > 0 && n < i64::MAX)
            || !alarms["alarms"].as_array().is_some_and(|a| {
                a.len() <= 32
                    && a.iter().all(|i| {
                        action(i)
                            && i["minute"].as_u64().is_some_and(|n| n < 1440)
                            && i["weekdays"].is_array()
                            && ["id", "date", "last"].iter().all(|k| i[*k].is_i64())
                    })
            })
        {
            alarms = Value::Null
        }
        Self {
            facts,
            notes: notes::open(),
            alarms,
            timer: None,
            last: 0,
            due: VecDeque::new(),
            ringing: None,
        }
    }
    pub fn valid(&self) -> bool {
        self.facts.is_object() && self.alarms.is_object()
    }
    pub fn snapshot(&self) -> Value {
        json!({"facts":self.facts,"notes":self.notes})
    }
    fn alarms_snapshot(&self) -> Value {
        json!({
            "timezone": self.facts["timezone"],
            "alarms": self.alarms["alarms"].as_array().map(|list| list.iter().map(public).collect::<Vec<_>>()),
            "timer_seconds": self.remaining(),
            "timer": self.timer.as_ref().map(|(_, i)| i),
            "ringing": self.ringing.is_some()
        })
    }
    // The web view includes the speaker's date and display labels, never
    // device HTTP settings. Keep get_alarms for Live unchanged.
    pub fn schedule(&self, devices: &[devices::Device]) -> Value {
        let mut view = self.alarms_snapshot();
        let zone = string(&self.facts["timezone"]);
        if let Some((date, _, _)) = local(zone, now()) {
            view["today"] = json!(date);
        }
        view["ringing_timer"] = json!(self.ringing.is_some_and(|(_, id)| id == 0));
        view["queued"] = json!(
            self.due
                .iter()
                .map(|i| json!({
                    "id":i["id"],"action":i["action"],"value":i["value"]
                }))
                .collect::<Vec<_>>()
        );
        for key in ["alarms", "queued", "timer"] {
            let items = match &mut view[key] {
                Value::Array(items) => items.as_mut_slice(),
                Value::Object(_) => std::slice::from_mut(&mut view[key]),
                _ => continue,
            };
            for item in items {
                let id = match string(&item["action"]) {
                    "control_device" => string(&item["value"]),
                    "set_light" if item["value"] == "true" => "light_on",
                    "set_light" => "light_off",
                    _ => continue,
                };
                item["label"] = json!(devices::action_label(devices, id));
            }
        }
        view
    }
    pub fn context(&self) -> Value {
        let mut v = self.facts.clone();
        if v.is_object() {
            v["_missing"] = json!(
                FIELDS
                    .iter()
                    .filter(|k| v[**k].is_null())
                    .collect::<Vec<_>>()
            )
        }
        if self.notes.as_object().is_some_and(|m| !m.is_empty()) {
            if !v.is_object() {
                v = json!({});
            }
            v["_notebook"] = self.note_context(now());
        }
        v
    }
    fn memory(&mut self, name: &str, a: &Value) -> Value {
        let mut f = self.facts.clone();
        let Some(map) = f.as_object_mut() else {
            return err("memory_unavailable");
        };
        if name == "recall" {
            return json!({"facts":f});
        }
        let k = string(&a["key"]);
        if !key(k) {
            return err("invalid_key");
        }
        let status = if name == "forget" {
            if map.remove(k).is_none() {
                return json!({"status":"not_found"});
            }
            "forgotten"
        } else {
            let value = string(&a["fact"]);
            if !valid(value) {
                return err("invalid_fact");
            }
            let v = value.trim();
            if k == "timezone" && v != "skip" && offset(v, now()).is_none() {
                return err("use_IANA_or_UTC+03:00");
            }
            if map.get(k).is_some_and(|x| x == v)
                || (!FIELDS.contains(&k) && map.values().any(|x| x == v))
            {
                return json!({"status":"already_saved"});
            }
            if map.len() >= 32 && !map.contains_key(k) {
                return err("memory_full");
            }
            if map.insert(k.into(), json!(v)).is_some() {
                "updated"
            } else {
                "saved"
            }
        };
        if !save("facts", &f) {
            return err("memory_unavailable");
        }
        self.facts = f;
        json!({"status":status})
    }
    pub fn remaining(&self) -> u64 {
        self.timer.as_ref().map_or(0, |(when, _)| {
            when.saturating_duration_since(Instant::now())
                .as_millis()
                .div_ceil(1000) as u64
        })
    }
    pub fn tick(&mut self) {
        self.tick_at(now(), save);
    }
    fn tick_at(&mut self, time: i64, persist: fn(&str, &Value) -> bool) {
        if self.remaining() == 0
            && let Some((_, i)) = self.timer.take()
        {
            self.due.push_back(i)
        }
        if self.ringing.is_some_and(|(t, _)| t.elapsed() >= secs(60)) {
            self.ringing = None
        }
        if self.last == time
            || !self.alarms["alarms"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
        {
            return;
        }
        self.last = time;
        let Some((date, min, day)) = local(string(&self.facts["timezone"]), time) else {
            return;
        };
        let mut changed = false;
        self.alarms["alarms"]
            .as_array_mut()
            .unwrap()
            .retain_mut(|i| {
                let d = i["date"].as_i64().unwrap();
                let m = i["minute"].as_i64().unwrap();
                if d > 0 && (d, m) < (date as i64, min as i64) {
                    changed = true;
                    return false;
                }
                if m == min as i64
                    && (d == date as i64
                        || (d == 0
                            && i["weekdays"].as_array().unwrap().contains(&json!(day))
                            && i["last"].as_i64().unwrap() < date as i64))
                {
                    changed = true;
                    self.due.push_back(i.clone());
                    i["last"] = json!(date);
                    return d == 0;
                }
                true
            });
        if changed && !persist("alarms", &self.alarms) {
            eprintln!("alarm storage unavailable")
        }
    }
    pub fn run(&mut self, name: &str, a: &Value) -> Value {
        self.run_at(name, a, now(), save)
    }
    fn run_at(
        &mut self,
        name: &str,
        a: &Value,
        time: i64,
        persist: fn(&str, &Value) -> bool,
    ) -> Value {
        let invalid = err("invalid_arguments");
        match name {
            "save_note" | "list_notes" | "delete_note" => return self.note(name, a, time, persist),
            "recall" | "remember" | "forget" => return self.memory(name, a),
            "get_alarms" => return self.alarms_snapshot(),
            "set_timer" if action(a) => {
                let Some(n) = a["seconds"].as_u64().filter(|v| (1..=86400).contains(v)) else {
                    return invalid;
                };
                self.timer = Some((
                    Instant::now() + secs(n),
                    json!({"id":0,"action":a["action"],"value":a["value"]}),
                ));
                return json!({"timer_seconds":n,"action":a["action"]});
            }
            "set_alarm" | "cancel_alarm" => {}
            _ => return invalid,
        }
        let mut state = self.alarms.clone();
        let result = if name == "cancel_alarm" {
            let Some(id) = a["id"].as_i64().filter(|v| *v >= -1) else {
                return invalid;
            };
            if id <= 0 {
                if id == 0 {
                    self.timer = None
                }
                if id == -1 || self.ringing.is_some_and(|(_, n)| n == 0) {
                    self.ringing = None
                }
                return json!({"cancelled":id});
            }
            let Some(items) = state["alarms"].as_array_mut() else {
                return err("storage");
            };
            let n = items.len();
            items.retain(|i| i["id"] != id);
            if items.len() == n {
                return err("not_found");
            }
            json!({"cancelled":id})
        } else {
            let (Some(h), Some(m), Some(days)) = (
                a["hour"].as_u64(),
                a["minute"].as_u64(),
                a["weekdays"].as_array(),
            ) else {
                return invalid;
            };
            let day = string(&a["day"]);
            if !action(a)
                || h > 23
                || m > 59
                || !matches!(day, "next" | "today" | "tomorrow")
                || (!days.is_empty() && day != "next")
                || days.len() > 7
                || days
                    .iter()
                    .any(|d| !d.as_u64().is_some_and(|n| (1..=7).contains(&n)))
            {
                return invalid;
            }
            let zone = string(&self.facts["timezone"]);
            let Some((today, current, _)) = local(zone, time) else {
                return err("timezone_required");
            };
            if today < 20240101 {
                return err("clock_not_set");
            }
            let minute = (h * 60 + m) as i32;
            let passed = minute <= current;
            if day == "today" && passed {
                return err("time_passed");
            }
            let date = if !days.is_empty() {
                0
            } else if passed || day == "tomorrow" {
                local(zone, time + (36 - current / 60) as i64 * 3600).map_or(today, |v| v.0)
            } else {
                today
            };
            let mut days = days.clone();
            days.sort_by_key(|v| v.as_u64());
            days.dedup();
            let Some(id) = state["next"].as_i64() else {
                return err("storage");
            };
            let item = json!({"id":id,"action":a["action"],"value":a["value"],"minute":minute,"date":date,"weekdays":days,"last":if passed&&date==0{today}else{0}});
            let items = state["alarms"].as_array_mut().unwrap();
            if let Some(old) = items.iter().find(|old| {
                ["minute", "date", "weekdays", "action", "value"]
                    .iter()
                    .all(|k| old[*k] == item[*k])
            }) {
                return json!({"existing":public(old)});
            }
            if items.len() >= 32 || id == i64::MAX {
                return err("alarm_limit");
            }
            let result = json!({"created":public(&item)});
            items.push(item);
            state["next"] = json!(id + 1);
            result
        };
        if !persist("alarms", &state) {
            return err("storage");
        }
        self.alarms = state;
        result
    }
}
#[test]
fn calendar() {
    assert_eq!(offset("UTC-03:30", 0), Some(-12600));
    assert_eq!(local("UTC", 0), Some((19700101, 0, 4)));
    assert!(offset("../etc/passwd", 0).is_none());
    assert!(!valid("пароль example"));
    assert!(valid("Москва"));
}

#[test]
fn timer_and_dismissal() {
    // Empty storage and an in-memory timer. No access to the device profile.
    let mut s = Store {
        facts: json!({}),
        notes: json!({}),
        alarms: json!({"alarms":[],"next":1}),
        timer: None,
        last: 0,
        due: VecDeque::new(),
        ringing: None,
    };
    let timer = |n| json!({"seconds":n,"action":"ring","value":""});
    assert_eq!(s.run("set_timer", &timer(0)), err("invalid_arguments"));
    s.run("set_timer", &timer(42));
    assert_eq!(s.remaining(), 42);
    s.run("cancel_alarm", &json!({"id":0}));
    assert_eq!(s.remaining(), 0);
    s.run("set_timer", &timer(5));
    s.timer.as_mut().unwrap().0 = Instant::now();
    s.tick();
    s.tick();
    assert_eq!(s.due.len(), 1);
    s.ringing = Some((Instant::now(), 0));
    s.run("cancel_alarm", &json!({"id":-1}));
    assert!(s.ringing.is_none())
}

#[cfg(test)]
mod scheduled {
    use super::*;
    // 2025-01-01, Wednesday, 09:00 in UTC+03:00.
    const NINE: i64 = 1735689600 + 6 * 3600;
    fn persist(name: &str, state: &Value) -> bool {
        assert_eq!(name, "alarms");
        assert!(state["alarms"].as_array().unwrap().iter().all(action));
        true
    }
    fn store() -> Store {
        Store {
            facts: json!({"timezone":"UTC+03:00"}),
            notes: json!({}),
            alarms: json!({"alarms":[],"next":1}),
            timer: None,
            last: 0,
            due: VecDeque::new(),
            ringing: None,
        }
    }
    fn light(s: &mut Store, enabled: bool) {
        let item = s.due.pop_front().unwrap();
        let call = tools::scheduled_call(&item).unwrap();
        assert_eq!(call["name"], "control_device");
        assert_eq!(
            serde_json::from_str::<Value>(string(&call["arguments"])).unwrap(),
            json!({"id":if enabled {"light_on"} else {"light_off"}})
        );
        assert!(s.due.is_empty() && s.ringing.is_none());
    }
    #[test]
    fn schedule_is_read_only_and_resolves_actions() {
        let mut s = store();
        let item = json!({"hour":10,"minute":15,"day":"next","weekdays":[],"action":"say","value":"Позвонить"});
        s.run_at("set_alarm", &item, NINE, persist);
        s.run_at("set_alarm",&json!({"hour":7,"minute":30,"day":"next","weekdays":[1,5],"action":"set_light","value":"true"}),NINE,persist);
        s.run(
            "set_timer",
            &json!({"seconds":120,"action":"control_device","value":"light_on"}),
        );
        s.due
            .push_back(json!({"id":0,"action":"ask","value":"Погода"}));
        s.ringing = Some((Instant::now(), 0));
        let view = s.schedule(&[devices::test_device()]);
        assert_eq!(view["alarms"][0]["date_yyyymmdd"], 20250101);
        assert_eq!(view["alarms"][0]["value"], "Позвонить");
        assert_eq!(view["alarms"][1]["weekdays"], json!([1, 5]));
        assert_eq!(view["alarms"][1]["label"], "Свет · Включить");
        assert_eq!(view["timer"]["label"], "Свет · Включить");
        assert_eq!(view["queued"][0]["value"], "Погода");
        assert_eq!(view["ringing_timer"], true);
        assert!(!view.to_string().contains("http"));
        assert_eq!(s.due.len(), 1);
        assert!(s.alarms_snapshot()["timer"].get("label").is_none());
    }
    #[test]
    fn one_am_volume_shows_in_schedule_and_runs_once() {
        let mut s = store();
        let midnight = NINE - 9 * 3600;
        let args = json!({"hour":1,"minute":0,"day":"next","weekdays":[],"action":"set_volume","value":"20"});
        assert!(tools::valid("set_alarm", &args));
        let result = s.run_at("set_alarm", &args, midnight + 53 * 60, persist);
        let row = s.schedule(&[])["alarms"][0].clone();
        assert_eq!(row, result["created"]);
        assert_eq!(row["time"], "01:00");
        assert_eq!(row["date_yyyymmdd"], 20250101);
        s.tick_at(midnight + 3599, persist);
        assert!(s.due.is_empty());
        s.tick_at(midnight + 3600, persist);
        s.tick_at(midnight + 3601, persist);
        assert!(s.schedule(&[])["alarms"].as_array().unwrap().is_empty());
        let call = tools::scheduled_call(&s.due.pop_front().unwrap()).unwrap();
        assert_eq!(call["name"], "set_volume");
        assert_eq!(call["arguments"], r#"{"percent":20}"#);
        assert!(s.due.is_empty());
    }
    #[test]
    fn light_in_one_minute() {
        let mut s = store();
        let a = json!({"seconds":60,"action":"control_device","value":"light_on"});
        assert!(tools::valid("set_timer", &a));
        assert_eq!(s.run("set_timer", &a)["timer_seconds"], 60);
        s.tick_at(NINE, persist);
        assert!(s.due.is_empty());
        assert_eq!(
            s.run("get_alarms", &json!({}))["timer"]["value"],
            "light_on"
        );
        s.timer.as_mut().unwrap().0 = Instant::now();
        s.tick_at(NINE + 60, persist);
        s.tick_at(NINE + 61, persist);
        light(&mut s, true);
    }
    #[test]
    fn light_at_nine() {
        let mut s = store();
        let mut a = json!({"hour":9,"minute":0,"day":"next","weekdays":[],"action":"control_device","value":"light_on"});
        assert!(tools::valid("set_alarm", &a));
        let created = s.run_at("set_alarm", &a, NINE - 1, persist);
        assert_eq!(created["created"]["date_yyyymmdd"], 20250101);
        assert_eq!(
            s.run_at("set_alarm", &a, NINE - 1, persist)["existing"],
            created["created"]
        );
        s.tick_at(NINE - 1, persist);
        assert!(s.due.is_empty());
        s.tick_at(NINE, persist);
        s.tick_at(NINE + 1, persist);
        light(&mut s, true);
        assert!(s.alarms["alarms"].as_array().unwrap().is_empty());
        let tomorrow = s.run_at("set_alarm", &a, NINE + 1, persist);
        assert_eq!(tomorrow["created"]["date_yyyymmdd"], 20250102);
        s.run_at(
            "cancel_alarm",
            &json!({"id":tomorrow["created"]["id"]}),
            NINE + 2,
            persist,
        );
        a["weekdays"] = json!([4]);
        a["value"] = json!("light_off");
        s.run_at("set_alarm", &a, NINE + 3, persist);
        for day in [1, 8] {
            s.tick_at(NINE + 86400 * day, persist);
            s.tick_at(NINE + 86400 * day + 1, persist);
            light(&mut s, false);
        }
    }
    #[test]
    fn only_valid_device_actions() {
        for (name, value) in [
            ("control_device", "light_off"),
            ("set_bluetooth", "true"),
            ("control_player", "pause"),
            ("play_my_wave", ""),
            ("set_volume", "34"),
            ("adjust_volume", "-5"),
            ("set_audio_output", r#"{"mode":"music","device":"Speaker"}"#),
        ] {
            let item = json!({"action":name,"value":value});
            assert!(action(&item));
            let call = tools::scheduled_call(&item).unwrap();
            let arguments = serde_json::from_str(string(&call["arguments"])).unwrap();
            assert!(tools::valid(name, &arguments));
            assert!(tools::valid(
                "set_timer",
                &json!({"action":name,"value":value,"seconds":1})
            ));
            assert!(tools::valid(
                "set_alarm",
                &json!({"action":name,"value":value,"hour":1,"minute":0,"day":"next","weekdays":[]})
            ));
        }
        for (name, value) in [
            ("set_light", "yes"),
            ("set_bluetooth", ""),
            ("control_player", "shutdown"),
            ("play_my_wave", "url"),
            ("set_volume", "101"),
            ("adjust_volume", "-101"),
            ("set_audio_output", "{}"),
            ("set_timer", "1"),
            ("forget", "city"),
            ("get_volume", ""),
        ] {
            assert!(!action(&json!({"action":name,"value":value})));
        }
    }
}
