//! The active output is captured at the time of a change, before delayed writes.
use super::*;
use std::{
    collections::BTreeMap,
    sync::{LazyLock, Mutex},
};
const FILE: &str = "/home/capsula-rs/output-volumes.json";
type Levels = BTreeMap<String, u8>;
static LEVELS: LazyLock<Mutex<Levels>> = LazyLock::new(|| {
    let saved = fs::read(FILE)
        .ok()
        .and_then(|v| serde_json::from_slice(&v).ok())
        .unwrap_or_default();
    Mutex::new(saved)
});
fn active(config: &str) -> (&str, String) {
    match select_route(config, true) {
        Some((_, id)) => (id, bt_sink(id)),
        None => ("local", "master".into()),
    }
}
fn read(target: &str) -> Option<i32> {
    pactl(&["get-sink-volume", target])?
        .split_whitespace()
        .find_map(|w| w.strip_suffix('%')?.parse().ok())
}
pub fn volume() -> Option<i32> {
    read(&active(&config_output()).1)
}
pub fn set_volume(n: i32) -> bool {
    let config = config_output();
    let (id, target) = active(&config);
    if !(0..=100).contains(&n) || pactl(&["set-sink-volume", &target, &format!("{n}%")]).is_none() {
        return false;
    }
    LEVELS.lock().unwrap().insert(id.to_owned(), n as u8);
    if cast::valid(id) {
        cast::volume(n);
    }
    ui(&format!("overlay volume {n} 5000"));
    true
}
pub(super) fn saved(id: &str) -> i32 {
    let saved = LEVELS
        .lock()
        .unwrap()
        .get(id)
        .copied()
        .filter(|v| *v <= 100);
    saved
        .map(i32::from)
        .unwrap_or_else(|| read("master").unwrap_or(25).clamp(0, 35))
}
pub fn restore(id: &str) -> Result<(), &'static str> {
    let n = saved(id);
    if pactl(&["set-sink-volume", &bt_sink(id), &format!("{n}%")]).is_none() {
        return Err("volume");
    }
    LEVELS.lock().unwrap().insert(id.into(), n as u8);
    save_volume();
    Ok(())
}
pub fn save_volume() {
    let levels = LEVELS.lock().unwrap();
    if let Some(&n) = levels.get("local") {
        save_local_volume(n.into())
    }
    let data = serde_json::to_vec(&*levels).unwrap();
    if fs::read(FILE).ok().as_ref() != Some(&data) && store::atomic(Path::new(FILE), &data).is_err()
    {
        eprintln!("output volume save failed")
    }
}
#[test]
fn separate_volume_targets() {
    assert_eq!(active("local -\nall AA:BB:CC:DD:EE:FF").1, "master");
    assert_eq!(
        active("music AA:BB:CC:DD:EE:FF").1,
        "bluez_sink.AA_BB_CC_DD_EE_FF.a2dp_sink"
    );
    let id = "cast:00112233445566778899aabbccddeeff";
    assert_eq!(active(&format!("music {id}")), (id, "capsula_cast".into()));
}
