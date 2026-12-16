//! Live speech to text in plain Rust: Earlybird-29M (MIT, made from Moonshine by Useful Sensors). It gives the words while
//! they are spoken and guesses the next ones. This does the same as its earlybird.py: every 80 ms only the new sound is
//! worked out, and the text is checked again from the first word that changed.
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;

const STEP: usize = 1280;
const FRAME: usize = 80;
/// width, heads and width of a head
const D: usize = 320;
const H: usize = 8;
const HD: usize = 40;
const LAYERS: usize = 6;
/// how many frames each encoder layer looks ahead; all look 16 back
const AHEAD: [usize; LAYERS] = [3, 3, 0, 0, 3, 3];
const BACK: usize = 16;
const BOS: usize = 1;
const EOS: usize = 2;
/// part of a head that is turned by the position
const TURN: usize = 32;

// ---------- numbers ----------

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let (mut sum, x, y) = ([0f32; 32], a.chunks_exact(32), b.chunks_exact(32));
    let rest: f32 = x.remainder().iter().zip(y.remainder()).map(|(a, b)| a * b).sum();
    for (x, y) in x.zip(y) {
        for i in 0..32 {
            sum[i] += x[i] * y[i];
        }
    }
    rest + sum.iter().sum::<f32>()
}
/// c = a · bᵀ with rows of `k` numbers each
fn rows_by_rows(a: &[f32], b: &[f32], k: usize, c: &mut [f32]) {
    let (m, n) = (a.len() / k, b.len() / k);
    assert_eq!(c.len(), m * n);
    if m < 5 {
        // for a few rows, sorting `b` for the fast way below would take longer than the work itself
        return a.chunks(k).zip(c.chunks_mut(n)).for_each(|(a, c)| c.iter_mut().zip(b.chunks(k)).for_each(|(c, b)| *c = dot(a, b)));
    }
    // the sizes are checked above, so this stays inside the three slices
    unsafe { matrixmultiply::sgemm(m, k, n, 1.0, a.as_ptr(), k as isize, 1, b.as_ptr(), 1, k as isize, 0.0, c.as_mut_ptr(), n as isize, 1) }
}
struct Linear {
    w: Vec<f32>,
    b: Vec<f32>,
    from: usize,
}
impl Linear {
    fn run(&self, x: &[f32]) -> Vec<f32> {
        let to = self.w.len() / self.from;
        let mut y = vec![0.0; x.len() / self.from * to];
        rows_by_rows(x, &self.w, self.from, &mut y);
        if !self.b.is_empty() {
            for r in y.chunks_mut(to) {
                r.iter_mut().zip(&self.b).for_each(|(y, b)| *y += b);
            }
        }
        y
    }
}
struct Norm(Vec<f32>);
impl Norm {
    fn run(&self, x: &[f32]) -> Vec<f32> {
        let mut y = x.to_vec();
        for r in y.chunks_mut(D) {
            let mean = r.iter().sum::<f32>() / D as f32;
            let var = r.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / D as f32;
            let k = 1.0 / (var + 1e-5).sqrt();
            r.iter_mut().zip(&self.0).for_each(|(v, g)| *v = (*v - mean) * k * g);
        }
        y
    }
}
fn silu(x: f32) -> f32 {
    x / (1.0 + (-x).exp())
}
fn gelu(x: f32) -> f32 {
    let a = x.abs() / std::f32::consts::SQRT_2;
    let t = 1.0 / (1.0 + 0.3275911 * a);
    let erf = 1.0 - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t * (-a * a).exp();
    0.5 * x * (1.0 + erf.copysign(x))
}
fn add(x: &mut [f32], y: &[f32]) {
    x.iter_mut().zip(y).for_each(|(a, b)| *a += b);
}
/// q, k, v: rows of 8 heads side by side. `sees(i, j)`: may question i look at j?
fn attention(q: &[f32], k: &[f32], v: &[f32], sees: impl Fn(usize, usize) -> bool) -> Vec<f32> {
    let (n, m) = (q.len() / D, k.len() / D);
    let mut out = vec![0.0; n * D];
    let head = |x: &[f32], h: usize| -> Vec<f32> { x.chunks(D).flat_map(|r| r[h * HD..(h + 1) * HD].iter().copied()).collect() };
    let mut s = vec![0.0; n * m];
    for h in 0..H {
        let (q, k, v) = (head(q, h), head(k, h), head(v, h));
        rows_by_rows(&q, &k, HD, &mut s);
        for (i, r) in s.chunks_mut(m).enumerate() {
            let mut top = f32::MIN;
            for (j, x) in r.iter_mut().enumerate() {
                *x = if sees(i, j) { *x / (HD as f32).sqrt() } else { f32::NEG_INFINITY };
                top = top.max(*x);
            }
            let mut sum = 0.0;
            r.iter_mut().for_each(|x| {
                *x = (*x - top).exp();
                sum += *x;
            });
            let o = &mut out[i * D + h * HD..i * D + (h + 1) * HD];
            for (j, x) in r.iter().enumerate().filter(|x| *x.1 > 0.0) {
                o.iter_mut().zip(&v[j * HD..(j + 1) * HD]).for_each(|(o, v)| *o += x / sum * v);
            }
        }
    }
    out
}
fn turn(x: &mut [f32], first: usize) {
    for (i, r) in x.chunks_mut(D).enumerate() {
        for p in 0..TURN / 2 {
            let a = (first + i) as f32 / 10000f32.powf(2.0 * p as f32 / TURN as f32);
            let (sin, cos) = a.sin_cos();
            for h in 0..H {
                let at = h * HD + 2 * p;
                let (u, v) = (r[at], r[at + 1]);
                r[at] = u * cos - v * sin;
                r[at + 1] = v * cos + u * sin;
            }
        }
    }
}

