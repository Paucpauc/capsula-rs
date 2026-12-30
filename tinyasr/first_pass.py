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
            let p = self.m.vad.chunk(&mut self.vst, &self.vbuf[..CHUNK]);
            prob = prob.max(p);
            // Mean square and clipping of the normalized input the ASR actually sees.
            let block = &self.vbuf[..CHUNK];
            let power = (block.iter().map(|x| x*x).sum::<f32>() / CHUNK as f32 * 1e9).round() as u64;
            let clipped = block.iter().filter(|x| x.abs() >= 1.).count() as u64;
            self.vbuf.drain(..CHUNK);
            let end_ms = (self.pos as u64 - self.vbuf.len() as u64) / 16;
            self.ev.push(Event::Vad { end_ms, p, power, clipped });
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
        let cutoff = self.pos - 5 * SR;
        self.stoks.retain(|t| t.frame as i64 * FR >= cutoff);
        if tokens.is_empty() { return; }
        self.stoks.extend(tokens);
        self.display();
        self.last_shown.clear();
''' + text[end + len('        self.display();'):]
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

# Report each Silero block before any partial transcript from the same frame.
path = path.with_name('lib.rs')
text = path.read_text()
marker = 'pub enum Event {'
path.write_text(text.replace(marker, marker + '''
    /// Speech probability and end of this 32 ms block in the session.
    Vad { end_ms: u64, p: f32, power: u64, clipped: u64 },''', 1))

path = path.with_name('ffi.rs')
text = path.read_text()
marker = '            Event::Eou { at, p } => {'
path.write_text(text.replace(marker, r'''            Event::Vad { end_ms, p, power, clipped } => {
                o.push_str(r#"{"type":"vad","end_ms":"#);
                push_u64(&mut o, *end_ms);
                o.push_str(r#","p":"#);
                push_fixed(&mut o, *p, 3);
                o.push_str(r#","power_nano":"#);
                push_u64(&mut o, *power);
                o.push_str(r#","clipped":"#);
                push_u64(&mut o, *clipped);
                o.push('}');
            }
''' + marker, 1))

# Accumulate lexical token log probabilities during word assembly. The
# existing lp field belongs to the last token, often just punctuation.
def patch(filename, edits):
    path = Path(sys.argv[1]) / 'src' / filename
    text = path.read_text()
    for old, new in edits:
        if old not in text:
            raise ValueError(f'Unexpected {filename}: missing {old}')
        text = text.replace(old, new)
    path.write_text(text)

patch('text.rs', [
    ('pub lp: f32,', 'pub lp: f32, pub score_sum: f32, pub score_n: u32,'),
    ('last.tw = t;', 'last.tw = t; last.score_sum += k.logp; last.score_n += 1;'),
    ('lp: k.logp, ts:', '''lp: k.logp,
                score_sum: if p.chars().any(char::is_alphanumeric) { k.logp } else { 0. },
                score_n: p.chars().any(char::is_alphanumeric) as u32, ts:'''),
    ('lp: w.lp, ts:', 'lp: w.lp, score_sum: w.score_sum, score_n: w.score_n, ts:'),
])
# Russian uses whole-word units, so each tail word maps to one W.
patch('lib.rs', [('Partial { open: Vec<Word>, tail: Vec<Word> }',
                  'Partial { open: Vec<Word>, tail: Vec<Word>, scores: Vec<Option<f32>> }')])
patch('session.rs', [('self.ev.push(Event::Partial { open, tail });', '''
            let scores = tw.iter().map(|w| (w.score_n > 0).then(||
                (w.score_sum / w.score_n as f32).exp())).collect();
            self.ev.push(Event::Partial { open, tail, scores });''')])
patch('ffi.rs', [('Event::Partial { open, tail }', 'Event::Partial { open, tail, scores }'),
                 ('words(tail, &mut o);', '''words(tail, &mut o);
                o.push_str(r#","scores":["#);
                for (i, score) in scores.iter().enumerate() {
                    if i > 0 { o.push(','); }
                    if let Some(p) = score { push_fixed(&mut o, *p, 3); }
                    else { o.push_str("null"); }
                }
                o.push(']');''')])

# Bias both greedy paths (streaming and short-word retry). The bonus affects
# selection only: report probabilities from the original logits to the agent.
patch('model.rs', [
    ('pub struct Model {', 'pub struct Model {\n    commands: BTreeSet<String>,'),
    ('Ok(Model {', 'Ok(Model {\n            commands: command_list(),'),
    ('pub struct Decoding {', 'pub struct Decoding {\n    prefix: String, hint_frame: u32,'),
    ('Decoding { ctx, out,', 'Decoding { prefix: String::new(), hint_frame: 0, ctx, out,'),
    ('let id = ids[best];', '''let selected = self.command_choice(dec, frame0 + i as u32, ids, &logit, best);
                let id = ids[selected];'''),
    ('logp: m - lse', 'logp: logit[selected] - lse'),
    ('        dec.ctx.push(id);\n        if let Some(l)', '''        dec.ctx.push(id);
        if dec.ctx.len() > self.context { dec.ctx.remove(0); }
        if let Some(l)'''),
])
with (Path(sys.argv[1]) / 'src/model.rs').open('a') as model:
    model.write('\n' + Path(__file__).with_name('commands.rs').read_text())
