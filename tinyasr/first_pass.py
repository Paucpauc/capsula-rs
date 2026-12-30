"""Apply only to a disposable TinyASR source copy for streaming."""
from pathlib import Path
import sys

path = Path(sys.argv[1]) / 'src/session.rs'
text = path.read_text()
start = text.index('        self.aud.extend_from_slice(&f);')
end = text.index('        self.display();', start)
text = text[:start] + '''        self.pos += FR;
        let mut tokens = self.stream.accept(&f);
        // Detect short bursts even when the streaming decoder stays blank.
        self.aud.extend_from_slice(&f);
        if self.aud.len() > 3 * SR as usize {
            self.aud.drain(..SR as usize);
        }
        self.vbuf.extend_from_slice(&f);
        let mut prob = 0.0_f32;
        while self.vbuf.len() >= CHUNK {
            prob = prob.max(self.m.vad.chunk(&mut self.vst, &self.vbuf[..CHUNK]));
            self.vbuf.drain(..CHUNK);
        }
        // Silero on 32 ms blocks, counted here in 40 ms ASR frames.
        if prob > 0.15 {
            if !self.spoke {
                self.turn0 = self.pos - FR;
                self.spoke = true;
                self.heard = 0;
            }
            self.heard += 1;
            self.quiet = 0;
        } else if self.spoke {
            self.quiet += 1;
            // Try once at 480 ms of quiet. Keep 320 ms of leading context
            // and append synthetic silence to complete the final word.
            if self.quiet == 12 {
                self.spoke = false;
                let start = (self.turn0 - 8 * FR).max(0);
                let missed = self.stoks.last().is_none_or(|t| t.frame as i64 * FR < start)
                    && tokens.is_empty();
                if missed && self.heard >= 3 && self.pos - start <= 2 * SR {
                    let offset = self.aud.len() - (self.pos - start) as usize;
                    let mut x = self.aud[offset..].to_vec();
                    x.resize(x.len() + 8 * FR as usize, 0.);
                    tokens = self.m.asr.full(&x, self.lang, 1, true, None);
                    // Preserve absolute timestamps for the rolling transcript.
                    for tok in &mut tokens {
                        tok.frame += (start / FR) as u32;
                    }
                    tokens.retain(|t| t.frame as i64 * FR < self.pos);
                }
            }
        }
        if tokens.is_empty() { return; }
        let cutoff = self.pos - 31 * SR;
        self.stoks.retain(|t| t.frame as i64 * FR >= cutoff);
        self.stoks.extend(tokens);
        self.last_shown.clear();
''' + text[end:]
start = text.index('        if !self.skip_stream {', text.index('    fn finish_here('))
end = text.index('        self.display();', start)
text = text[:start] + '''        self.stoks.extend(self.stream.finish());
''' + text[end:]
path.write_text(text)

# Short isolated words after silence often lose to the blank symbol.
# Adjust only the two greedy paths in the streaming build.
path = Path(sys.argv[1]) / 'src/model.rs'
text = path.read_text()
line = 'let logit = out.apply(&h, 1);'
if text.count(line) != 2:
    raise ValueError('Unexpected TinyASR greedy decoder version')
text = text.replace(line, '''let mut logit = out.apply(&h, 1);
                if ids.first() == Some(&0) { logit[0] -= 0.7; }''')
path.write_text(text)
