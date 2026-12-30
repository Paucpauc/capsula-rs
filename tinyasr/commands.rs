// Included in TinyASR's model.rs by first_pass.py. A worker serves one
// command profile. Match the actual emitted pieces, including alternative
// segmentations of the same word and the separate initial ▁ token.
fn command_list() -> BTreeSet<String> {
    std::env::var("CAPSULA_COMMANDS")
        .unwrap_or_default()
        .lines()
        .filter(|s| !s.is_empty())
        .map(|s| format!("▁{}", s.replace(' ', "▁")))
        .collect()
}

impl Model {
    fn command_choice(
        &self,
        dec: &mut Decoding,
        frame: u32,
        ids: &[u32],
        logits: &[f32],
        best: usize,
    ) -> usize {
        // Never turn a blank into speech or remove a neighbouring word.
        if self.commands.is_empty() || ids[best] == 0 || ids[best] == crate::text::EOU_TOKEN {
            return best;
        }
        if frame.saturating_sub(dec.hint_frame) > 37 {
            dec.prefix.clear();
        }
        dec.hint_frame = frame;
        let starts_word = self.pieces[ids[best] as usize].starts_with('▁');
        let mut chosen = best;
        let mut score = logits[best];
        let mut next = String::new();
        const COMPLETE: f32 = 2.5;
        for (i, &logit) in logits.iter().enumerate() {
            if logit + COMPLETE < score || ids[i] == 0 || ids[i] == crate::text::EOU_TOKEN {
                continue;
            }
            let piece = &self.pieces[ids[i] as usize];
            if piece.starts_with('▁') != starts_word {
                continue;
            }
            let mut candidate = dec.prefix.clone();
            candidate.push_str(&piece.to_lowercase().replace('ё', "е"));
            // A new word may begin a new command, even after a shared prefix.
            for (offset, _) in candidate.match_indices('▁') {
                let suffix = &candidate[offset..];
                let Some(phrase) = self.commands.range(suffix.to_owned()..).next() else {
                    continue;
                };
                if !phrase.starts_with(suffix) {
                    continue;
                }
                let bonus = if phrase == suffix {
                    COMPLETE
                } else if suffix == "▁" {
                    0.
                } else {
                    0.8
                };
                if logit + bonus > score || (i == best && chosen == best) {
                    chosen = i;
                    score = logit + bonus;
                    next = suffix.to_owned();
                }
                break;
            }
        }
        dec.prefix = next;
        chosen
    }
}
