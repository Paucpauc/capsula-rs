//! Convert the beam's SentencePiece tokens to the existing word protocol.
use crate::detect::{BLOCK_MS, SPEECH, Voice, Word, millis};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct ResultText {
    tokens: Vec<String>,
    timestamps: Vec<f64>,
    ys_probs: Vec<f32>,
}

impl ResultText {
    pub fn words(self, base: u64, voice: &Voice) -> Result<Vec<Word>, ()> {
        if self.tokens.len() != self.timestamps.len() || self.tokens.len() != self.ys_probs.len() {
            return Err(());
        }
        let mut words: Vec<Word> = vec![];
        let mut count = 0;
        let mut sum = 0.;
        let mut boundary = true;
        for ((token, t), logp) in self
            .tokens
            .into_iter()
            .zip(self.timestamps)
            .zip(self.ys_probs)
        {
            let piece = token.trim_start_matches([' ', '▁']);
            boundary |= piece.len() != token.len();
            if piece.is_empty() {
                continue;
            }
            let time = (base + millis(t)) as f64 / 1000.;
            if boundary {
                words.push(Word {
                    text: String::new(),
                    start: time,
                    end: None,
                    score: None,
                });
                sum = 0.;
                count = 0;
                boundary = false;
            }
            let w = words.last_mut().ok_or(())?;
            w.text.push_str(piece);
            w.end = Some(time);
            sum += logp;
            count += 1;
            w.score = Some((sum / count as f32).exp());
        }

        // A token can be stamped at the start of a 640 ms encoder chunk.
        // Align to voiced blocks, without borrowing speech beyond the next word.
        let Some(latest) = voice.blocks.back() else {
            return Err(());
        };
        words.retain(|w| millis(w.end.unwrap()) + 4500 >= latest.end);
        for i in 0..words.len() {
            let next = words
                .get(i + 1)
                .map(|w| millis(w.start))
                .unwrap_or(latest.end);
            let w = &mut words[i];
            let stamp = millis(w.start);
            let last = millis(w.end.unwrap());
            let mut blocks = voice.blocks.iter().filter(|b| {
                b.end > stamp
                    && b.end <= next
                    && b.end <= last.max(stamp + 640) + 320
                    && b.p > SPEECH
            });
            if let Some(first) = blocks.next() {
                let start = first.end.saturating_sub(BLOCK_MS).max(stamp);
                let limit = last.max(start) + 320;
                let end = blocks
                    .take_while(|b| b.end <= limit)
                    .last()
                    .unwrap_or(first)
                    .end;
                w.start = start as f64 / 1000.;
                w.end = Some(end as f64 / 1000.);
            } else {
                w.end = Some(last.min(next) as f64 / 1000.);
            }
        }
        Ok(words)
    }
}
