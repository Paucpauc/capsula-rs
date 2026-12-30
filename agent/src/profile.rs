use super::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, LazyLock, RwLock},
};
const FILE: &str = "/home/capsula-rs/profile.json";
#[derive(Clone, Serialize, Deserialize)]
pub struct Profile {
    pub devices: Vec<devices::Device>,
    pub name: String,
    pub voice: String,
    #[serde(default)]
    pub recent_context: bool,
    pub phrases: BTreeMap<String, Vec<String>>,
}
impl Default for Profile {
    fn default() -> Self {
        let phrases=[
            ("wake","железяка,маруся,моруся,морося,марися"),
            ("up","громче"),("down","тише"),
            ("pause","пауза,паузу,остановись,стоп"),
            ("play","продолжи,продолжим,продолжить,продолжай,играй"),
            ("next","следующая,следующий,следующее,следующе,следующую,дальше,пропусти,пропустить,переключи"),
            ("previous","предыдущая,предыдущий"),
            ("end","отбой"),
        ].into_iter().map(|(k,v)|(k.into(),v.split(',').map(String::from).collect())).collect();
        Self {
            name: "Железяка".into(),
            voice: "luciernaga".into(),
            recent_context: false,
            devices: Vec::new(),
            phrases,
        }
    }
}
pub fn fold(s: &str) -> String {
    s.to_lowercase().replace('ё', "е").replace(['-', '‑'], "")
}
impl Profile {
    pub fn commands(&self) -> String {
        let mut list: std::collections::BTreeSet<&str> = self
            .phrases
            .iter()
            .filter(|(key, _)| key.as_str() != "end") // handled by Live
            .flat_map(|(_, phrases)| phrases)
            .chain(self.actions().flat_map(|a| &a.phrases))
            .map(String::as_str)
            .collect();
        if self.has("wake", "железяка") {
            list.insert("железка");
        }
        list.into_iter().collect::<Vec<_>>().join("\n")
    }
    pub fn actions(&self) -> impl Iterator<Item = &devices::Action> {
        self.devices.iter().flat_map(|d| &d.actions)
    }
    fn from_disk(mut data: Value) -> Option<Self> {
        if data.get("devices").is_none() {
            let phrases = data.get_mut("phrases")?.as_object_mut()?;
            phrases.remove("light_on");
            phrases.remove("light_off");
            data["devices"] = json!([]);
        }
        serde_json::from_value::<Self>(data).ok()?.validate()
    }
    fn validate(mut self) -> Option<Self> {
        if self.name.is_empty()
            || self.name.chars().count() > 32
            || !self
                .name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-'))
            || self.name.trim() != self.name
            || self.voice.is_empty()
            || self.voice.len() > 64
            || !self
                .voice
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return None;
        }
        if !devices::validate(&self.devices)
            || self.phrases.keys().ne(Self::default().phrases.keys())
        {
            return None;
        }
        let mut seen = HashSet::new();
        let commands = self.phrases.iter_mut().map(|(k, v)| (k.as_str(), v));
        let actions = self
            .devices
            .iter_mut()
            .flat_map(|d| &mut d.actions)
            .map(|a| ("device", &mut a.phrases));
        for (k, list) in commands.chain(actions) {
            if list.len() > 24 || (matches!(k, "wake" | "end") && list.is_empty()) {
                return None;
            }
            for phrase in list {
                *phrase = fold(phrase);
                let words: Vec<_> = phrase.split_whitespace().collect();
                if !(1..=if k == "end" { 1 } else { 3 }).contains(&words.len())
                    || words.iter().any(|w| {
                        !(1..=20).contains(&w.chars().count())
                            || !w.chars().all(char::is_alphabetic)
                    })
                {
                    return None;
                }
                *phrase = words.join(" ");
                if phrase.chars().count() < 2 || !seen.insert(phrase.clone()) {
                    return None;
                }
            }
        }
        Some(self)
    }
    pub fn has(&self, k: &str, v: &str) -> bool {
        self.phrases[k].iter().any(|p| p == v)
    }
}
static ACTIVE: LazyLock<RwLock<Arc<Profile>>> = LazyLock::new(|| {
    let p = fs::read(FILE)
        .ok()
        .and_then(|v| serde_json::from_slice::<Value>(&v).ok())
        .and_then(Profile::from_disk)
        .unwrap_or_default();
    RwLock::new(Arc::new(p))
});
pub fn current() -> Arc<Profile> {
    ACTIVE.read().unwrap().clone()
}
pub fn save_devices(data: &Value) -> Result<(), &'static str> {
    let mut p = (*current()).clone();
    p.devices = serde_json::from_value(data["devices"].clone())
        .map_err(|_| "Проверьте настройки устройств")?;
    if !devices::validate(&p.devices) {
        return Err(
            "Проверьте имена устройств и действий, тип, адрес и JSON. Максимум 24 устройства и 64 действия.",
        );
    }
    save(p)
}
pub fn save_profile(data: &Value) -> Result<(), &'static str> {
    let mut data = data.clone();
    data.as_object_mut()
        .ok_or("Ошибка профиля")?
        .insert("devices".into(), json!(current().devices));
    save(serde_json::from_value(data).map_err(|_| "Ошибка профиля")?)
}
fn save(p: Profile) -> Result<(), &'static str> {
    let p=p.validate().ok_or("Проверьте имя и голос. Фразы должны быть уникальными во всех разделах, до трёх слов, до 24 вариантов. Для отбоя — одно слово.")?;
    let changed = p.name != current().name;
    store::atomic(
        Path::new(FILE),
        &serde_json::to_vec(&p).map_err(|_| "Ошибка настроек")?,
    )
    .map_err(|_| "Ошибка записи")?;
    *ACTIVE.write().unwrap() = Arc::new(p);
    if changed {
        hardware::update_alias();
    }
    Ok(())
}

