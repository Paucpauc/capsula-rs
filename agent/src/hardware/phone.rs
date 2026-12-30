//! A2DP is an input. Never treat a Bluetooth output speaker as a remote player.
use super::*;

const PLAYER: &str = "org.bluez.MediaPlayer1";
struct Remote {
    path: String,
    playing: bool,
}

fn device(source: &str) -> Option<&str> {
    let id = source
        .strip_prefix("bluez_source.")?
        .strip_suffix(".a2dp_source")?;
    address(&id.replace('_', ":")).then_some(id)
}
// PulseAudio removes bluez_source on pause. The card and AVRCP player
// survive even when Active Profile changes to off.
fn phones(list: &str) -> impl Iterator<Item = &str> {
    list.split("Card #").filter_map(|card| {
        let id = card
            .lines()
            .find_map(|l| l.trim().strip_prefix("Name: bluez_card."))?;
        let input = card
            .lines()
            .any(|l| l.trim().starts_with("a2dp_source:") && !l.contains("available: no"));
        (input && address(&id.replace('_', ":"))).then_some(id)
    })
}
fn cards() -> Option<String> {
    pactl(&["list", "cards"])
}
fn get(path: &str, interface: &str, key: &str) -> Option<String> {
    dbus(
        path,
        "org.freedesktop.DBus.Properties.Get",
        &[interface, key],
    )
}
fn player_path(id: &str) -> Option<String> {
    let dev = format!("{ADAPTER}/dev_{id}");
    let obj = get(&dev, "org.bluez.MediaControl1", "Player")?;
    let path = obj.split('\'').nth(1)?;
    let index = path.strip_prefix(&format!("{dev}/player"))?;
    if index.is_empty() || !index.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(path.into())
}
fn remote(id: &str) -> Option<Remote> {
    let path = player_path(id)?;
    let status = get(&path, PLAYER, "Status")?;
    let playing = match status.split('\'').nth(1)? {
        "playing" | "forward-seek" | "reverse-seek" => true,
        "paused" => false,
        _ => return None,
    };
    Some(Remote { path, playing })
}
fn select(players: impl Iterator<Item = Remote>) -> Result<Option<Remote>, ()> {
    let mut active = None;
    let mut paused = None;
    let mut multiple = false;
    for p in players {
        if p.playing {
            if active.replace(p).is_some() {
                return Err(());
            }
        } else if paused.replace(p).is_some() {
            multiple = true;
        }
    }
    if active.is_none() && multiple {
        return Err(());
    }
    Ok(active.or(paused))
}
fn current() -> Result<Option<Remote>, ()> {
    let list = cards().ok_or(())?;
    select(phones(&list).filter_map(remote))
}
fn send(p: &Remote, action: &str) -> bool {
    dispatch(p, action, |method| {
        dbus(&p.path, &format!("{PLAYER}.{method}"), &[]).is_some()
    })
}
fn dispatch(p: &Remote, action: &str, call: impl FnOnce(&str) -> bool) -> bool {
    let method = match action {
        "Toggle" => {
            if p.playing {
                "Pause"
            } else {
                "Play"
            }
        }
        "Play" if p.playing => return true,
        "Pause" if !p.playing => return true,
        "Play" | "Pause" | "Stop" | "Next" | "Previous" => action,
        _ => return false,
    };
    call(method)
}
pub fn command(action: &str) -> Value {
    match current() {
        Ok(Some(p)) if send(&p, action) => json!({"status":"accepted","source":"bluetooth"}),
        Ok(Some(_)) => err("phone_command_failed"),
        Ok(None) => err("no_active_player"),
        Err(()) => err("phone_unavailable"),
    }
}
pub fn connected() -> bool {
    cards().is_some_and(|s| phones(&s).next().is_some())
}
pub fn resume_connected() -> Value {
    let list = cards().unwrap_or_default();
    let mut devices = phones(&list);
    let Some(id) = devices.next() else {
        return err("no_active_player");
    };
    if devices.next().is_some() {
        return err("ambiguous_phone");
    }
    let sent = if let Some(path) = player_path(id) {
        send(
            &Remote {
                path,
                playing: false,
            },
            "Play",
        )
    } else {
        dbus(
            &format!("{ADAPTER}/dev_{id}"),
            "org.bluez.MediaControl1.Play",
            &[],
        )
        .is_some()
    };
    if sent {
        json!({"status":"accepted","source":"bluetooth"})
    } else {
        err("phone_command_failed")
    }
}
pub fn pause_for_start() -> bool {
    match current() {
        Ok(Some(p)) if p.playing => send(&p, "Pause"),
        Ok(_) => true,
        Err(()) => false,
    }
}