// ---------- the model ----------

struct Attention {
    q: Linear,
    k: Linear,
    v: Linear,
    o: Linear,
}
struct Encoder {
    norm: Norm,
    look: Attention,
    norm2: Norm,
    fc1: Linear,
    fc2: Linear,
}
struct Decoder {
    norm: Norm,
    look: Attention,
    norm2: Norm,
    listen: Attention,
    norm3: Norm,
    fc1: Linear,
    fc2: Linear,
}
pub struct Bird {
    squeeze: f32,
    first: Linear,
    conv: [Linear; 2],
    encoder: Vec<Encoder>,
    encoder_norm: Norm,
    places: Vec<f32>,
    embed: Vec<f32>,
    decoder: Vec<Decoder>,
    norm: Norm,
    words: Vec<Vec<u8>>,
    /// does this piece begin a new word?
    starts: Vec<bool>,
}
fn half(b: &[u8]) -> f32 {
    let h = u16::from_le_bytes([b[0], b[1]]) as u32;
    let (sign, e, m) = ((h & 0x8000) << 16, h >> 10 & 31, h & 1023);
    match e {
        0 => f32::from_bits(sign | (m as f32 / 16_777_216.0).to_bits()),
        31 => f32::from_bits(sign | 0x7f80_0000 | m << 13),
        _ => f32::from_bits(sign | (e + 112) << 23 | m << 13),
    }
}

