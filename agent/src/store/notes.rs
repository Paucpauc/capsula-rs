//! Short, dated notes shared by the speaker's voice sessions.
use super::*;

const LIMIT: usize = 24;

fn date(zone: &str, time: i64) -> String {
    let d = local(zone, time)
        .or_else(|| local("UTC", time))
        .unwrap_or_default()
        .0;
    format!("{:04}-{:02}-{:02}", d / 10000, d / 100 % 100, d % 100)
}

fn note_text(text: &str) -> bool {
    // Reuse the fact filters. A written calendar date can contain eight digits.
    if text.chars().count() > 128 || text.chars().any(char::is_control) {
        return false;
    }
    let mut filtered = String::new();
    for word in text.split_whitespace() {
        let parts: Vec<_> = word
            .trim_matches(['„', '“', '«', '»', '(', ')', ',', '.', '!'])
            .split(['.', '-', '/'])
            .collect();
        if let [a, b, c] = parts.as_slice()
            && [(a, b, c), (c, b, a)].iter().any(|(y, m, d)| {
                y.len() == 4
                    && m.len() <= 2
                    && d.len() <= 2
                    && y.parse::<u16>().is_ok_and(|n| (1900..=2200).contains(&n))
                    && m.parse::<u8>().is_ok_and(|n| (1..=12).contains(&n))
                    && d.parse::<u8>().is_ok_and(|n| (1..=31).contains(&n))
            })
        {
            filtered.push_str(" date");
        } else {
            filtered.push(' ');
            filtered.push_str(word);
        }
    }
    valid(filtered.trim())
}

pub(super) fn open() -> Value {
    checked(load("notes", json!({})))
}
fn checked(notes: Value) -> Value {
    if notes.as_object().is_some_and(|m| {
        m.len() <= LIMIT
            && m.iter().all(|(k, v)| {
                key(k)
                    && note_text(string(&v["text"]))
                    && v["updated"].as_str().is_some_and(|s| {
                        s.len() == 10 && s.bytes().all(|c| c.is_ascii_digit() || c == b'-')
                    })
                    && v.as_object().is_some_and(|fields| fields.len() == 2)
            })
    }) {
        notes
    } else {
        eprintln!("Notes unavailable");
        Value::Null
    }
}

impl Store {
    pub(super) fn note_context(&self, time: i64) -> Value {
        json!({"today":date(string(&self.facts["timezone"]),time),"notes":self.notes})
    }
    pub(super) fn note(
        &mut self,
        name: &str,
        a: &Value,
        time: i64,
        persist: fn(&str, &Value) -> bool,
    ) -> Value {
        let mut next = self.notes.clone();
        let Some(map) = next.as_object_mut() else {
            return err("notes_unavailable");
        };
        if name == "list_notes" {
            return self.note_context(time);
        }
        let k = string(&a["key"]);
        if !key(k) {
            return err("invalid_key");
        }
        let status = if name == "delete_note" {
            if map.remove(k).is_none() {
                return json!({"status":"not_found"});
            }
            "deleted"
        } else {
            let text = string(&a["text"]).trim();
            if !note_text(text) {
                return err("invalid_note");
            }
            if let Some((old, _)) = map
                .iter()
                .find(|(_, v)| string(&v["text"]).to_lowercase() == text.to_lowercase())
            {
                return json!({"status":"already_saved","key":old});
            }
            if map.len() >= LIMIT && !map.contains_key(k) {
                return err("notes_full");
            }
            let entry = json!({"text":text,"updated":date(string(&self.facts["timezone"]),time)});
            if map.insert(k.into(), entry).is_some() {
                "updated"
            } else {
                "saved"
            }
        };
        if !persist("notes", &next) {
            return err("notes_unavailable");
        }
        self.notes = next;
        json!({"status":status,"key":k})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TIME: i64 = 1735689600 - 3600;
    fn empty() -> Store {
        Store {
            facts: json!({"timezone":"UTC+03:00","city":"Москва"}),
            notes: json!({}),
            alarms: json!({"alarms":[],"next":1}),
            timer: None,
            last: 0,
            due: VecDeque::new(),
            ringing: None,
        }
    }
    fn commit(file: &str, data: &Value) -> bool {
        assert_eq!(file, "notes");
        let data: Value = serde_json::from_slice(&serde_json::to_vec(data).unwrap()).unwrap();
        assert_eq!(checked(data.clone()), data);
        true
    }
    #[test]
    fn plans_are_separate_and_editable() {
        let mut s = empty();
        let profile = s.facts.clone();
        let trip = json!({"key":"trip","text":"Летом планирует поездку в Стамбул"});
        let doc = json!({"key":"passport_expiry","text":"Срок действия загранпаспорта истекает в октябре 2027"});
        assert!(tools::valid("save_note", &trip));
        assert!(tools::valid("delete_note", &json!({"key":"trip"})));
        assert!(tools::valid("list_notes", &json!({})));
        assert_eq!(
            s.run_at("save_note", &trip, TIME, commit)["status"],
            "saved"
        );
        assert_eq!(
            s.run_at("save_note", &trip, TIME, commit)["status"],
            "already_saved"
        );
        assert_eq!(s.run_at("save_note", &doc, TIME, commit)["status"], "saved");
        let list = s.run_at("list_notes", &json!({}), TIME, commit);
        assert_eq!(list["notes"]["trip"]["updated"], "2025-01-01");
        assert_eq!(s.context()["_notebook"]["notes"], list["notes"]);
        let changed = json!({"key":"trip","text":"Перенёс поездку на осень"});
        assert_eq!(
            s.run_at("save_note", &changed, TIME + 86400, commit)["status"],
            "updated"
        );
        assert_eq!(s.notes["trip"]["updated"], "2025-01-02");
        assert!(!s.context().to_string().contains("Стамбул"));
        assert_eq!(
            s.run_at("delete_note", &json!({"key":"trip"}), TIME, commit)["status"],
            "deleted"
        );
        assert!(s.context()["_notebook"]["notes"]["trip"].is_null());
        assert_eq!(s.notes["passport_expiry"]["text"], doc["text"]);
        assert_eq!(s.facts, profile);
        assert!(s.timer.is_none());
    }
    #[test]
    fn limits_and_failed_writes() {
        assert!(note_text("Дата поездки 12.10.2027."));
        assert!(!note_text("пароль 12.10.2027"));
        assert!(!note_text("Номер 12 3456789"));
        assert!(!note_text("https://example.org/12.10.2027"));
        assert!(!note_text(&"я".repeat(129)));
        let mut s = empty();
        let n = json!({"key":"task","text":"Купить краску"});
        assert_eq!(
            s.run_at("save_note", &n, TIME, |_, _| false),
            err("notes_unavailable")
        );
        assert!(s.context()["_notebook"].is_null());
        for i in 0..LIMIT {
            let a = json!({"key":format!("n{i}"),"text":format!("План {i}")});
            s.run_at("save_note", &a, TIME, commit);
        }
        assert_eq!(s.run_at("save_note", &n, TIME, commit), err("notes_full"));
        assert_eq!(
            s.run_at(
                "save_note",
                &json!({"key":"n0","text":"Новый план"}),
                TIME,
                commit
            )["status"],
            "updated"
        );
        s.notes = checked(json!({"bad":"broken"}));
        assert_eq!(
            s.run_at("save_note", &n, TIME, commit),
            err("notes_unavailable")
        );
        assert_eq!(s.context()["city"], "Москва");
    }
}
