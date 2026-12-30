// PulseAudio uses a cubic amplitude scale with 65536 at unity gain.
pub fn music_volume(ini: &str) -> u32 {
    let db = ini
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[audio]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| key.trim() == "music_trim_db")
        .and_then(|(_, value)| value.trim().parse::<i32>().ok())
        .filter(|n| (-24..=0).contains(n))
        .unwrap_or(-6);
    (65536.0 * 10_f64.powf(f64::from(db) / 60.0)).round() as u32
}

#[test]
fn music_trim() {
    assert_eq!(music_volume(""), 52057);
    assert_eq!(
        music_volume("[audio]\nlast_volume=35\nmusic_trim_db = 0"),
        65536
    );
    assert_eq!(music_volume("[audio]\nmusic_trim_db=-12"), 41350);
    assert_eq!(music_volume("[audio]\nmusic_trim_db=9"), 52057);
    assert_eq!(music_volume("[audio]\n[other]\nmusic_trim_db=0"), 52057);
}