impl Bird {
    /// `folder` has earlybird.safetensors and tokenizer.json.
    pub fn load(folder: &Path) -> Result<Bird, String> {
        let file = std::fs::read(folder.join("earlybird.safetensors")).map_err(|e| e.to_string())?;
        let names = std::fs::read_to_string(folder.join("tokenizer.json")).map_err(|e| e.to_string())?;
        Self::new(&file, &names).ok_or("The speech file is damaged".into())
    }
    fn new(file: &[u8], names: &str) -> Option<Bird> {
        let n = u64::from_le_bytes(file.get(..8)?.try_into().ok()?) as usize;
        let head: Value = serde_json::from_slice(file.get(8..8 + n)?).ok()?;
        let packed: Value = serde_json::from_str(head["__metadata__"]["earlybird"].as_str()?).ok()?;
        let raw = |name: &str| -> Option<&[u8]> {
            let at = &head[name]["data_offsets"];
            file.get(8 + n + at[0].as_u64()? as usize..8 + n + at[1].as_u64()? as usize)
        };
        let halves = |name: &str| Some(raw(name)?.chunks_exact(2).map(half).collect::<Vec<f32>>());
        let get = |name: &str| -> Option<Vec<f32>> {
            let m = &packed[name];
            if m["bits"].as_u64()? == 16 {
                return halves(name);
            }
            let (row, group) = (m["n"].as_u64()? as usize, m["group"].as_u64()? as usize);
            let (q, s, z) = (raw(&format!("{name}.q"))?, halves(&format!("{name}.s"))?, halves(&format!("{name}.z"))?);
            let four = m["bits"].as_u64()? == 4;
            let per = row.div_ceil(group);
            (0..m["codes"].as_u64()? as usize)
                .map(|i| {
                    let code = if four { *q.get(i / 2)? >> (4 * (i % 2)) & 15 } else { *q.get(i)? };
                    let g = i / row * per + i % row / group;
                    Some(code as f32 * s.get(g)? + z.get(g)?)
                })
                .collect()
        };
        let linear = |name: String, from: usize| Some(Linear { w: get(&format!("{name}.weight"))?, b: get(&format!("{name}.bias")).unwrap_or_default(), from });
        let attention = |name: String| Some(Attention { q: linear(format!("{name}.q_proj"), D)?, k: linear(format!("{name}.k_proj"), D)?, v: linear(format!("{name}.v_proj"), D)?, o: linear(format!("{name}.o_proj"), D)? });
        let gamma = |name: String| Some(Norm(get(&format!("{name}.gamma"))?.into_iter().map(|g| g + 1.0).collect()));
        let weight = |name: String| Some(Norm(get(&format!("{name}.weight"))?));
        let (e, d) = ("model.encoder", "model.decoder");
        let t: Value = serde_json::from_str(names).ok()?;
        let vocab = t["model"]["vocab"].as_object()?;
        let embed = get(&format!("{d}.embed_tokens.weight"))?;
        let (mut words, mut starts) = (vec![vec![]; embed.len() / D], vec![false; embed.len() / D]);
        for (w, i) in vocab {
            let i = i.as_u64()? as usize;
            let byte = w.strip_prefix("<0x").and_then(|w| w.strip_suffix('>')).and_then(|w| u8::from_str_radix(w, 16).ok());
            *words.get_mut(i)? = if i <= EOS { vec![] } else { byte.map(|b| vec![b]).unwrap_or_else(|| w.replace('\u{2581}', " ").into_bytes()) };
            starts[i] = w.starts_with('\u{2581}');
        }
        Some(Bird {
            squeeze: get(&format!("{e}.embedder.comp.log_k"))?.first()?.exp(),
            first: linear(format!("{e}.embedder.linear"), FRAME)?,
            conv: [linear(format!("{e}.embedder.conv1"), D * 5)?, linear(format!("{e}.embedder.conv2"), 2 * D * 5)?],
            encoder: (0..LAYERS).map(|i| { let l = format!("{e}.layers.{i}"); Some(Encoder { norm: gamma(format!("{l}.input_layernorm"))?, look: attention(format!("{l}.self_attn"))?, norm2: gamma(format!("{l}.post_attention_layernorm"))?, fc1: linear(format!("{l}.mlp.fc1"), D)?, fc2: linear(format!("{l}.mlp.fc2"), 4 * D)? }) }).collect::<Option<_>>()?,
            encoder_norm: gamma(format!("{e}.final_norm"))?,
            places: get(&format!("{d}.pos_emb.weight"))?,
            embed,
            decoder: (0..LAYERS).map(|i| { let l = format!("{d}.layers.{i}"); Some(Decoder { norm: weight(format!("{l}.input_layernorm"))?, look: attention(format!("{l}.self_attn"))?, norm2: weight(format!("{l}.post_attention_layernorm"))?, listen: attention(format!("{l}.encoder_attn"))?, norm3: weight(format!("{l}.final_layernorm"))?, fc1: linear(format!("{l}.mlp.fc1"), D)?, fc2: linear(format!("{l}.mlp.fc2"), 4 * D)? }) }).collect::<Option<_>>()?,
            norm: weight(format!("{d}.norm"))?,
            words,
            starts,
        })
    }
    fn text(&self, t: &[usize]) -> String {
        String::from_utf8_lossy(&t.iter().flat_map(|&t| self.words[t].iter().copied()).collect::<Vec<_>>()).trim().to_string()
    }
}

/// What is known after some sound.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Words {
    pub text: String,
    /// the next words that the model expects
    pub guess: String,
    /// how sure the least sure word is, 0 to 1; the last word may still be unfinished
    pub sure: f32,
}
/// The sound before a convolution, and how many columns there were.
#[derive(Clone, Default)]
struct Past {
    x: Vec<f32>,
    seen: usize,
}
type Pair = (Vec<f32>, Vec<f32>);

