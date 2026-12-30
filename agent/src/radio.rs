//! Only configured M3U catalogs supply stream URLs. GPT sees station names.
use super::*;
use std::sync::{Arc, Mutex};
const LAST: &str = "/home/radio_state.json";
const FAVORITES: &str = "/home/radio_favorites.json";
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Station {
    pub name: String,
    pub url: String,
    #[serde(default)]
    group: String,
}
pub fn valid_url(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && url.len() <= 1019
        && !url.contains(|c: char| c.is_whitespace() || c.is_control())
}
fn label(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect()
}
fn parse(text: &str, out: &mut Vec<Station>) {
    let mut info = None;
    for line in text.lines().map(str::trim) {
        if out.len() >= 6000 {
            break;
        }
        if let Some(meta) = line.trim_start_matches('\u{feff}').strip_prefix("#EXTINF:") {
            info = meta.split_once(',').map(|(tags, title)| {
                let group = tags
                    .split_once("group-title=\"")
                    .and_then(|(_, v)| v.split_once('"'))
                    .map_or("", |v| v.0);
                (label(title), label(group))
            });
        } else if !line.is_empty()
            && !line.starts_with('#')
            && let Some((name, group)) = info.take()
            && valid_url(line)
            && !name.is_empty()
            && !name.contains("://")
        {
            out.push(Station {
                name,
                group,
                url: line.into(),
            });
        }
    }
}
type Catalog = Arc<Vec<Station>>;
static CACHE: Mutex<Option<(Instant, Catalog)>> = Mutex::new(None);
pub fn source_path() -> Option<std::path::PathBuf> {
    let ini = fs::read_to_string(SETTINGS).ok()?;
    let file = option(&ini, "radio", "file").unwrap_or("radio.txt");
    Some(Path::new("/home").join(file))
}
pub fn save_sources(path: &Path, text: &str) -> io::Result<()> {
    let mut cache = CACHE.lock().map_err(|_| io::Error::other("radio cache"))?;
    store::atomic(path, text.as_bytes())?;
    *cache = None;
    Ok(())
}
fn catalog() -> Option<Catalog> {
    let mut cache = CACHE.lock().ok()?;
    if let Some((at, items)) = &*cache
        && at.elapsed() < secs(900)
    {
        return Some(items.clone());
    }
    let sources = fs::read_to_string(source_path()?).ok()?;
    let client: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(secs(6)))
        .proxy(None)
        .build()
        .into();
    let mut items = vec![];
    for line in sources.lines().map(str::trim) {
        if let Some((name, url)) = line.split_once(" | ")
            && valid_url(url.trim())
            && !name.starts_with('#')
            && !name.contains("://")
        {
            items.push(Station {
                name: label(name),
                url: url.trim().into(),
                group: String::new(),
            });
        }
    }
    let start = Instant::now();
    for url in sources
        .lines()
        .map(str::trim)
        .filter(|s| valid_url(s))
        .take(12)
    {
        if start.elapsed() > secs(15) || items.len() >= 6000 {
            break;
        }
        if let Ok(mut response) = client.get(url).call()
            && let Ok(body) = response
                .body_mut()
                .with_config()
                .limit(1024 * 1024)
                .read_to_string()
        {
            parse(&body, &mut items);
        }
    }
    let mut seen = std::collections::HashSet::new();
    items.retain(|s| seen.insert(s.url.clone()));
    if items.is_empty() {
        return cache.as_ref().map(|(_, v)| v.clone());
    }
    let result = Arc::new(items);
    *cache = Some((Instant::now(), result.clone()));
    Some(result)
}
fn normalize(text: &str) -> String {
    text.to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|w| match w {
            "радио" => "radio",
            "фм" => "fm",
            "рекорд" => "record",
            "сектор" => "sector",
            "джаз" | "джазовое" | "джазовая" => "jazz",
            "рок" => "rock",
            "классика" => "classical",
            "поп" => "pop",
            "блюз" => "blues",
            "хаус" => "house",
            "техно" => "techno",
            "транс" => "trance",
            _ => w,
        })
        .collect::<Vec<_>>()
        .join(" ")
}
fn matches<'a>(stations: &'a [Station], q: &str) -> Vec<&'a Station> {
    if q.trim().is_empty() {
        return stations.iter().collect();
    }
    let query = normalize(q);
    let words: Vec<_> = query
        .split_whitespace()
        .filter(|v| *v != "radio" && *v != "fm")
        .collect();
    let mut hits = vec![];
    for s in stations {
        let name = normalize(&s.name);
        let score = if !query.is_empty() && query == name {
            0
        } else if words.is_empty() {
            continue;
        } else if name
            .split_whitespace()
            .filter(|v| *v != "radio" && *v != "fm")
            .eq(words.iter().copied())
        {
            1
        } else if name.contains(&query) {
            2
        } else if words.iter().all(|w| name.contains(w)) {
            3
        } else if words.iter().all(|w| normalize(&s.group).contains(w)) {
            4
        } else {
            continue;
        };
        hits.push((score, s));
    }
    hits.sort_by_key(|v| v.0);
    hits.into_iter().map(|v| v.1).collect()
}
pub fn last() -> Option<Station> {
    let s: Station = serde_json::from_slice(&fs::read(LAST).ok()?).ok()?;
    (valid_url(&s.url) && !s.name.is_empty()).then_some(s)
}
pub fn remember(s: &Station) {
    if store::atomic(
        Path::new(LAST),
        json!({"name":s.name,"url":s.url,"version":1})
            .to_string()
            .as_bytes(),
    )
    .is_err()
    {
        eprintln!("Radio state unavailable");
    }
}
fn select(stations: &[Station], q: &str, previous: &str, back: bool) -> Option<Station> {
    if q.is_empty()
        && let Some(i) = stations.iter().position(|s| s.url == previous)
    {
        let n = stations.len();
        return (n > 1).then(|| stations[if back { (i + n - 1) % n } else { (i + 1) % n }].clone());
    }
    matches(stations, q).first().map(|s| (*s).clone())
}
pub fn resolve(query: &str, previous: &str, back: bool) -> Option<Station> {
    if query.is_empty()
        && previous.is_empty()
        && let Some(s) = last()
    {
        return Some(s);
    }
    select(&catalog()?, query, previous, back)
}
fn favorites() -> Option<Vec<Station>> {
    match fs::read(FAVORITES) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(vec![]),
        Ok(bytes) if bytes.len() <= 131072 => serde_json::from_slice::<Vec<Station>>(&bytes)
            .ok()
            .filter(|v| v.len() <= 32 && v.iter().all(|s| valid_url(&s.url))),
        _ => None,
    }
}
fn page(stations: &[Station], q: &str, offset: usize) -> Value {
    let hits = matches(stations, q);
    let names: Vec<_> = hits.iter().skip(offset).take(10).map(|s| &s.name).collect();
    json!({"total":hits.len(),"stations":names,"offset":offset})
}
static EDIT: Mutex<()> = Mutex::new(());
pub fn tool(name: &str, args: &Value, current: Option<&Station>) -> Value {
    let Ok(ini) = fs::read_to_string(SETTINGS) else {
        return err("radio_unavailable");
    };
    if option(&ini, "radio", "enabled") != Some("true") {
        return err("radio_disabled");
    }
    let q = string(&args["query"]).trim();
    if q.len() > 480 || q.contains("://") || q.chars().any(char::is_control) {
        return err("invalid_station");
    }
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    match name {
        "search_radio" | "list_radio" => {
            if args["favorites"] == true {
                return favorites()
                    .map_or_else(|| err("favorites_unavailable"), |v| page(&v, q, offset));
            }
            catalog().map_or_else(|| err("catalog_unavailable"), |v| page(&v, q, offset))
        }
        "play_radio" => {
            let selected = if args["favorites"] == true {
                favorites().and_then(|v| select(&v, q, "", false))
            } else {
                resolve(q, "", false)
            };
            // The main loop starts playback only if the request is still active.
            selected.map_or_else(|| err("station_not_found"), |s| json!({"station":s}))
        }
        "favorite_radio" => {
            let Ok(_guard) = EDIT.lock() else {
                return err("favorites_unavailable");
            };
            let Some(mut list) = favorites() else {
                return err("favorites_unavailable");
            };
            let add = args["add"] == true;
            let station = if q.is_empty() {
                current.cloned()
            } else if add {
                resolve(q, "", false)
            } else {
                select(&list, q, "", false)
            };
            let Some(s) = station else {
                return err("station_not_found");
            };
            let pos = list.iter().position(|v| v.url == s.url);
            match (add, pos) {
                (true, None) if list.len() >= 32 => return err("favorites_full"),
                (true, None) => list.push(s.clone()),
                (false, Some(i)) => {
                    list.remove(i);
                }
                (false, None) => return err("not_favorite"),
                (true, Some(_)) => return json!({"name":s.name,"favorite":true}),
            }
            if store::atomic(Path::new(FAVORITES), json!(list).to_string().as_bytes()).is_err() {
                return err("favorites_unavailable");
            }
            json!({"name":s.name,"favorite":add})
        }
        _ => err("invalid_arguments"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Vec<Station> {
        let mut stations = vec![];
        parse(
            "#EXTM3U\n#EXTINF:-1,Radio Record 90\nhttps://a\n#EXTINF:-1,Радио Рекорд\nhttps://b\n#EXTINF:-1 group-title=\"Jazz\",Instrumental\nhttps://c\n#EXTINF:-1,invalid\nfile:///bad",
            &mut stations,
        );
        stations
    }
    #[test]
    fn search_and_switch() {
        let stations = sample();
        assert_eq!(stations.len(), 3);
        assert_eq!(
            select(&stations, "рекорд", "", false).unwrap().url,
            "https://b"
        );
        assert_eq!(
            select(&stations, "", "https://b", false).unwrap().url,
            "https://c"
        );
        assert_eq!(
            select(&stations, "", "https://a", true).unwrap().url,
            "https://c"
        );
        assert_eq!(
            page(&stations, "джаз", 0)["stations"],
            json!(["Instrumental"])
        );
        assert_eq!(
            page(&stations, "Record", 1)["stations"],
            json!(["Radio Record 90"])
        );
        assert!(!page(&stations, "", 0).to_string().contains("https://"));
        assert!(select(&stations, "unknown", "", false).is_none());
    }
    #[test]
    fn radio_tools() {
        assert!(tools::valid(
            "play_radio",
            &json!({"query":"Рекорд","favorites":false})
        ));
        assert!(tools::valid(
            "list_radio",
            &json!({"offset":0,"favorites":true})
        ));
        assert!(tools::valid(
            "search_radio",
            &json!({"offset":0,"query":"джаз"})
        ));
        assert!(tools::valid(
            "favorite_radio",
            &json!({"query":"","add":true})
        ));
        assert!(!tools::valid(
            "play_radio",
            &json!({"url":"https://example.org"})
        ));
        assert_eq!(
            tools::scheduled_call(&json!({"action":"radio","value":"Jazz"})).unwrap()["name"],
            "play_radio"
        );
    }
}
