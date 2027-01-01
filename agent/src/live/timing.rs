//! A time cue can veto an immediate action, but never authorizes one.
//! Leave date arithmetic and ambiguous requests to set_alarm / set_timer.

pub(super) fn cue(text: &str) -> Option<String> {
    let lower = text.to_lowercase().replace('ё', "е");
    let words: Vec<_> = lower
        .split(|c: char| !c.is_alphanumeric() && c != ':')
        .filter(|s| !s.is_empty())
        .collect();
    for (i, &w) in words.iter().enumerate() {
        let rest = &words[i..];
        let next = rest.get(1).copied().unwrap_or("");
        let after = rest.get(2).copied().unwrap_or("");
        let count = match w {
            "через" => {
                let Some(n) = rest.iter().take(5).position(|s| {
                    matches!(
                        *s,
                        "секунду"
                            | "секунды"
                            | "секунд"
                            | "сек"
                            | "минуту"
                            | "минуты"
                            | "минут"
                            | "мин"
                            | "час"
                            | "часа"
                            | "часов"
                            | "полчаса"
                            | "день"
                            | "дня"
                            | "дней"
                            | "неделю"
                    )
                }) else {
                    continue;
                };
                n + 1
            }
            "в" | "на" | "к" => {
                let clock = next.split_once(':').is_some_and(|(h, m)| {
                    h.parse::<u8>().is_ok_and(|n| n < 24) && m.parse::<u8>().is_ok_and(|n| n < 60)
                });
                let hour = next.parse::<u8>().is_ok_and(|n| n < 24)
                    || matches!(
                        next,
                        "час"
                            | "один"
                            | "два"
                            | "три"
                            | "четыре"
                            | "пять"
                            | "шесть"
                            | "семь"
                            | "восемь"
                            | "девять"
                            | "десять"
                            | "одиннадцать"
                            | "двенадцать"
                    );
                if (hour || clock)
                    && matches!(
                        after,
                        "утра" | "дня" | "вечера" | "ночи" | "час" | "часа" | "часов"
                    )
                {
                    3
                } else if clock
                    || matches!(next, "полночь" | "полдень")
                    || (w == "в"
                        && hour
                        && !matches!(after, "раз" | "раза" | "разов" | "процента" | "процентов"))
                {
                    2
                } else {
                    continue;
                }
            }
            "ежедневно" | "завтра" | "послезавтра" => 1,
            "каждый" if next == "день" => 2,
            "по" if matches!(next, "будням" | "выходным") => 2,
            _ => continue,
        };
        return Some(rest[..count].join(" "));
    }
    None
}

#[test]
fn time_is_distinct_from_volume_and_routing() {
    for text in [
        "В час ночи сделай громкость 20",
        "Громкость 20 в 01:00.",
        "в 1 ночи",
        "через пять минут",
        "в 9 утра включи свет",
        "по будням",
    ] {
        assert!(cue(text).is_some(), "{text}");
    }
    for text in [
        "Громкость 20",
        "сделай громкость на 20",
        "увеличь в два раза",
        "музыку через блютус",
        "включи в комнате свет",
        "громкость на 5 процентов",
    ] {
        assert_eq!(cue(text), None, "{text}");
    }
}