/// One person talking.
pub struct Stream {
    b: Arc<Bird>,
    samples: usize,
    left: Vec<f32>,
    short: Vec<f32>,
    past: [Past; 2],
    /// finished frames before each encoder layer and after the last
    done: Vec<Vec<f32>>,
    heard: Vec<Pair>,
    said: Vec<usize>,
    sure: Vec<f32>,
    guess: Vec<usize>,
}
impl Stream {
    pub fn new(b: Arc<Bird>) -> Stream {
        Stream { b, samples: 0, left: vec![], short: vec![], past: Default::default(), done: vec![vec![]; LAYERS + 1], heard: vec![Default::default(); LAYERS], said: vec![], sure: vec![], guess: vec![] }
    }
    /// Takes sound (16,000 samples a second) and gives the words when there is something new.
    pub fn feed(&mut self, sound: &[i16]) -> Option<Words> {
        self.left.extend(sound.iter().map(|&s| s as f32 / 32768.0));
        let n = self.left.len() / STEP * STEP;
        if n == 0 {
            return None;
        }
        // all of it in one step: that gives the same words, also when the computer is too slow for every 80 ms
        let x: Vec<f32> = self.left.drain(..n).collect();
        self.step(&x, true);
        Some(self.words())
    }
    /// All the words of a whole recording at once.
    pub fn all(b: Arc<Bird>, sound: &[i16]) -> Words {
        let mut s = Stream::new(b);
        s.step(&sound.iter().map(|&s| s as f32 / 32768.0).collect::<Vec<_>>(), false);
        s.words()
    }
    pub fn words(&self) -> Words {
        let (mut sure, mut word) = (1f32, 1f32);
        for (&t, p) in self.said.iter().zip(&self.sure) {
            if self.b.starts[t] {
                sure = sure.min(word);
                word = 1.0;
            }
            word *= p;
        }
        Words { text: self.b.text(&self.said), guess: self.b.text(&self.guess), sure: sure.min(word) }
    }
    fn step(&mut self, x: &[f32], guess: bool) {
        self.samples += x.len();
        let new = self.embed(x);
        let (n, rest) = self.encode(new);
        let all = self.done[LAYERS].len() / D;
        if n > 0 {
            let kv = self.listen(&self.done[LAYERS][(all - n) * D..], all - n);
            for (h, (k, v)) in self.heard.iter_mut().zip(kv) {
                h.0.extend(k);
                h.1.extend(v);
            }
        }
        let t = self.samples as f32 / 16000.0;
        if t < 0.24 || all * D + rest.len() == 0 {
            return;
        }
        // the newest frames may still change, so they are used only this once
        let now = self.listen(&rest, all);
        for (h, (k, v)) in self.heard.iter_mut().zip(&now) {
            h.0.extend(k);
            h.1.extend(v);
        }
        self.decode((t * 6.5) as usize + 4, guess);
        for h in &mut self.heard {
            h.0.truncate(all * D);
            h.1.truncate(all * D);
        }
    }

    // ---------- ears ----------

