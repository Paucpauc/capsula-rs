use super::*;
use std::sync::{
    OnceLock,
    mpsc::{Receiver, channel},
};
fn schema(name: &str) -> Option<&'static Value> {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    let cfg = SCHEMA.get_or_init(|| serde_json::from_str(include_str!("protocol.json")).unwrap());
    cfg["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == name)
}
pub fn known(name: &str) -> bool {
    schema(name).is_some()
}
pub fn valid(name: &str, args: &Value) -> bool {
    let Some(tool) = schema(name) else {
        return false;
    };
    let Some(obj) = args.as_object() else {
        return false;
    };
    let spec = tool["parameters"]["properties"].as_object().unwrap();
    obj.len() == spec.len()
        && obj.iter().all(|(k, v)| {
            let Some(p) = spec.get(k) else { return false };
            if p["enum"]
                .as_array()
                .is_some_and(|values| !values.contains(v))
            {
                return false;
            }
            match string(&p["type"]) {
                "integer" => v.as_i64().is_some_and(|n| {
                    n >= p["minimum"].as_i64().unwrap_or(i64::MIN)
                        && n <= p["maximum"].as_i64().unwrap_or(i64::MAX)
                }),
                "string" => v.as_str().is_some_and(|s| s.len() <= 4096),
                "array" => v.is_array(),
                "boolean" => v.is_boolean(),
                _ => false,
            }
        })
}
// Keep the stored action/value format. Only device commands can run unattended.
pub fn scheduled_call(item: &Value) -> Option<Value> {
    let name = item["action"].as_str()?;
    let value = item["value"].as_str()?;
    if value.chars().any(char::is_control) || value.len() > 1024 {
        return None;
    }
    let args = match name {
        // Alarms saved before configurable devices used a boolean.
        "set_light" => {
            let id = if value.parse::<bool>().ok()? {
                "light_on"
            } else {
                "light_off"
            };
            return scheduled_call(&json!({"action":"control_device","value":id}));
        }
        "control_device" if !value.is_empty() && value.len() <= 64 => {
            json!({"id":value})
        }
        "set_bluetooth" => json!({"enabled":value.parse::<bool>().ok()?}),
        "radio" if !value.trim().is_empty() && !value.contains("://") && value.len() <= 480 => {
            json!({"query":value,"favorites":false})
        }
        "play_my_wave" if value.is_empty() => json!({}),
        "control_player" => json!({"action":value}),
        "set_volume" => json!({"percent":value.parse::<i32>().ok()?}),
        "adjust_volume" => json!({"delta":value.parse::<i32>().ok()?}),
        "set_audio_output" => {
            let args: Value = serde_json::from_str(value).ok()?;
            let device = args["device"].as_str()?;
            if device.chars().any(char::is_control)
                || (args["mode"] != "local" && device.trim().is_empty())
            {
                return None;
            }
            args
        }
        _ => return None,
    };
    let name = if name == "radio" { "play_radio" } else { name };
    valid(name, &args)
        .then(|| json!({"name":name,"call_id":"scheduled","arguments":args.to_string()}))
}

pub type Results = Vec<(String, String, Value)>;
pub fn dispatch(
    calls: Vec<Value>,
    media: &mut media::Media,
    data: &mut store::Store,
    volume: &mut Option<Instant>,
) -> Receiver<Results> {
    dispatch_live(calls, None, media, data, volume)
}