// Read quoted GVariant strings, including apostrophes in double-quoted names.
fn quoted(text: &str) -> Option<(String, &str)> {
    let quote = text.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let mut value = String::new();
    let mut chars = text[1..].chars();
    while let Some(c) = chars.next() {
        if c == quote {
            return Some((value, chars.as_str()));
        }
        let c = if c == '\\' { chars.next()? } else { c };
        if !c.is_control() && value.len() < 800 {
            value.push(c);
        }
    }
    None
}
fn metadata(raw: &str, result: &mut Value) {
    let mut rest = raw;
    while let Some(i) = rest.find(['\'', '"']) {
        let Some((key, tail)) = quoted(&rest[i..]) else {
            break;
        };
        rest = tail;
        let Some(value) = tail
            .trim_start()
            .strip_prefix(':')
            .and_then(|v| v.trim_start().strip_prefix('<'))
        else {
            continue;
        };
        if let Some((v, tail)) = quoted(value.trim_start()) {
            rest = tail;
            if matches!(key.as_str(), "Title" | "Artist" | "Album")
                && !v.trim().is_empty()
                && !v.contains("://")
            {
                result[key.to_lowercase()] = json!(v.trim().chars().take(200).collect::<String>());
            }
        }
    }
}
pub fn info() -> Option<Value> {
    let p = current().ok()??;
    let mut result = json!({"source":"bluetooth","status":if p.playing {"playing"}else{"paused"}});
    if let Some(raw) = get(&p.path, PLAYER, "Track") {
        metadata(&raw, &mut result);
    }
    Some(result)
}
pub fn is_input(block: &str, modules: &str) -> bool {
    if !block.contains("Driver: module-loopback") {
        return false;
    }
    let Some(id) = block
        .lines()
        .find_map(|l| l.trim().strip_prefix("Owner Module: "))
    else {
        return false;
    };
    modules.lines().any(|l| {
        let mut fields = l.split_whitespace();
        fields.next() == Some(id)
            && fields.next() == Some("module-loopback")
            && fields.any(|s| {
                s.strip_prefix("source=")
                    .and_then(|s| device(s.trim_matches('"')))
                    .is_some()
            })
    })
}
fn trim(inputs: &str, modules: &str, base: u32, duck: bool, mut set: impl FnMut(&str, u32)) {
    for block in inputs
        .split("Sink Input #")
        .skip(1)
        .filter(|s| is_input(s, modules))
    {
        let Some(id) = block.lines().next().filter(|s| s.parse::<u32>().is_ok()) else {
            continue;
        };
        // Role ducking applies a separate factor. Only compensate manually
        // if this firmware did not assign the music role to its loopback.
        let auto = block.contains("media.role = \"music\"")
            && modules.contains("trigger_roles=capsula-live");
        let target = if duck && !auto {
            (base as f64 * 10_f64.powf(-15.0 / 60.0)).round() as u32
        } else {
            base
        };
        let volume = block
            .lines()
            .find_map(|l| l.trim().strip_prefix("Volume: "))
            .and_then(|l| l.split_whitespace().find_map(|s| s.parse::<u32>().ok()));
        if volume != Some(target) {
            set(id, target);
        }
    }
}
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    #[default]
    Idle,
    Playing,
    Paused,
}
pub fn watch(duck: bool) -> State {
    let list = cards().unwrap_or_default();
    if phones(&list).next().is_none() {
        return State::Idle;
    }
    if list.contains("Active Profile: a2dp_source")
        && let Some(inputs) = pactl(&["list", "sink-inputs"])
        && let Some(modules) = pactl(&["list", "short", "modules"])
    {
        trim(
            &inputs,
            &modules,
            music::music_volume(&fs::read_to_string(SETTINGS).unwrap_or_default()),
            duck,
            |id, target| {
                pactl(&["set-sink-input-volume", id, &target.to_string()]);
            },
        );
    }
    let mut state = State::Idle;
    for p in phones(&list).filter_map(remote) {
        if p.playing {
            return State::Playing;
        }
        state = State::Paused;
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn toggle_after_profile_switches_off() {
        let card = "Card #4\n Name: bluez_card.11_22_33_44_55_66\n a2dp_source: High Fidelity Capture (available: yes)\n Active Profile: ";
        for (profile, playing, expected) in [("a2dp_source", true, "Pause"), ("off", false, "Play")]
        {
            let list = format!("{card}{profile}");
            let p = select(phones(&list).map(|id| Remote {
                path: id.into(),
                playing,
            }))
            .unwrap()
            .unwrap();
            assert!(dispatch(&p, "Toggle", |method| method == expected));
        }
    }
    #[test]
    fn identify_input_not_speaker() {
        let list = "Card #3\n Name: bluez_card.01_02_03_04_05_06\n a2dp_sink: Speaker\nCard #4\n Name: bluez_card.11_22_33_44_55_66\n a2dp_source: High Fidelity Capture (available: yes)\n Active Profile: off";
        assert_eq!(phones(list).collect::<Vec<_>>(), vec!["11_22_33_44_55_66"]);
        assert!(
            phones(&list.replace("available: yes", "available: no"))
                .next()
                .is_none()
        );
    }
    #[test]
    fn trim_only_phone_loopback() {
        let modules = "27 module-loopback source=\"bluez_source.11_22_33_44_55_66.a2dp_source\" source_dont_move=true\n28 module-loopback source=master.monitor\n14 module-role-ducking trigger_roles=capsula-live ducking_roles=music";
        let inputs = "Sink Input #42\n Driver: module-loopback.c\n Owner Module: 27\n Volume: front-left: 65536 / 100%\n media.role = \"music\"\nSink Input #43\n Driver: module-loopback.c\n Owner Module: 28\n";
        let mut set = vec![];
        trim(inputs, modules, 41350, true, |id, v| {
            set.push((id.to_string(), v))
        });
        assert_eq!(set, [("42".into(), 41350)]);
        trim(
            &inputs.replace("65536", "41350"),
            modules,
            41350,
            false,
            |_, _| panic!("already set"),
        );
        trim(
            &inputs.replace("music", "unknown"),
            modules,
            41350,
            true,
            |id, v| {
                assert_eq!(id, "42");
                assert!((23250..23260).contains(&v));
            },
        );
    }
    #[test]
    fn metadata_only() {
        let mut info = json!({});
        metadata(
            r#"(<{'Title': <"L'été, live">, 'Artist': <'Тест'>, 'Album': <'One'>, 'Duration': <uint32 100>, 'URL': <'https://example.org'>}>,)"#,
            &mut info,
        );
        assert_eq!(
            info,
            json!({"title":"L'été, live","artist":"Тест","album":"One"})
        );
        let mut missing = json!({});
        metadata("(<@a{sv} {}>,)", &mut missing);
        assert_eq!(missing, json!({}));
    }
    #[test]
    fn unique_active_phone() {
        let item = |playing| Remote {
            path: "example".into(),
            playing,
        };
        assert!(
            select([item(false), item(true)].into_iter())
                .unwrap()
                .unwrap()
                .playing
        );
        assert!(select([item(true), item(true)].into_iter()).is_err());
        assert!(select([item(false), item(false)].into_iter()).is_err());
    }
}