    /// A convolution that only looks back, 5 wide, every second place. Remembers what it still needs.
    fn conv(l: &Linear, p: &Past, new: &[f32]) -> (Past, Vec<f32>) {
        let wide = l.from / 5;
        let x: Vec<f32> = p.x.iter().chain(new).copied().collect();
        let total = p.seen + new.len() / wide;
        let first = total - x.len() / wide;
        let (from, to) = (p.seen.div_ceil(2), total.div_ceil(2));
        let mut columns = vec![0.0; (to - from) * l.from];
        for (row, i) in columns.chunks_mut(l.from).zip(from..to) {
            for j in 0..5 {
                if let Some(at) = (2 * i + j).checked_sub(4).filter(|&a| a >= first) {
                    for c in 0..wide {
                        row[c * 5 + j] = x[(at - first) * wide + c];
                    }
                }
            }
        }
        let keep = (2 * to).saturating_sub(4).max(first).min(total);
        (Past { x: x[(keep - first) * wide..].to_vec(), seen: total }, l.run(&columns))
    }
    fn embed(&mut self, x: &[f32]) -> Vec<f32> {
        self.short.extend_from_slice(x);
        let n = self.short.len() / FRAME * FRAME;
        let mut f: Vec<f32> = self.short.drain(..n).collect();
        for r in f.chunks_mut(FRAME) {
            let mean = r.iter().sum::<f32>() / FRAME as f32;
            let rms = (r.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / FRAME as f32 + 1e-6).sqrt();
            r.iter_mut().for_each(|v| *v = (self.b.squeeze * (*v - mean) / rms).asinh());
        }
        let mut h = self.b.first.run(&f);
        h.iter_mut().for_each(|v| *v = silu(*v));
        let (p, mut y) = Self::conv(&self.b.conv[0], &self.past[0], &h);
        self.past[0] = p;
        y.iter_mut().for_each(|v| *v = silu(*v));
        let (p, z) = Self::conv(&self.b.conv[1], &self.past[1], &y);
        self.past[1] = p;
        z
    }
    /// The frames that come out when silence follows, as in training.
    fn silence(&self) -> Vec<f32> {
        let [a, b] = &self.past;
        let (i0, i1) = (a.seen.div_ceil(2), (a.seen + 3) / 2 + 1);
        if a.seen == 0 || i1 <= i0 {
            return vec![];
        }
        let (_, mut y) = Self::conv(&self.b.conv[0], a, &vec![0.0; (2 * (i1 - 1) + 1 - a.seen) * D]);
        y.iter_mut().for_each(|v| *v = silu(*v));
        let n = b.seen + y.len() / (2 * D);
        let last = (n + 3) / 2 + 1;
        y.resize(y.len() + (2 * (last - 1) + 1).saturating_sub(n) * 2 * D, 0.0);
        Self::conv(&self.b.conv[1], b, &y).1
    }
    fn encode(&mut self, new: Vec<f32>) -> (usize, Vec<f32>) {
        self.done[0].extend(new);
        let (mut rest, mut n) = (self.silence(), 0);
        let b = self.b.clone();
        for (l, e) in b.encoder.iter().enumerate() {
            let (came, done) = (self.done[l].len() / D, self.done[l + 1].len() / D);
            let from = done.saturating_sub(BACK - 1);
            let x: Vec<f32> = self.done[l][from * D..].iter().chain(&rest).copied().collect();
            let q0 = done - from;
            let h = e.norm.run(&x);
            let o = attention(&e.look.q.run(&h[q0 * D..]), &e.look.k.run(&h), &e.look.v.run(&h), |i, j| j + BACK > i + q0 && j <= i + q0 + AHEAD[l]);
            let mut y = x[q0 * D..].to_vec();
            add(&mut y, &e.look.o.run(&o));
            let mut m = e.fc1.run(&e.norm2.run(&y));
            m.iter_mut().for_each(|v| *v = gelu(*v));
            add(&mut y, &e.fc2.run(&m));
            n = came.saturating_sub(AHEAD[l] + done);
            self.done[l + 1].extend_from_slice(&y[..n * D]);
            rest = y[n * D..].to_vec();
        }
        (n, rest)
    }
    /// What the decoder keeps of each frame.
    fn listen(&self, x: &[f32], start: usize) -> Vec<Pair> {
        let mut x = self.b.encoder_norm.run(x);
        add(&mut x, &self.b.places[start * D..]);
        self.b.decoder.iter().map(|d| (d.listen.k.run(&x), d.listen.v.run(&x))).collect()
    }

    // ---------- words ----------