pub fn dispatch_live(
    calls: Vec<Value>,
    timing: Option<&str>,
    media: &mut media::Media,
    data: &mut store::Store,
    volume: &mut Option<Instant>,
) -> Receiver<Results> {
    // A model can return both a scheduled and an immediate call in one batch.
    // Never execute the same requested action early.
    let deferred: Vec<_> = calls
        .iter()
        .filter(|c| matches!(string(&c["name"]), "set_timer" | "set_alarm"))
        .filter_map(|c| serde_json::from_str(string(&c["arguments"])).ok())
        .filter_map(|item| scheduled_call(&item))
        .collect();
    let mut answers = vec![];
    let mut controlled = false;
    let mut jobs = vec![];
    for call in calls {
        let name = string(&call["name"]);
        let id = string(&call["call_id"]).to_owned();
        let args: Value = serde_json::from_str(string(&call["arguments"])).unwrap_or_default();
        let answer = if !valid(name, &args) {
            err("invalid_arguments")
        } else if let Some(cue) = timing
            && matches!(
                name,
                "set_volume"
                    | "adjust_volume"
                    | "control_device"
                    | "set_bluetooth"
                    | "play_my_wave"
                    | "control_player"
                    | "play_radio"
                    | "set_audio_output"
                    | "set_music_output"
            )
        {
            println!("Live blocked tool={name} reason=schedule_required");
            json!({"error":"schedule_required","time_cue":cue,
                "instruction":"Действие не выполнено. Проверь get_alarms и вызови set_alarm или set_timer с исходным действием и сроком. Если срок неясен, уточни. Не подтверждай без сохранения."})
        } else if matches!(name, "set_timer" | "set_alarm")
            && args["action"] == "control_device"
            && !profile::current().actions().any(|a| a.id == args["value"])
        {
            err("unknown_device_action")
        } else if deferred.iter().any(|c| {
            c["name"] == name
                && serde_json::from_str::<Value>(string(&c["arguments"]))
                    .as_ref()
                    .ok()
                    == Some(&args)
        }) {
            err("use_schedule_only")
        } else {
            match name {
                "control_player" if controlled => err("duplicate_player_control"),
                "control_player" => {
                    controlled = true;
                    let action = match string(&args["action"]) {
                        "pause" => "Pause",
                        "resume" => "Play",
                        "next" => "Next",
                        "previous" => "Previous",
                        "stop" => "Stop",
                        _ => unreachable!(),
                    };
                    let Some(answer) = media.local(action, hardware::player) else {
                        jobs.push((id, name.to_owned(), json!(action)));
                        continue;
                    };
                    answer
                }
                "get_volume" | "adjust_volume" | "set_volume" => {
                    if let Some(current) = hardware::volume() {
                        let n = match name {
                            "adjust_volume" => {
                                (current + args["delta"].as_i64().unwrap() as i32).clamp(0, 100)
                            }
                            "set_volume" => args["percent"].as_i64().unwrap() as i32,
                            _ => current,
                        };
                        if n == current {
                            json!({"volume_percent":current})
                        } else if hardware::set_volume(n) {
                            *volume = Some(Instant::now());
                            json!({"volume_percent":n})
                        } else {
                            err("volume")
                        }
                    } else {
                        err("volume")
                    }
                }
                "control_device" | "set_bluetooth" | "find_audio_outputs" | "set_audio_output"
                | "list_music_outputs" | "set_music_output" | "play_my_wave"
                | "get_current_track" | "play_radio" | "list_radio" | "search_radio"
                | "favorite_radio" => {
                    jobs.push((id, name.to_owned(), args));
                    continue;
                }
                _ => data.run(name, &args),
            }
        };
        answers.push((id, name.to_owned(), answer))
    }
    let current = media.track.clone();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut starting = false;
        for (id, name, args) in jobs {
            let v = match name.as_str() {
                "control_player" => media::remote_or_resume(string(&args)),
                "play_radio" | "play_my_wave" if starting => err("duplicate_player_control"),
                "play_radio" | "play_my_wave" => {
                    starting = true;
                    media::prepare(&name, &args)
                }
                "list_radio" | "search_radio" | "favorite_radio" => radio::tool(
                    &name,
                    &args,
                    current.as_ref().and_then(|t| t.station.as_ref()),
                ),
                "control_device" => devices::execute(string(&args["id"])),
                "get_current_track" => media::current_track(current.as_ref()),

                _ => hardware::bt(&name, &args),
            };
            answers.push((id, name, v));
        }
        let _ = tx.send(answers);
    });
    rx
}
#[test]
fn validate() {
    assert!(valid("list_music_outputs", &json!({})));
    assert!(valid("set_music_output", &json!({"id":"local"})));
    assert!(!valid(
        "set_music_output",
        &json!({"id":"local","mode":"all"})
    ));
    for action in ["pause", "resume", "next", "previous", "stop"] {
        assert!(valid("control_player", &json!({"action":action})));
    }
    assert!(!valid("control_player", &json!({"action":"shutdown"})));
    assert!(!valid(
        "control_player",
        &json!({"action":"resume","url":"x"})
    ));
    assert!(!valid("control_player", &json!({})));
    assert!(valid("get_current_track", &json!({})));
    assert!(!valid("get_current_track", &json!({"url":"x"})));
    assert!(valid("adjust_volume", &json!({"delta":-5})));
    assert!(!valid("set_volume", &json!({"percent":101})));
    assert!(!valid("set_light", &json!({"enabled":1})));
    assert!(!valid("play_my_wave", &json!({"url":"x"})));
    assert!(!valid("exec", &json!({})))
}

#[test]
fn do_not_run_scheduled_command_early() {
    let mut media = media::Media::default();
    let mut store = store::Store::open();
    let calls = vec![
        json!({"call_id":"a","name":"control_player","arguments":r#"{"action":"pause"}"#}),
        json!({"call_id":"b","name":"set_timer","arguments":r#"{"seconds":60,"action":"control_player","value":"pause"}"#}),
    ];
    let results = dispatch(calls, &mut media, &mut store, &mut None)
        .recv()
        .unwrap();
    assert_eq!(results[0].2, err("use_schedule_only"));
    assert_eq!(results[1].2["timer_seconds"], 60);
}

#[test]
fn legacy_light_alarm() {
    let call = scheduled_call(&json!({"action":"set_light","value":"false"})).unwrap();
    assert_eq!(call["name"], "control_device");
    assert_eq!(call["arguments"], r#"{"id":"light_off"}"#);
    assert!(!valid(
        "control_device",
        &json!({"id":"light_on","url":"http://example.org"})
    ));
}

#[test]
fn timed_volume_cannot_run_immediately() {
    let mut media = media::Media::default();
    let mut store = store::Store::open();
    let mut volume = None;
    let results = dispatch_live(
        vec![json!({"call_id":"v","name":"set_volume","arguments":r#"{"percent":20}"#})],
        Some("в час ночи"),
        &mut media,
        &mut store,
        &mut volume,
    )
    .recv()
    .unwrap();
    assert_eq!(results[0].2["error"], "schedule_required");
    assert_eq!(results[0].2["time_cue"], "в час ночи");
    assert!(volume.is_none());
}
