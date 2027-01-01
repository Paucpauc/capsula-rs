//! One aggregate per local calendar day. Never store utterances or API IDs.
use super::*;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Mutex};

const FILE: &str = "/home/capsula-rs/live-costs.json";
const DAYS: i64 = 90;
type History = BTreeMap<i64, Day>;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Day {
    pub sessions: u64,
    pub partial: u64,
    pub seconds: f64,
    pub voice: f64,
    pub tokens: f64,
    pub search: f64,
}

fn today() -> (i64, String) {
    let time = now();
    let facts = load("facts", Value::Null);
    let zone = string(&facts["timezone"]);
    let (shift, zone) = offset(zone, time).map_or((0, "UTC"), |s| (s, zone));
    ((time + shift).div_euclid(86400), zone.to_owned())
}

fn read(path: &Path, day: i64) -> io::Result<History> {
    let mut data: History = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => History::new(),
        Err(e) => return Err(e),
    };
    data.retain(|k, _| *k > day - DAYS);
    Ok(data)
}

fn append(path: &Path, day: i64, cost: Day) -> io::Result<()> {
    // One session may still be draining when the next one closes.
    static WRITER: Mutex<()> = Mutex::new(());
    let _guard = WRITER
        .lock()
        .map_err(|_| io::Error::other("cost history lock"))?;
    let mut data = read(path, day)?;
    let row = data.entry(day).or_default();
    row.sessions += cost.sessions;
    row.partial += cost.partial;
    row.seconds += cost.seconds;
    row.voice += cost.voice;
    row.tokens += cost.tokens;
    row.search += cost.search;
    atomic(path, &serde_json::to_vec(&data)?)
}

pub(crate) fn record(cost: Day) {
    if let Err(e) = append(Path::new(FILE), today().0, cost) {
        eprintln!("Live cost save failed {e}");
    }
}

pub(crate) fn report() -> Result<Value, &'static str> {
    let (day, zone) = today();
    let days = read(Path::new(FILE), day).map_err(|_| "Не удалось прочитать историю расходов")?;
    Ok(json!({"today":day, "zone":zone, "days":days}))
}

#[test]
fn daily_costs_survive_reload_and_expire() {
    let path = std::env::temp_dir().join(format!("capsula-costs-{}.json", std::process::id()));
    let row = || Day {
        sessions: 1,
        seconds: 12.,
        voice: 0.01,
        tokens: 0.002,
        ..Day::default()
    };
    append(&path, 100, row()).unwrap();
    append(
        &path,
        100,
        Day {
            partial: 1,
            search: 0.01,
            ..row()
        },
    )
    .unwrap();
    append(&path, 189, row()).unwrap();
    let data = read(&path, 189).unwrap();
    assert_eq!(data.len(), 2);
    let d = &data[&100];
    assert_eq!((d.sessions, d.partial, d.seconds), (2, 1, 24.));
    assert_eq!((d.voice, d.tokens, d.search), (0.02, 0.004, 0.01));
    assert_eq!(read(&path, 190).unwrap().len(), 1);
    fs::write(&path, b"broken").unwrap();
    assert!(append(&path, 190, row()).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"broken");
    fs::remove_file(path).unwrap();
}