    /// How likely each next piece is after each of `t`.
    fn think(&self, t: &[usize], first: usize, before: &mut [Pair]) -> Vec<f32> {
        let mut x: Vec<f32> = t.iter().flat_map(|&t| self.b.embed[t * D..(t + 1) * D].iter().copied()).collect();
        for ((d, past), heard) in self.b.decoder.iter().zip(before).zip(&self.heard) {
            let h = d.norm.run(&x);
            let (mut q, mut k) = (d.look.q.run(&h), d.look.k.run(&h));
            turn(&mut q, first);
            turn(&mut k, first);
            past.0.extend(k);
            past.1.extend(d.look.v.run(&h));
            let old = past.0.len() / D - t.len();
            add(&mut x, &d.look.o.run(&attention(&q, &past.0, &past.1, |i, j| j <= i + old)));
            let q = d.listen.q.run(&d.norm2.run(&x));
            add(&mut x, &d.listen.o.run(&attention(&q, &heard.0, &heard.1, |_, _| true)));
            let m = d.fc1.run(&d.norm3.run(&x));
            let m: Vec<f32> = m.chunks(8 * D).flat_map(|r| (0..4 * D).map(|i| r[i] * silu(r[4 * D + i]))).collect();
            add(&mut x, &d.fc2.run(&m));
        }
        let mut out = vec![0.0; t.len() * self.b.words.len()];
        rows_by_rows(&self.b.norm.run(&x), &self.b.embed, D, &mut out);
        out
    }
    /// The most likely piece and how likely it is.
    fn best(row: &[f32]) -> (usize, f32) {
        let (i, top) = row.iter().enumerate().fold((0, f32::MIN), |a, (i, &v)| if v > a.1 { (i, v) } else { a });
        (i, 1.0 / row.iter().map(|v| (v - top).exp()).sum::<f32>())
    }
    fn decode(&mut self, most: usize, guess: bool) {
        let n = self.b.words.len();
        let mut past: Vec<Pair> = vec![Default::default(); LAYERS];
        let old: Vec<usize> = [BOS].into_iter().chain(self.said.iter().copied()).collect();
        let all = self.think(&old, 0, &mut past);
        let mut next: Vec<(usize, f32)> = all.chunks(n).map(Self::best).collect();
        let keep = self.said.iter().zip(&next).take(most).take_while(|(a, b)| **a == b.0).count();
        let (mut said, mut sure): (Vec<usize>, Vec<f32>) = next[..keep].iter().copied().unzip();
        for p in &mut past {
            p.0.truncate((keep + 1) * D);
            p.1.truncate((keep + 1) * D);
        }
        let mut now = next.swap_remove(keep);
        while said.len() < most && now.0 != EOS {
            said.push(now.0);
            sure.push(now.1);
            if said.len() < most {
                now = Self::best(&self.think(&[now.0], said.len(), &mut past));
            }
        }
        (self.guess, self.said, self.sure) = (vec![], said, sure);
        if !guess || self.said.len() >= most {
            return;
        }
        let (mut t, mut words) = (EOS, 0);
        for i in 0..10 {
            t = Self::best(&self.think(&[t], self.said.len() + 1 + i, &mut past)).0;
            words += self.b.starts[t] as usize;
            if t == EOS || words > 2 {
                break;
            }
            self.guess.push(t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn small_parts() {
        assert_eq!([0x3c00u16, 0xc000, 0x3555, 0x0001].map(|h| half(&h.to_le_bytes())), [1.0, -2.0, 0.333_251_95, 5.960_464_5e-8]);
        assert!((gelu(1.0) - 0.841_344_7).abs() < 1e-5 && (gelu(-1.0) + 0.158_655_3).abs() < 1e-5 && gelu(0.0) == 0.0);
        let mut c = [0.0; 4];
        rows_by_rows(&[1., 2., 3., 4.], &[1., 0., 1., 1.], 2, &mut c);
        assert_eq!(c, [1., 3., 3., 7.]);
    }
    /// Compares every update with the original. SWOOPLET_BIRD: the model's folder, SWOOPLET_BIRD_TEST: a file made by train/bird_check.py
    #[test]
    fn same_as_the_original() {
        let (Ok(folder), Ok(file)) = (std::env::var("SWOOPLET_BIRD"), std::env::var("SWOOPLET_BIRD_TEST")) else { return };
        let b = Arc::new(Bird::load(Path::new(&folder)).unwrap());
        let tests: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let (mut steps, mut same, mut guesses, mut whole, mut time, mut slow) = (0, 0, 0, 0, 0.0, 0.0f64);
        for t in tests.as_array().unwrap() {
            let sound: Vec<i16> = t["sound"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap() as i16).collect();
            let mut s = Stream::new(b.clone());
            for (piece, want) in sound.chunks_exact(STEP).zip(t["steps"].as_array().unwrap()) {
                let at = std::time::Instant::now();
                let w = s.feed(piece).unwrap();
                let took = at.elapsed().as_secs_f64();
                (time, slow) = (time + took, slow.max(took));
                steps += 1;
                let ok = w.text == want[0].as_str().unwrap();
                same += ok as usize;
                guesses += (w.guess == want[1].as_str().unwrap()) as usize;
                if !ok {
                    println!("{:?} instead of {}", w.text, want[0]);
                }
            }
            whole += (Stream::all(b.clone(), &sound).text == t["text"].as_str().unwrap()) as usize;
        }
        let n = tests.as_array().unwrap().len();
        println!("{same} of {steps} steps and {guesses} guesses the same, {whole} of {n} whole texts; {:.1} ms a step, at most {:.1} ms", time * 1000.0 / steps as f64, slow * 1000.0);
        assert!(same * 100 >= steps * 98 && whole * 100 >= n * 95);
    }
}
