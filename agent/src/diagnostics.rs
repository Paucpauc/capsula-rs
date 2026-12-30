//! TinyASR sends overlapping partial transcripts. Log only revisions, and
//! consult the device flag for each update so disabling it takes effect live.
use crate::detect::Word;
use std::{path::Path, time::Instant};

const FLAG: &str = "/home/tinyasr/log_text";

fn revision(old: &[Word], new: &[Word]) -> Option<(&'static str, u64, String)> {
    let start = new.first()?.start;
    let old = &old[old.partition_point(|w| w.start < start)..];
    let same = old
        .iter()
        .zip(new)
        .take_while(|(a, b)| a.start == b.start && a.text == b.text)
        .count();
    let time = new.get(same).or_else(|| old.get(same))?.start;
    let kind = if same < old.len() { "replace" } else { "heard" };
    let text = new[same..]
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let clean = if text.is_empty() {
        "[removed]".into()
    } else {
        text.replace(char::is_control, " ")
    };
    Some((kind, (time * 1000.) as u64, clean))
}
pub fn transcript(old: &[Word], new: &[Word]) {
    if !Path::new(FLAG).is_file() {
        return;
    }
    if let Some((kind, at, text)) = revision(old, new) {
        // SAFETY: localtime_r fills a private tm for the current time.
        let time = unsafe {
            let now = libc::time(std::ptr::null_mut());
            let mut t = std::mem::zeroed();
            if libc::localtime_r(&now, &mut t).is_null() {
                return;
            }
            t
        };
        println!(
            "TinyASR {:02}:{:02}:{:02} {kind} from_ms {at} {text}",
            time.tm_hour, time.tm_min, time.tm_sec
        );
    }
}
#[derive(Default)]
pub struct Rate {
    previous: Option<(Instant, u64)>,
    queued: bool,
}
impl Rate {
    pub fn observe(&mut self, sent: u64, pending: usize) {
        let now = Instant::now();
        let (start, first) = *self.previous.get_or_insert_with(|| {
            println!(
                "TinyASR streaming source=speex log_text={}",
                Path::new(FLAG).is_file()
            );
            (now, sent)
        });
        if self.queued != (pending > 0) {
            self.queued = pending > 0;
            println!(
                "TinyASR PCM {} bytes={pending}",
                if self.queued { "queued" } else { "drained" }
            );
        }
        let wall = now.duration_since(start).as_millis() as i64;
        if wall >= 10000 {
            let audio = (sent - first) as i64 / 16;
            println!(
                "TinyASR rate wall_ms {wall} sent_ms {audio} delta_ms {} queued_bytes {pending}",
                wall - audio
            );
            self.previous = Some((now, sent))
        }
    }
}
#[test]
fn sliding_tail() {
    let w = |start, text: &str| Word {
        start,
        text: text.into(),
        end: None,
    };
    let old = [w(0., "один"), w(1., "два")];
    assert_eq!(revision(&old, &old[1..]), None);
    assert_eq!(
        revision(&old, &[w(1., "два"), w(2., "три")]),
        Some(("heard", 2000, "три".into()))
    );
    assert_eq!(
        revision(&old, &[w(0., "один")]),
        Some(("replace", 1000, "[removed]".into()))
    );
    assert_eq!(
        revision(&old, &[w(1., "два\nтри")]),
        Some(("replace", 1000, "два три".into()))
    );
}