#[test]
fn phrases_must_be_unambiguous() {
    let mut p = Profile::default().validate().unwrap();
    p.phrases.insert("wake".into(), vec!["Эй Колонка".into()]);
    let mut p = p.validate().unwrap();
    assert!(p.has("wake", "эй колонка"));
    p.phrases.insert("play".into(), vec!["ПАУЗА".into()]);
    assert!(p.validate().is_none());
}

#[test]
fn old_profile_keeps_settings_without_creating_devices() {
    let mut old = json!(Profile::default());
    assert_eq!(old["devices"], json!([]));
    old.as_object_mut().unwrap().remove("devices");
    old.as_object_mut().unwrap().remove("recent_context");
    old["name"] = json!("Колонка");
    old["phrases"]["light_on"] = json!(["Зажги Лампу"]);
    old["phrases"]["light_off"] = json!([]);
    let p = Profile::from_disk(old).unwrap();
    assert!(!p.recent_context);
    assert_eq!(p.name, "Колонка");
    assert!(p.devices.is_empty());
    assert!(!p.phrases.contains_key("light_on"));
}

#[test]
fn saved_devices_keep_unique_phrases() {
    let mut saved = json!(Profile::default());
    saved["recent_context"] = json!(true);
    saved["devices"] = json!([devices::test_device()]);
    let mut p = Profile::from_disk(saved.clone()).unwrap();
    assert!(p.recent_context);
    assert_eq!(json!(p.devices), saved["devices"]);
    p.devices[0].actions[0].phrases.push("Пауза".into());
    assert!(p.validate().is_none());
}

#[test]
fn hints_follow_profile_without_device_settings() {
    let mut p = Profile::default();
    assert!(p.commands().lines().any(|s| s == "железка"));
    p.phrases.insert("wake".into(), vec!["эй колонка".into()]);
    p.devices.push(devices::test_device());
    let hints = p.commands();
    for phrase in [
        "эй колонка",
        "пауза",
        p.devices[0].actions[0].phrases[0].as_str(),
    ] {
        assert!(hints.lines().any(|s| s == phrase));
    }
    assert!(!hints.contains("железка") && !hints.contains("отбой") && !hints.contains("://"));
}
