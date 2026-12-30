//! Bounded title extraction. Never keep an album cover in the PCM queue.
fn syncsafe(b: &[u8]) -> Option<usize> {
    b.iter()
        .try_fold(0usize, |v, &x| (x < 128).then_some((v << 7) | x as usize))
}
pub fn size(b: &[u8]) -> Option<usize> {
    Some(10 + syncsafe(b.get(6..10)?)? + if b[5] & 16 != 0 { 10 } else { 0 })
}
fn text(data: &[u8]) -> String {
    let Some((&encoding, bytes)) = data.split_first() else {
        return String::new();
    };
    let decoded = match encoding {
        0 => bytes.iter().map(|b| *b as char).collect::<String>(),
        1 | 2 => {
            let le = bytes.starts_with(&[255, 254]);
            let units = bytes.chunks_exact(2).map(|b| {
                if le {
                    u16::from_le_bytes([b[0], b[1]])
                } else {
                    u16::from_be_bytes([b[0], b[1]])
                }
            });
            char::decode_utf16(units).filter_map(|v| v.ok()).collect()
        }
        _ => String::from_utf8_lossy(bytes).into_owned(),
    };
    decoded.trim_matches(['\0', '\u{feff}', ' ']).to_owned()
}
fn combine(artist: String, title: String) -> Option<String> {
    match (artist.is_empty(), title.is_empty()) {
        (true, true) => None,
        (false, false) => Some(format!("{artist} - {title}")),
        (false, true) => Some(artist),
        _ => Some(title),
    }
}
pub fn id3(b: &[u8]) -> Option<String> {
    let version = *b.get(3)?;
    let mut frames = b.get(10..)?;
    let (mut artist, mut title) = (String::new(), String::new());
    for _ in 0..128 {
        if frames.len() < 10 || frames[0] == 0 {
            break;
        }
        let (kind, len, header) = match version {
            2 => (
                &frames[..3],
                u32::from_be_bytes([0, frames[3], frames[4], frames[5]]) as usize,
                6,
            ),
            3 => (
                &frames[..4],
                u32::from_be_bytes(frames[4..8].try_into().ok()?) as usize,
                10,
            ),
            4 => (&frames[..4], syncsafe(&frames[4..8])?, 10),
            _ => break,
        };
        let Some(content) = frames.get(header..header + len) else {
            break;
        };
        if len < 4096 {
            match kind {
                b"TIT2" | b"TT2" => title = text(content),
                b"TPE1" | b"TP1" => artist = text(content),
                _ => {}
            }
        }
        frames = &frames[header + len..];
    }
    combine(artist, title)
}

pub fn comments(data: &[u8]) -> Option<String> {
    let mut title = String::new();
    let mut artist = String::new();
    for (i, window) in data.windows(6).enumerate() {
        if i < 4
            || !(window.eq_ignore_ascii_case(b"title=") || window.eq_ignore_ascii_case(b"artist"))
        {
            continue;
        }
        let n = u32::from_le_bytes(data[i - 4..i].try_into().ok()?) as usize;
        if n > 4096 {
            continue;
        }
        if let Some(raw) = data.get(i..i + n)
            && let Ok(value) = std::str::from_utf8(raw)
            && let Some((field, v)) = value.split_once('=')
        {
            if field.eq_ignore_ascii_case("title") {
                title = v.into();
            }
            if field.eq_ignore_ascii_case("artist") {
                artist = v.into();
            }
        }
    }
    combine(artist, title)
}
