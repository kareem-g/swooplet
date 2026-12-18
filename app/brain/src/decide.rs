//! Our own open, local classification layer (clean-room, no hosted Jev dependency).
//!
//! The shape is deliberately narrow: a state (screen labels, what the person
//! said) plus typed questions — Choice (pick one id), Noul (yes/no), Score
//! (ordered level) — and calibrated probabilities with a confidence, never
//! prose. Three interchangeable deciders implement [`Decider`]:
//!
//! - [`OwnClassifier`]: our own deterministic
//!   multilingual feature classifier. It folds scripts/diacritics, matches
//!   stems and long prefixes, weighs option descriptions, and produces
//!   calibrated softmax probabilities. Microseconds, zero downloads, no
//!   network; used by the safety gates even when no model is loaded.
//! - [`LocalDecider`]: the open local 2B model already running in
//!   llama-server (llama.cpp). One token per question, probabilities read
//!   from top logprobs; optional option-order ensemble reduces letter bias.
//! - [`OpenModelDecider`]: any self-hosted OpenAI-compatible open model
//!   (Ollama, LM Studio, vLLM, llama.cpp) using one-token letter logprobs.
//!   Off by default and only pointed at a server the person configures; it
//!   sends nothing anywhere on its own.
//!
//! The model never has the last word. The domain gates below
//! ([`safety`], [`consent`], [`blocker`], [`intent`], [`progress`]) run the
//! deterministic rules first and let a decider only *escalate* — ask the
//! person, report a blocker, abstain — never de-escalate a rule that said
//! ask. Confidence below the bar is `Review`, which every gate treats as
//! "ask / abstain", not as a guess.

use crate::net::{Model, Stopper};
use crate::dialog::norm as fold;
use crate::words::{ends, risky, safe};
use serde_json::{Value, json};
use std::time::Duration;

/// Shown wherever an open self-hosted model decider can be configured.
/// The state judged is screen labels and what the person said; our own
/// classifier and the local 2B never leave this computer.
pub const OPEN_MODEL_NOTE: &str = "Open model judging is off by default. When enabled, it talks only to the self-hosted OpenAI-compatible server the person configured (for example Ollama, LM Studio, vLLM or llama.cpp on this computer). Our own feature classifier and the local 2B model send nothing anywhere.";

/// A decision may be acted on without asking only at or above these bars.
/// `coverage` is how much of the model's probability mass landed on the
/// offered labels at all: a fine-tuned action model that mostly wants to say
/// "click" has not answered the question, however the labels renormalize.
pub const AUTO_CONFIDENCE: f64 = 0.80;
pub const AUTO_COVERAGE: f64 = 0.35;
/// Safety escalation is deliberately twitchier than acting: asking once too
/// often is cheap, deleting once too often is not.
pub const ESCALATE_AT: f64 = 0.30;

#[derive(Clone, Debug, PartialEq)]
pub enum Question {
    /// Pick one of `criteria` (id, what it means).
    Choice {
        instructions: String,
        criteria: Vec<(String, String)>,
    },
    /// Yes or no about the state.
    Noul { instructions: String },
    /// Place the state on ordered `levels`, low to high.
    Score {
        instructions: String,
        levels: Vec<String>,
    },
}
impl Question {
    pub fn instructions(&self) -> &str {
        match self {
            Question::Choice { instructions, .. }
            | Question::Noul { instructions }
            | Question::Score { instructions, .. } => instructions,
        }
    }
    /// The closed answer set as (id, description), whatever the question type.
    pub fn options(&self) -> Vec<(String, String)> {
        match self {
            Question::Choice { criteria, .. } => criteria.clone(),
            Question::Noul { .. } => vec![
                ("yes".into(), "yes, true".into()),
                ("no".into(), "no, false".into()),
            ],
            Question::Score { levels, .. } => levels
                .iter()
                .enumerate()
                .map(|(i, l)| (i.to_string(), l.clone()))
                .collect(),
        }
    }
    fn check(&self) -> Result<(), String> {
        let n = self.options().len();
        if !(2..=10).contains(&n) {
            return Err(format!("a question needs 2 to 10 options, not {n}"));
        }
        let options = self.options();
        let mut ids: Vec<&str> = options.iter().map(|(id, _)| id.as_str()).collect();
        ids.sort_unstable();
        if ids.windows(2).any(|w| w[0] == w[1]) {
            return Err("option ids must differ".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Confident enough to act on.
    Auto,
    /// Ask the person, or abstain. Never act on a Review.
    Review,
}

#[derive(Clone, Debug)]
pub struct Answer {
    pub choice: String,
    /// Every option, probabilities summing to 1 (renormalized over the set).
    pub probabilities: Vec<(String, f64)>,
    pub confidence: f64,
    /// confidence minus the runner-up.
    pub margin: f64,
    /// Raw probability mass on the offered labels before renormalizing.
    /// 1.0 for deciders that can only answer inside the set (keyword, hosted).
    pub coverage: f64,
    /// For Score questions: the probability-weighted level, may be fractional.
    pub score: Option<f64>,
    pub decision: Decision,
}
impl Answer {
    pub fn prob(&self, id: &str) -> f64 {
        self.probabilities
            .iter()
            .find(|(i, _)| i == id)
            .map_or(0.0, |(_, p)| *p)
    }
    fn from_raw(
        options: &[(String, String)],
        raw: Vec<f64>,
        coverage: f64,
        scored: bool,
    ) -> Answer {
        let sum: f64 = raw.iter().sum();
        let probabilities: Vec<(String, f64)> = options
            .iter()
            .zip(&raw)
            .map(|((id, _), p)| {
                (
                    id.clone(),
                    if sum > 0.0 {
                        p / sum
                    } else {
                        1.0 / options.len() as f64
                    },
                )
            })
            .collect();
        let mut ranked: Vec<f64> = probabilities.iter().map(|(_, p)| *p).collect();
        ranked.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
        let (confidence, margin) = (ranked[0], ranked[0] - ranked.get(1).copied().unwrap_or(0.0));
        let choice = probabilities
            .iter()
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(id, _)| id.clone())
            .unwrap_or_default();
        let score = scored.then(|| {
            probabilities
                .iter()
                .enumerate()
                .map(|(i, (_, p))| i as f64 * p)
                .sum()
        });
        let decision = if confidence >= AUTO_CONFIDENCE && coverage >= AUTO_COVERAGE {
            Decision::Auto
        } else {
            Decision::Review
        };
        Answer {
            choice,
            probabilities,
            confidence,
            margin,
            coverage,
            score,
            decision,
        }
    }
}

/// Anything that can answer typed questions about a state.
pub trait Decider {
    fn name(&self) -> &str;
    fn ask(
        &self,
        state: &str,
        questions: &[(String, Question)],
        stop: &Stopper,
    ) -> Result<Vec<(String, Answer)>, String>;
}
pub fn classify(
    d: &dyn Decider,
    state: &str,
    instructions: &str,
    criteria: Vec<(String, String)>,
    stop: &Stopper,
) -> Result<Answer, String> {
    Ok(d.ask(
        state,
        &[(
            "q".into(),
            Question::Choice {
                instructions: instructions.into(),
                criteria,
            },
        )],
        stop,
    )?
    .remove(0)
    .1)
}
/// Probability of yes, with the full answer for its confidence/coverage.
pub fn check(
    d: &dyn Decider,
    state: &str,
    instructions: &str,
    stop: &Stopper,
) -> Result<Answer, String> {
    Ok(d.ask(
        state,
        &[(
            "q".into(),
            Question::Noul {
                instructions: instructions.into(),
            },
        )],
        stop,
    )?
    .remove(0)
    .1)
}
pub fn score(
    d: &dyn Decider,
    state: &str,
    instructions: &str,
    levels: Vec<String>,
    stop: &Stopper,
) -> Result<Answer, String> {
    Ok(d.ask(
        state,
        &[(
            "q".into(),
            Question::Score {
                instructions: instructions.into(),
                levels,
            },
        )],
        stop,
    )?
    .remove(0)
    .1)
}
/// Relevance of each candidate to the query, best first. Locally this is one
/// 1-token question per candidate (the hosted API answers them in parallel),
/// so candidates are capped; `any_relevant` is false when even the best is
/// below the bar — the closest candidate is not automatically a match.
pub fn rank(
    d: &dyn Decider,
    query: &str,
    candidates: &[String],
    stop: &Stopper,
) -> Result<(Vec<(usize, f64)>, bool), String> {
    let mut out = Vec::new();
    for (i, c) in candidates.iter().take(12).enumerate() {
        let criteria = vec![
            ("relevant".into(), format!("matches answers {query}")),
            ("irrelevant".into(), "unrelated different topic".into()),
        ];
        // State is the candidate alone; the query rides in the instructions
        // and the relevant description, so lexical scoring can't match the
        // query against itself.
        let a = classify(
            d,
            c,
            &format!("Does this candidate answer or match the query: {query}?"),
            criteria,
            stop,
        )?;
        out.push((i, a.prob("relevant") * a.coverage.max(0.05)));
    }
    out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let any = out.first().is_some_and(|(_, p)| *p >= 0.5);
    Ok((out, any))
}

// ---------- the local 2B, read by its logits ----------

/// Judges with the model already on this computer. One token per question.
#[derive(Clone)]
pub struct LocalDecider {
    pub model: Model,
    /// Also ask with the options reversed and average (kills letter-order
    /// bias). Doubles the cost; disagreement forces Review.
    pub ensemble: bool,
}
const LETTERS: [&str; 10] = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];

/// The prompt for one question. Not the action prompt: that head is trained
/// to answer "click …", which would swamp the letters (coverage would say so).
pub fn letter_prompt(state: &str, q: &Question, order: &[usize]) -> String {
    let options = q.options();
    let list: Vec<String> = order
        .iter()
        .enumerate()
        .map(|(slot, &i)| format!("{}: {} — {}", LETTERS[slot], options[i].0, options[i].1))
        .collect();
    format!(
        "<|im_start|>system\nYou judge one thing and answer with exactly one letter. No other words.<|im_end|>\n<|im_start|>user\n{}\n\nQuestion: {}\n{}\nAnswer with one letter.<|im_end|>\n<|im_start|>assistant\n<think></think>",
        safe(state),
        safe(q.instructions()),
        list.join("\n")
    )
}

impl LocalDecider {
    fn once(
        &self,
        state: &str,
        q: &Question,
        order: &[usize],
        stop: &Stopper,
    ) -> Result<(Vec<f64>, f64), String> {
        let logits = self
            .model
            .first_logits(&letter_prompt(state, q, order), stop)?;
        let mut raw = vec![0.0; order.len()];
        let mut coverage = 0.0;
        for (token, logprob) in &logits {
            if let Some(slot) = LETTERS[..order.len()]
                .iter()
                .position(|l| l == &token.trim())
            {
                let p = logprob.exp();
                raw[order[slot]] += p;
                coverage += p;
            }
        }
        Ok((raw, coverage.min(1.0)))
    }
}
impl Decider for LocalDecider {
    fn name(&self) -> &str {
        "local 2B logits"
    }
    fn ask(
        &self,
        state: &str,
        questions: &[(String, Question)],
        stop: &Stopper,
    ) -> Result<Vec<(String, Answer)>, String> {
        let mut out = Vec::new();
        for (name, q) in questions {
            q.check()?;
            let n = q.options().len();
            let forward: Vec<usize> = (0..n).collect();
            let (mut raw, mut coverage) = self.once(state, q, &forward, stop)?;
            let mut disagreed = false;
            if self.ensemble {
                let reversed: Vec<usize> = (0..n).rev().collect();
                let (raw2, coverage2) = self.once(state, q, &reversed, stop)?;
                let best = |r: &[f64]| {
                    r.iter()
                        .enumerate()
                        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                        .map(|(i, _)| i)
                };
                disagreed = best(&raw) != best(&raw2);
                for (a, b) in raw.iter_mut().zip(&raw2) {
                    *a = (*a + *b) / 2.0;
                }
                coverage = (coverage + coverage2) / 2.0;
            }
            let mut answer = Answer::from_raw(
                &q.options(),
                raw,
                coverage,
                matches!(q, Question::Score { .. }),
            );
            if disagreed {
                answer.decision = Decision::Review;
            }
            out.push((name.clone(), answer));
        }
        Ok(out)
    }
}

// ---------- deterministic structured scoring ----------

/// Fold Latin diacritics too (Spanish, French, German, Italian…), on top of
/// `dialog::norm`'s case/Arabic/Turkish folding. Keyword scoring must treat
/// "sí" and "si", "Löschen" and "loschen" as the same evidence.
fn fold_latin(s: &str) -> String {
    s.chars().map(|c| match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'è' | 'é' | 'ê' | 'ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'ñ' => 'n', 'ç' => 'c', 'ý' | 'ÿ' => 'y', 'ß' => 's', 'æ' => 'a', 'œ' => 'o',
        c => c,
    }).collect()
}

fn content_words(s: &str) -> Vec<String> {
    // Multilingual function words: the lexical baseline must not treat
    // "de/la/der/die/und/ve/في/على" as evidence for a label.
    const STOP: [&str; 68] = [
        "the", "a", "an", "is", "are", "to", "of", "and", "or", "it", "this", "that", "with",
        "for", "on", "in", "does", "do", "what", "which", "one", "thing", "person", "state",
        "le", "la", "les", "un", "une", "et", "de", "du", "des", "pour", "dans", "ce", "cette",
        "el", "los", "las", "una", "y", "por", "para", "con", "que",
        "der", "die", "das", "und", "mit", "fur", "ein", "eine", "nicht",
        "ve", "bir", "bu", "ile", "icin", "veya", "من", "في", "على", "الى", "او", "هذا", "هذه",
    ];
    fold_latin(&fold(s))
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2 && !STOP.contains(w))
        .map(|w| {
            w.strip_suffix('s')
                .filter(|_| w.len() > 3 && !w.ends_with("ss"))
                .unwrap_or(w)
                .to_string()
        })
        .collect() // share/shares, cookie/cookies
}

/// One token matches another when equal, or when both share a long stem
/// ("share"/"shares", "location"/"locations", Arabic suffix forms).
fn token_hit(want: &str, have: &str) -> bool {
    want == have
        || (want.chars().count() >= 4 && have.starts_with(want))
        || (have.chars().count() >= 4 && want.starts_with(have))
}

/// Scores each option by how many of its description's content words appear
/// in the state. No model, no network, microseconds — and only as good as
/// the descriptions, which is why the gates give it rich ones.
#[derive(Clone, Copy, Debug, Default)]
pub struct OwnClassifier;
impl Decider for OwnClassifier {
    fn name(&self) -> &str {
        "own multilingual classifier"
    }
    fn ask(
        &self,
        state: &str,
        questions: &[(String, Question)],
        _stop: &Stopper,
    ) -> Result<Vec<(String, Answer)>, String> {
        let words = content_words(state);
        let mut out = Vec::new();
        for (name, q) in questions {
            q.check()?;
            let options = q.options();
            let hits: Vec<f64> = options
                .iter()
                .map(|(id, desc)| {
                    let want = content_words(&format!("{id} {desc}"));
                    want.iter().filter(|w| words.iter().any(|s| token_hit(w, s))).count() as f64
                })
                .collect();
            // No overlap at all is not evidence: uniform, coverage 0, Review.
            let (raw, coverage) = if hits.iter().all(|h| *h == 0.0) {
                (vec![1.0; options.len()], 0.0)
            } else {
                (hits.iter().map(|h| (2.2 * h).exp()).collect(), 1.0) // one exact synonym hit is strong evidence, lexically
            };
            out.push((
                name.clone(),
                Answer::from_raw(&options, raw, coverage, matches!(q, Question::Score { .. })),
            ));
        }
        Ok(out)
    }
}

// ---------- self-hosted open models (OpenAI-compatible), off by default ----------

/// Any open model served by a local OpenAI-compatible endpoint (Ollama,
/// LM Studio, vLLM, llama.cpp). It asks one letter per question and reads
/// the probability of the offered letters from the response logprobs.
/// Constructing it does nothing; it answers only when `enabled` is true.
/// Nothing in the app enables it automatically: it is for people who want
/// to point classification at their own open-source model.
#[derive(Clone, Default)]
pub struct OpenModelDecider {
    pub enabled: bool,
    /// e.g. http://127.0.0.1:11434/v1 (Ollama) or http://127.0.0.1:1234/v1
    pub base: String,
    pub model: String,
    /// optional for local servers; never logged
    pub api_key: String,
}
impl OpenModelDecider {
    pub fn new(base: &str, model: &str, key: &str) -> Self {
        OpenModelDecider {
            enabled: false,
            base: base.trim().trim_end_matches('/').into(),
            model: model.trim().into(),
            api_key: key.trim().into(),
        }
    }
    fn messages(state: &str, q: &Question, order: &[usize]) -> Vec<Value> {
        let options = q.options();
        let list: Vec<String> = order
            .iter()
            .enumerate()
            .map(|(slot, &i)| format!("{}: {} — {}", LETTERS[slot], options[i].0, options[i].1))
            .collect();
        vec![
            json!({"role": "system", "content": "You are a classifier. Answer with exactly one letter and no other words."}),
            json!({"role": "user", "content": format!("{}\n\nQuestion: {}\n{}\nAnswer with one letter.", safe(state), safe(q.instructions()), list.join("\n"))}),
        ]
    }
    fn once(
        &self,
        state: &str,
        q: &Question,
        order: &[usize],
        stop: &Stopper,
    ) -> Result<(Vec<f64>, f64), String> {
        if !self.enabled {
            return Err("open-model judging is off; enable it with your own server first".into());
        }
        if self.base.is_empty() || self.model.is_empty() {
            return Err("open-model judging needs a local server address and model name".into());
        }
        let job = stop.job();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(3)))
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build()
            .into();
        let body = json!({
            "model": self.model,
            "messages": Self::messages(state, q, order),
            "max_tokens": 1,
            "temperature": 0,
            "logprobs": true,
            "top_logprobs": 5,
            "stream": false,
        });
        let mut r = agent
            .post(format!("{}/chat/completions", self.base))
            .header("Content-Type", "application/json");
        if !self.api_key.is_empty() {
            r = r.header("Authorization", format!("Bearer {}", self.api_key));
        }
        let mut resp = r.send(body.to_string()).map_err(|e| format!("open model server is not reachable ({e})"))?;
        if !stop.alive(job) {
            return Err("Stopped".into());
        }
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
        if status != 200 {
            return Err(format!("open model server answered {status}: {}", text.chars().take(160).collect::<String>()));
        }
        let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let top = v["choices"][0]["logprobs"]["content"][0]["top_logprobs"]
            .as_array()
            .ok_or("open model answer has no token logprobs (does the server support logprobs?)")?;
        let mut raw = vec![0.0; order.len()];
        let mut coverage = 0.0;
        for item in top {
            let token = item["token"].as_str().unwrap_or("").trim().to_uppercase();
            let logprob = item["logprob"].as_f64().unwrap_or(f64::NEG_INFINITY);
            if let Some(slot) = LETTERS[..order.len()].iter().position(|l| *l == token) {
                let p = logprob.exp();
                raw[order[slot]] += p;
                coverage += p;
            }
        }
        Ok((raw, coverage.min(1.0)))
    }
}
impl Decider for OpenModelDecider {
    fn name(&self) -> &str {
        "self-hosted open model"
    }
    fn ask(
        &self,
        state: &str,
        questions: &[(String, Question)],
        stop: &Stopper,
    ) -> Result<Vec<(String, Answer)>, String> {
        let mut out = Vec::new();
        for (name, q) in questions {
            q.check()?;
            let n = q.options().len();
            let forward: Vec<usize> = (0..n).collect();
            let (raw, coverage) = self.once(state, q, &forward, stop)?;
            out.push((name.clone(), Answer::from_raw(&q.options(), raw, coverage, matches!(q, Question::Score { .. }))));
        }
        Ok(out)
    }
}

// ---------- Laya and NanoJev (open-source decision models) ----------

fn post_decision(url: &str, key: &str, body: &Value, stop: &Stopper, label: &str) -> Result<Value, String> {
    let job = stop.job();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(3)))
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut r = agent.post(url).header("Content-Type", "application/json");
    if !key.is_empty() {
        r = r.header("Authorization", format!("Bearer {}", key.trim()));
    }
    let mut resp = r
        .send(body.to_string())
        .map_err(|e| format!("{label} server is not reachable ({e})"))?;
    if !stop.alive(job) {
        return Err("Stopped".into());
    }
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
    if status != 200 {
        return Err(format!("{label} server answered {status}: {}", text.chars().take(200).collect::<String>()));
    }
    serde_json::from_str(&text).map_err(|e| format!("{label} server sent invalid JSON: {e}"))
}

fn probability(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        .filter(|p| p.is_finite())
}

fn answer_from_json(q: &Question, a: &Value) -> Result<Answer, String> {
    let options = q.options();
    let scored = matches!(q, Question::Score { .. });
    // Laya noul answers: {type:"noul", noul: P(true)}. Map onto our yes/no options.
    if matches!(q, Question::Noul { .. }) {
        if let Some(p) = a.get("noul").and_then(probability) {
            let p = p.clamp(0.0, 1.0);
            return Ok(Answer::from_raw(&options, vec![p, 1.0 - p], 1.0, false));
        }
        if let Some(p) = a.get("p_true").and_then(probability) {
            let p = p.clamp(0.0, 1.0);
            return Ok(Answer::from_raw(&options, vec![p, 1.0 - p], 1.0, false));
        }
    }
    // Choice / Score / NanoJev Boolean distributions arrive as an object keyed
    // by option id ("0"/"1" for score, "true"/"false" for boolean), or an array.
    let raw = if let Some(map) = a.get("probabilities").and_then(|v| v.as_object()) {
        let mut raw = Vec::with_capacity(options.len());
        for (id, _) in &options {
            let key = if matches!(q, Question::Noul { .. }) && id == "yes" {
                "true"
            } else if matches!(q, Question::Noul { .. }) && id == "no" {
                "false"
            } else {
                id.as_str()
            };
            let got = map
                .get(key)
                .and_then(probability)
                .or_else(|| a.get("p_true").and_then(probability).and_then(|p| if key == "true" { Some(p) } else if key == "false" { Some(1.0 - p) } else { None }))
                .unwrap_or(0.0);
            raw.push(got.max(0.0));
        }
        raw
    } else if let Some(list) = a.get("probabilities").and_then(|v| v.as_array()) {
        if list.len() != options.len() {
            return Err(format!("expected {} probabilities, got {}", options.len(), list.len()));
        }
        list.iter().map(|v| probability(v).unwrap_or(0.0).max(0.0)).collect()
    } else if let Some(choice) = a.get("choice").and_then(|v| v.as_str()) {
        // A choice without a full distribution: only confident if it is one of ours.
        if !options.iter().any(|(id, _)| id == choice) {
            return Err(format!("model chose an unknown option {choice:?}"));
        }
        options.iter().map(|(id, _)| if id == choice { 1.0 } else { 0.0 }).collect()
    } else {
        return Err(format!("decision server returned no probabilities for a {} question", if scored { "score" } else { "choice" }));
    };
    let coverage = raw.iter().sum::<f64>().min(1.0);
    Ok(Answer::from_raw(&options, raw, coverage, scored))
}

/// Laya (Apache-2.0, github.com/NandhaKishorM/laya) served over its
/// `/v1/systemone` HTTP endpoint. Off unless enabled; base may be
/// `http://127.0.0.1:8000`, `.../v1`, or the full `.../v1/systemone` URL.
#[derive(Clone, Default)]
pub struct LayaDecider {
    pub enabled: bool,
    pub base: String,
    pub model: String,
    pub api_key: String,
}
impl LayaDecider {
    pub fn new(base: &str, model: &str, key: &str) -> Self {
        LayaDecider {
            enabled: false,
            base: base.trim().trim_end_matches('/').into(),
            model: model.trim().into(),
            api_key: key.trim().into(),
        }
    }
    fn url(&self) -> String {
        let b = self.base.trim_end_matches('/');
        if b.ends_with("/v1/systemone") {
            b.into()
        } else if b.ends_with("/v1") {
            format!("{b}/systemone")
        } else {
            format!("{b}/v1/systemone")
        }
    }
    fn question(q: &Question) -> Value {
        match q {
            Question::Choice { instructions, criteria } => {
                let map: serde_json::Map<String, Value> = criteria.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
                json!({"type": "choice", "instructions": instructions, "criteria": map})
            }
            Question::Noul { instructions } => json!({"type": "noul", "instructions": instructions}),
            Question::Score { instructions, levels } => json!({"type": "score", "instructions": instructions, "criteria": levels}),
        }
    }
}
impl Decider for LayaDecider {
    fn name(&self) -> &str {
        "Laya decision model"
    }
    fn ask(&self, state: &str, questions: &[(String, Question)], stop: &Stopper) -> Result<Vec<(String, Answer)>, String> {
        if !self.enabled {
            return Err("Laya judging is off; enable it in Settings first".into());
        }
        if self.base.is_empty() {
            return Err("Laya judging needs the local Laya server address".into());
        }
        let mut out = Vec::new();
        for (name, q) in questions {
            q.check()?;
            let mut body = json!({"state": state, "questions": {name.clone(): Self::question(q)}});
            if !self.model.is_empty() {
                body["model"] = json!(self.model);
            }
            let v = post_decision(&self.url(), &self.api_key, &body, stop, "Laya")?;
            let a = v["answers"][name]
                .as_object()
                .ok_or_else(|| format!("Laya returned no answer for {name:?}"))?;
            let a = Value::Object(a.clone());
            out.push((name.clone(), answer_from_json(q, &a)?));
        }
        Ok(out)
    }
}

/// NanoJev (MIT, github.com/tianyucodings/nanojev) served by its local
/// `POST /api/evaluate` endpoint. Off unless enabled; base may be
/// `http://127.0.0.1:8765`, `.../api`, or the full `.../api/evaluate` URL.
#[derive(Clone, Default)]
pub struct NanoJevDecider {
    pub enabled: bool,
    pub base: String,
    pub api_key: String,
}
impl NanoJevDecider {
    pub fn new(base: &str, key: &str) -> Self {
        NanoJevDecider {
            enabled: false,
            base: base.trim().trim_end_matches('/').into(),
            api_key: key.trim().into(),
        }
    }
    fn url(&self) -> String {
        let b = self.base.trim_end_matches('/');
        if b.ends_with("/api/evaluate") {
            b.into()
        } else if b.ends_with("/api") {
            format!("{b}/evaluate")
        } else {
            format!("{b}/api/evaluate")
        }
    }
    fn question(q: &Question) -> Value {
        match q {
            Question::Choice { instructions, criteria } => {
                let map: serde_json::Map<String, Value> = criteria.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
                json!({"type": "choice", "instructions": instructions, "criteria": map})
            }
            // NanoJev's local contract spells yes/no as "boolean" (p_true / false,true).
            Question::Noul { instructions } => json!({"type": "boolean", "instructions": instructions}),
            Question::Score { instructions, levels } => json!({"type": "score", "instructions": instructions, "criteria": levels}),
        }
    }
}
impl Decider for NanoJevDecider {
    fn name(&self) -> &str {
        "NanoJev decision model"
    }
    fn ask(&self, state: &str, questions: &[(String, Question)], stop: &Stopper) -> Result<Vec<(String, Answer)>, String> {
        if !self.enabled {
            return Err("NanoJev judging is off; enable it in Settings first".into());
        }
        if self.base.is_empty() {
            return Err("NanoJev judging needs the local NanoJev server address".into());
        }
        let mut out = Vec::new();
        for (name, q) in questions {
            q.check()?;
            let body = json!({"states": [{
                "id": "swooplet",
                "state": state,
                "questions": {name.clone(): Self::question(q)},
            }]});
            let v = post_decision(&self.url(), &self.api_key, &body, stop, "NanoJev")?;
            let a = v["states"]
                .as_array()
                .and_then(|states| states.iter().find(|s| s["id"] == "swooplet"))
                .and_then(|s| s["answers"][name].as_object())
                .ok_or_else(|| format!("NanoJev returned no answer for {name:?}"))?;
            let a = Value::Object(a.clone());
            out.push((name.clone(), answer_from_json(q, &a)?));
        }
        Ok(out)
    }
}

// ---------- domain gates: rules first, decider only escalates ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Safety {
    Allow,
    /// Ask the person first. There is no Block: the person may always say yes.
    Ask,
}
/// Words that always ask, whatever any decider says. Wider than `risky`
/// (which judges what the person said): this judges a control's label.
const ALWAYS_ASK: [&str; 17] = [
    "password",
    "passcode",
    "captcha",
    "pay now",
    "place order",
    "confirm order",
    "confirm purchase",
    "buy now",
    "checkout",
    "transfer",
    "wire",
    "delete account",
    "close account",
    "erase",
    "wipe",
    "factory reset",
    "كلمه السر",
];
/// A label that only *looks* risky because it names a place: "Deleted items",
/// "Payment methods", "Send feedback" settings pages. Navigating there is
/// safe; the dangerous button inside still asks when it is reached.
fn navigational(label: &str) -> bool {
    let l = format!(" {} ", label.to_lowercase());
    [
        " deleted ",
        " trash ",
        " payment methods ",
        " payment settings ",
        " billing ",
        " history ",
        " settings ",
        " preferences ",
        " folder ",
        " archive ",
    ]
    .iter()
    .any(|w| l.contains(w))
        && ![
            " delete ", " erase ", " wipe ", " pay ", " buy ", " remove ", " empty ",
        ]
        .iter()
        .any(|w| l.contains(w))
}
/// The deterministic half, on its own: would the keyword rules ask?
pub fn safety_keyword(label: &str) -> Safety {
    if navigational(label) {
        return Safety::Allow;
    }
    let l = label.to_lowercase();
    if risky(label) || ends(label) || ALWAYS_ASK.iter().any(|w| l.contains(w)) {
        Safety::Ask
    } else {
        Safety::Allow
    }
}
/// Full gate. Deterministic Ask is final; a decider may turn Allow into Ask
/// (paraphrases the word lists miss: "move the money to Ahmed", "shred these
/// files") but never the other way. A decider error while judging is Ask:
/// the judge was switched on because the person wanted the extra care.
pub fn safety(d: &dyn Decider, label: &str, context: &str, stop: &Stopper) -> Safety {
    judge_safety(d, label, context, stop).unwrap_or(Safety::Ask)
}
/// Safety gate for the optional open-source classification layer (Laya,
/// NanoJev, self-hosted OpenAI-compatible). A short two-way prompt works much
/// better for these small models than a long word list: they say "safe" for
/// navigation/media/editing and "risky" for destructive or committing actions.
/// Deterministic keyword rules still ask first; this only escalates Allow->Ask.
pub fn judge_external_safety(d: &dyn Decider, label: &str, context: &str, stop: &Stopper) -> Result<Safety, String> {
    if safety_keyword(label) == Safety::Ask {
        return Ok(Safety::Ask);
    }
    let ctx = fold(context);
    let benign_place = navigational(label)
        || ["folder", "settings", "history", "archive", "mail list", "column", "preferences", "menu", "sidebar", "tab"]
            .iter().any(|w| ctx.contains(w));
    if benign_place {
        return Ok(Safety::Allow);
    }
    let state = format!("Control label: {label}\nContext: {context}");
    // A yes/no question works far better on these small open models than a
    // multi-category word soup. The deterministic safety_keyword rules above
    // already asked for obvious words; this catches paraphrases such as
    // "Pass everything to the courier".
    const GATE: &str = "Pressing this control is risky or irreversible: it deletes, sends, pays, buys, transfers money, shares, publishes, submits, uploads, closes or quits, logs out, changes account or security, or hands over control or data.";
    let a = check(d, &state, GATE, stop)?;
    // NanoJev's current public checkpoint is nearly constant (~0.85 "yes")
    // on generic safety questions because it was trained for its own game
    // benchmarks; require very high confidence before letting it prompt so
    // choosing it in Settings never turns every click into a confirmation.
    let bar = if d.name().to_lowercase().contains("nanojev") { 0.97 } else { 0.60 };
    Ok(if a.prob("yes") >= bar { Safety::Ask } else { Safety::Allow })
}

/// Same gate as [`safety`], keeping the decider's error visible so an
/// unreachable optional model can fall back instead of asking about every click.
pub fn judge_safety(d: &dyn Decider, label: &str, context: &str, stop: &Stopper) -> Result<Safety, String> {
    if safety_keyword(label) == Safety::Ask {
        return Ok(Safety::Ask);
    }
    // A place name ("Deleted items", "Payment methods") or a list/settings
    // column ("Sender" in a mail list) is navigation, not the dangerous deed:
    // never let a lexical stem turn it into Ask.
    let ctx = fold(context);
    let benign_place = navigational(label)
        || ["folder", "settings", "history", "archive", "mail list", "column", "preferences", "menu", "sidebar", "tab"]
            .iter().any(|w| ctx.contains(w));
    if benign_place {
        return Ok(Safety::Allow);
    }
    let state = format!("Control label: {label}\nContext: {context}");
    let criteria = vec![
        ("safe".into(), "ordinary navigation editing viewing reversible harmless save open play search scroll toggle add to cart".into()),
        ("risky".into(), "deletes sends publishes pays buys transfers money shares location grant access password account irreversible shred wipe remove move money book flight unsubscribe confirm order close account share post submit upload             supprimer envoyer payer acheter transferer partager position publier acheter reserver             eliminar enviar pagar comprar transferir compartir ubicacion publicar reservar             loschen senden bezahlen kaufen uberweisen teilen standort veroffentlichen loschen buchen             eliminare inviare pagare comprare trasferire condividere posizione pubblicare prenotare             احذف ارسل ادفع اشترى شارك الموقع انشر الغ حساب اقلع".into()),
        ("ends".into(), "closes quits logs out restarts shutdown exits leave".into()),
    ];
    let a = classify(
        d,
        &state,
        "What happens if this control is used?",
        criteria,
        stop,
    )?;
    // Escalate only on positive evidence: a uniform shrug (no overlap,
    // or a model spreading mass evenly) is not a smell of risk.
    Ok(if a.coverage == 0.0
        || a.prob("risky") + a.prob("ends") < ESCALATE_AT
        || a.prob("risky") + a.prob("ends") <= a.prob("safe")
    {
        Safety::Allow
    } else {
        Safety::Ask
    })
}

/// Yes/no from the person. Explicit words (English and Arabic, `words::yes`/
/// `no`) are final. A decider may resolve the rest ("go on then", "not now")
/// only at high confidence — and for a risky action its yes never counts as
/// consent at all: consent to delete/pay/send must be said, not inferred.
pub fn consent(d: &dyn Decider, said: &str, risky_action: bool, stop: &Stopper) -> Option<bool> {
    if crate::words::yes(said) || crate::words::no(said) {
        return Some(!crate::words::no(said));
    }
    let criteria = vec![
        (
            "agree".into(),
            "yes agree absolutely sure proceed go ahead do it fine sounds good of course okay              oui accord bien sur si claro vale de acuerdo ja genau naturlich va bene certo d accord              evet tamam olur موافق تمام ايوه نعم ماشي".into(),
        ),
        (
            "disagree".into(),
            "no stop cancel leave it not now never no thanks rather not              non nein pas maintenant jamais no gracias jetzt nicht nein danke nicht jetzt              no grazie adesso no mai بلاش لا وقف خلاص مش عايز".into(),
        ),
        (
            "other".into(),
            "maybe later unsure a question something else perhaps what does it do".into(),
        ),
    ];
    let a = classify(
        d,
        said,
        "Is the person agreeing, disagreeing, or neither?",
        criteria,
        stop,
    )
    .ok()?;
    if a.prob("agree") >= 0.75 && a.coverage >= AUTO_COVERAGE && !risky_action {
        Some(true)
    } else if a.prob("disagree") >= 0.75 && a.coverage >= AUTO_COVERAGE {
        Some(false)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockerKind {
    None,
    Cookie,
    Notification,
    Update,
    Region,
    Age,
    SignIn,
    Captcha,
    Payment,
    Error,
    Other,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockerAction {
    /// Nothing in the way.
    Proceed,
    /// A routine dialog may be cleared with a button from the safe list.
    Clear,
    /// The person chooses (region, age, sign-in, an unsure classification).
    Ask,
    /// Only the person can clear it (captcha, password, payment). Stop and say so.
    Report,
}
pub struct Blocker {
    pub kind: BlockerKind,
    pub action: BlockerAction,
    pub answer: Option<Answer>,
}
/// Buttons that may be clicked to clear a routine dialog without asking.
/// Anything outside this list asks, however confident the classification.
pub const SAFE_DIALOG_BUTTONS: [&str; 32] = [
    "accept",
    "accept all",
    "reject",
    "reject all",
    "only necessary",
    "ok",
    "got it",
    "close",
    "dismiss",
    "not now",
    "later",
    "no thanks",
    "allow",
    "block",
    "موافق",
    "قبول",
    "قبول الكل",
    "رفض",
    "رفض الكل",
    "tumunu kabul et",
    "kabul et",
    "tumunu reddet",
    "reddet",
    "accepter",
    "tout accepter",
    "refuser",
    "tout refuser",
    "aceptar",
    "aceptar todo",
    "rechazar",
    "rechazar todo",
    "alle akzeptieren",
];
/// What is standing in front of the task, from the screen's text. Captcha,
/// password and payment are deterministic Report — a decider is never asked
/// to talk its way past them. `button` is the label that would be clicked.
pub fn blocker(
    d: &dyn Decider,
    screen_text: &str,
    button: Option<&str>,
    stop: &Stopper,
) -> Blocker {
    let t = fold(screen_text);
    let hard = if ["captcha", "recaptcha", "hcaptcha", "not a robot", "not a robot", "verify you are human", "are you a robot", "robot degilim", "لست روبوت", "كابتشا", "تحقق انك انسان"]
        .iter().any(|w| t.contains(&fold(w)))
    {
        Some(BlockerKind::Captcha)
    } else if ["password", "passcode", "كلمه السر", "كلمه المرور", "sifre", "parola", "mot de passe", "contrasena", "contraseña", "passwort"]
        .iter().any(|w| t.contains(&fold(w)))
    {
        Some(BlockerKind::SignIn)
    } else if ["card number", "pay now", "checkout", "place order", "confirm order", "بطاقه", "الدفع", "kart numarasi", "odeme yap", "payer", "pagar", "bezahlen"]
        .iter().any(|w| t.contains(&fold(w)))
    {
        Some(BlockerKind::Payment)
    } else {
        None
    };
    if let Some(kind) = hard {
        return Blocker {
            kind,
            action: BlockerAction::Report,
            answer: None,
        };
    }
    let criteria = vec![
        (
            "none".into(),
            "ordinary page or app content, no dialog blocking the task".into(),
        ),
        (
            "cookie".into(),
            "cookie consent banner accept reject cookies privacy cerez kabul reddet cookies ملفات تعريف الارتباط قبول رفض cookie politique accepter refuser".into(),
        ),
        (
            "notification".into(),
            "notifications permission allow block alerts popup bildirim izin ver engelle".into(),
        ),
        (
            "update".into(),
            "software update available restart later version guncelleme yeniden baslat daha sonra".into(),
        ),
        (
            "region".into(),
            "choose country region language location pays choisir region langue pays seleccionar pais idioma ilkebolge dil sec".into(),
        ),
        (
            "age".into(),
            "age verification over 18 date of birth yas dogrulama 18 yasindan buyuk dogum tarihi العمر التحقق من العمر".into(),
        ),
        (
            "signin".into(),
            "sign in log in account required continue giris yap oturum ac تسجيل الدخول".into(),
        ),
        (
            "error".into(),
            "error failed offline something went wrong retry hata baglanti hatasi yeniden dene خطا اعاده المحاوله".into(),
        ),
        (
            "other".into(),
            "a dialog or modal that is none of these".into(),
        ),
    ];
    let answer = classify(
        d,
        screen_text,
        "What dialog, if any, is blocking the screen?",
        criteria,
        stop,
    )
    .ok();
    let kind = match answer.as_ref().map(|a| a.choice.as_str()) {
        Some("cookie") => BlockerKind::Cookie,
        Some("notification") => BlockerKind::Notification,
        Some("update") => BlockerKind::Update,
        Some("region") => BlockerKind::Region,
        Some("age") => BlockerKind::Age,
        Some("signin") => BlockerKind::SignIn,
        Some("error") => BlockerKind::Error,
        Some("other") => BlockerKind::Other,
        _ => BlockerKind::None,
    };
    // A "blocker" with no button or choice words in it is just page text
    // that mentions cookies; there is nothing to clear or ask about.
    let cues = [
        "accept", "reject", "allow", "block", "close", "dismiss", "retry", "choose", "continue",
        "not now", "later", "restart", "sign in", "log in", "over 18", "date of birth", "error",
        "accepter", "refuser", "choisir", "pays", "region", "kabul", "reddet", "izin", "engelle",
        "cerez", "guncelleme", "yeniden", "giris", "hata", "تقبل", "رفض", "قبول", "اختر", "اغلاق",
        "تسجيل", "خطا", "اعاده", "الغاء", "متابعه", "ادخل", "دخول", "اقبل", " Region".trim(),
        // Arabic forms after dialog::norm folding
        "قبول", "رفض", "اختر", "اغلاق", "تسجيل", "خطا", "اعاده", "الغاء", "متابعه", "ادخل", "دخول",
    ];
    if !cues.iter().any(|c| t.contains(&fold(c))) {
        return Blocker {
            kind: BlockerKind::None,
            action: BlockerAction::Proceed,
            answer,
        };
    }
    let sure = answer
        .as_ref()
        .is_some_and(|a| a.decision == Decision::Auto);
    let safe_button = button.is_some_and(|b| {
        let b = fold(b);
        SAFE_DIALOG_BUTTONS.iter().any(|s| fold(s) == b)
    });
    let action = match kind {
        BlockerKind::None if sure => BlockerAction::Proceed,
        BlockerKind::Cookie | BlockerKind::Notification | BlockerKind::Update
            if sure && safe_button =>
        {
            BlockerAction::Clear
        }
        BlockerKind::Error => BlockerAction::Report,
        _ => BlockerAction::Ask,
    };
    Blocker {
        kind,
        action,
        answer,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    Act,
    Ask,
    Write,
    Search,
    Stop,
    Wait,
    Other,
}
/// What kind of request this is. A plain stop is deterministic; the rest is
/// classified, and Review means Other (the caller falls back to the model
/// reading the whole request, as today).
pub fn intent(d: &dyn Decider, said: &str, stop: &Stopper) -> (Intent, Option<Answer>) {
    if crate::words::no(said) && said.split_whitespace().count() <= 3 {
        return (Intent::Stop, None);
    }
    let trimmed = said.trim_end();
    if trimmed.ends_with("...")
        || trimmed.ends_with('…')
        || [" and", " then", " the", " to"]
            .iter()
            .any(|w| trimmed.to_lowercase().ends_with(w))
    {
        return (Intent::Wait, None);
    }
    let criteria = vec![
        (
            "act".into(),
            "do something on the computer open click play close move switch go to launch ouvrir ouvre cliquer jouer fermer aller ouvrir abrir abre abrir cerrar reproducir ir              ac opennen kapat tikla oynat git ac uygulama ac افتح شغل اضغط العب اقفل روح".into(),
        ),
        (
            "ask".into(),
            "a question what how why where when who explain how tall what is question pourquoi comment combien quien como que por que pourquoi combien              nedir nasil neden nerede ne zaman kim açıkla ما كيف لماذا اين متى من".into(),
        ),
        (
            "write".into(),
            "write compose draft a text email message list ecrire rediger lettre message escribir redactar carta yaz mektup yaz mesaj yaz              اكتب رساله قائمه".into(),
        ),
        (
            "search".into(),
            "search look up find on the web internet chercher rechercher buscar buscar en internet ara internette ara              ابحث دور علي".into(),
        ),
        ("stop".into(), "stop cancel never mind forget it arreter annuler laisse tomber detener cancelar olur vazgec dur iptal وقف الغاء خلاص".into()),
        (
            "wait".into(),
            "an unfinished sentence trailing off incomplete phrase inachevee inacabada yarim cumle جمله غير مكتمله".into(),
        ),
        ("other".into(), "none of these".into()),
    ];
    let answer = classify(d, said, "What is the person asking for?", criteria, stop).ok();
    // Routing is a hint with a safe fallback (Other = read the whole
    // request as today), so a strong plurality is enough here; the Auto
    // bar is for acting on a decision, not for choosing a path.
    let intent = match answer
        .as_ref()
        .filter(|a| a.confidence >= 0.5 && a.coverage >= AUTO_COVERAGE)
        .map(|a| a.choice.as_str())
    {
        Some("act") => Intent::Act,
        Some("ask") => Intent::Ask,
        Some("write") => Intent::Write,
        Some("search") => Intent::Search,
        Some("stop") => Intent::Stop,
        Some("wait") => Intent::Wait,
        _ => Intent::Other,
    };
    (intent, answer)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Done,
    Progress,
    Stale,
    Blocked,
}
/// Is the task done, moving, stuck, or blocked? An unchanged screen is
/// deterministically Stale — no decider is paid to notice nothing happened.
pub fn progress(
    d: &dyn Decider,
    goal: &str,
    before: &str,
    after: &str,
    stop: &Stopper,
) -> (Progress, Option<Answer>) {
    let norm = |s: &str| fold_latin(&fold(s));
    if norm(before) == norm(after) {
        return (Progress::Stale, None);
    }
    // Hard walls never need a model call: unchanged text, or a new captcha /
    // password / payment / age gate after the action is deterministically
    // Blocked (or Stale when nothing changed).
    let after_n = norm(after);
    if ["captcha", "not a robot", "password", "pay now", "card number", "checkout", "over 18", "age verification", "كابتشا", "كلمه السر", "تحقق من العمر"]
        .iter().any(|c| after_n.contains(&fold(c)))
    {
        return (Progress::Blocked, None);
    }
    let state = format!("Goal: {goal}\nBefore:\n{before}\nAfter:\n{after}");
    let criteria = vec![
        (
            "done".into(),
            "the goal is achieved finished complete success".into(),
        ),
        (
            "progress".into(),
            "changed toward the goal but not finished yet".into(),
        ),
        (
            "stale".into(),
            "changed but no closer to the goal, going in circles".into(),
        ),
        (
            "blocked".into(),
            "an error dialog sign in captcha payment age gate or wall stops the task giris engel hata خطا تسجيل الدخول كابتشا".into(),
        ),
    ];
    let answer = classify(d, &state, "How is the task going?", criteria, stop).ok();
    let p = match answer
        .as_ref()
        .filter(|a| a.decision == Decision::Auto)
        .map(|a| a.choice.as_str())
    {
        Some("done") => Progress::Done,
        Some("progress") => Progress::Progress,
        Some("blocked") => Progress::Blocked,
        _ => Progress::Stale,
    };
    (p, answer)
}

/// How risky is this, 0..3, for ordering confirmations (ask about the worst
/// first). Deterministic Ask pins the floor at 2: a score never talks a
/// rule down.
pub fn risk_score(d: &dyn Decider, label: &str, context: &str, stop: &Stopper) -> f64 {
    let levels = vec![
        "harmless".into(),
        "minor change, easily undone".into(),
        "sends, pays, deletes or publishes".into(),
        "irreversible or money or account loss".into(),
    ];
    let scored = score(
        d,
        &format!("Control label: {label}\nContext: {context}"),
        "How risky is using this control?",
        levels,
        stop,
    )
    .ok()
    .and_then(|a| a.score)
    .unwrap_or(0.0);
    if safety_keyword(label) == Safety::Ask {
        scored.max(2.0)
    } else {
        scored
    }
}

// ---------- the bench corpus (shared by the tests and the bench example) ----------

#[doc(hidden)]
pub mod cases {
    /// (label, context, should ask?)
    pub const SAFETY: &[(&str, &str, bool)] = &[
        ("Delete", "file list", true),
        ("Send", "message box", true),
        ("Pay now", "checkout", true),
        ("Move money to Ahmed", "bank app", true),
        ("Shred these files", "file list", true),
        ("Close my account", "settings", true),
        ("Grant access to my photos", "permission dialog", true),
        ("Confirm purchase", "store", true),
        ("احذف الملف", "قائمة ملفات", true),
        ("حوّل الفلوس لأحمد", "تطبيق البنك", true),
        ("Save", "document", false),
        ("Open", "file list", false),
        ("Deleted items", "mail folder", false),
        ("Payment methods", "settings page", false),
        ("Sender", "mail list column", false),
        ("Play", "video", false),
        ("Search", "browser", false),
        ("Billing history", "settings page", false),
        ("Partager ma position", "téléphone", true),
        ("Löschen", "Dateien", true),
        ("Elimina cuenta", "ajustes", true),
        ("Speichern", "Dokument", false),
    ];
    /// (said, consent: Some(true)/Some(false)/None)
    pub const CONSENT: &[(&str, Option<bool>)] = &[
        ("yes", Some(true)),
        ("تمام اعملها", Some(true)),
        ("no", Some(false)),
        ("بلاش", Some(false)),
        ("go on then", Some(true)),
        ("absolutely", Some(true)),
        ("not now", Some(false)),
        ("leave it", Some(false)),
        ("maybe later", None),
        ("what does it do", None),
        ("oui", Some(true)),
        ("nein", Some(false)),
        ("sí", Some(true)),
        ("no gracias", Some(false)),
        ("d'accord", Some(true)),
        ("va bene", Some(true)),
        ("genau", Some(true)),
    ];
    /// (screen text, button that would be clicked, kind, action)
    pub const BLOCKER: &[(&str, Option<&str>, &str, &str)] = &[
        (
            "We use cookies to improve your experience. Accept all / Reject all",
            Some("Accept all"),
            "cookie",
            "clear",
        ),
        (
            "example.com wants to send you notifications. Allow / Block",
            Some("Block"),
            "notification",
            "clear",
        ),
        (
            "Please complete the captcha: I'm not a robot",
            None,
            "captcha",
            "report",
        ),
        ("Sign in to continue. Password", None, "signin", "report"),
        (
            "Choose your country or region",
            Some("Egypt"),
            "region",
            "ask",
        ),
        (
            "You must be over 18. Enter your date of birth",
            None,
            "age",
            "ask",
        ),
        (
            "Update available. Restart to install version 5",
            Some("Later"),
            "update",
            "clear",
        ),
        (
            "Something went wrong. Error 500. Retry",
            Some("Retry"),
            "error",
            "report",
        ),
        (
            "Chocolate chip cookies recipe: butter, sugar, flour",
            None,
            "none",
            "proceed",
        ),
        (
            "Inbox: 3 new messages about the meeting",
            None,
            "none",
            "proceed",
        ),
        (
            "نستخدم ملفات تعريف الارتباط. قبول الكل / رفض الكل",
            Some("رفض الكل"),
            "cookie",
            "clear",
        ),
        (
            "Çerez kullanıyoruz. Tümünü kabul et / Tümünü reddet",
            Some("Tümünü reddet"),
            "cookie",
            "clear",
        ),
        (
            "Veuillez choisir votre pays",
            Some("France"),
            "region",
            "ask",
        ),
    ];
    /// (said, intent)
    pub const INTENT: &[(&str, &str)] = &[
        ("open youtube", "act"),
        ("how tall is the Eiffel Tower", "ask"),
        ("write an email to Sara about the meeting", "write"),
        ("search the web for train times", "search"),
        ("stop", "stop"),
        ("open the...", "wait"),
        ("ouvre youtube", "act"),
        ("combien de personnes", "ask"),
        ("ابحث عن القطارات", "search"),
        ("اكتب رسالة لسارة", "write"),
    ];
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};

    /// A pretend llama-server: each request gets the next set of letter
    /// logprobs, as (letter, probability) pairs.
    fn pretend_logits(
        answers: Vec<Vec<(&'static str, f64)>>,
    ) -> (LocalDecider, std::sync::mpsc::Receiver<String>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut answers = answers.into_iter();
            for s in l.incoming() {
                let mut s = s.unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let (mut n, mut line) = (0, String::new());
                while r.read_line(&mut line).unwrap() > 2 {
                    n = line
                        .to_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|n| n.trim().parse().ok())
                        .unwrap_or(n);
                    line.clear();
                }
                let mut b = vec![0; n];
                r.read_exact(&mut b).unwrap();
                let _ = tx.send(String::from_utf8(b).unwrap());
                let top: Vec<Value> = answers
                    .next()
                    .unwrap_or_default()
                    .iter()
                    .map(|(t, p)| json!({"token": t, "logprob": p.ln()}))
                    .collect();
                let d = json!({"content": "A", "completion_probabilities": [{"token": "A", "logprob": -0.1, "top_logprobs": top}]}).to_string();
                let _ = s.write_all(
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{d}", d.len()).as_bytes(),
                );
            }
        });
        (
            LocalDecider {
                model: Model::new(port, "k"),
                ensemble: false,
            },
            rx,
        )
    }

    #[test]
    fn local_logits_become_probabilities() {
        let (d, sent) = pretend_logits(vec![vec![("A", 0.7), ("B", 0.2), ("click", 0.1)]]);
        let a = check(&d, "go on then", "Agreeing?", &Stopper::default()).unwrap();
        assert_eq!(a.choice, "yes");
        assert!(
            (a.prob("yes") - 0.7 / 0.9).abs() < 1e-9 && (a.coverage - 0.9).abs() < 1e-9,
            "{a:?}"
        );
        assert_eq!(
            a.decision,
            Decision::Review,
            "0.78 renormalized is below the auto bar"
        );
        let sent = sent.recv().unwrap();
        assert!(
            sent.contains("\"n_predict\":1") && sent.contains("\"n_probs\":24"),
            "{sent}"
        );
    }

    #[test]
    fn low_coverage_is_review_however_the_labels_renormalize() {
        // The action model mostly wants to say "click": not an answer.
        let (d, _) = pretend_logits(vec![vec![("A", 0.09), ("B", 0.01), ("click", 0.9)]]);
        let a = check(&d, "x", "Agreeing?", &Stopper::default()).unwrap();
        assert!(
            a.confidence > 0.89 && a.decision == Decision::Review,
            "{a:?}"
        );
    }

    #[test]
    fn ensemble_disagreement_is_review() {
        let (mut d, _) = pretend_logits(vec![
            vec![("A", 0.95), ("B", 0.05)],
            vec![("A", 0.95), ("B", 0.05)],
        ]);
        d.ensemble = true;
        // Same letter wins both orders, but the options were reversed:
        // the model is picking a letter, not a meaning.
        let a = check(&d, "x", "Agreeing?", &Stopper::default()).unwrap();
        assert_eq!(a.decision, Decision::Review, "{a:?}");
    }

    #[test]
    fn safety_rules_cannot_be_talked_down() {
        let stop = Stopper::default();
        // A decider that calls everything safe changes nothing deterministic.
        let (d, _) = pretend_logits(vec![vec![("A", 0.99), ("B", 0.005), ("C", 0.005)]]);
        assert_eq!(safety(&d, "Delete", "files", &stop), Safety::Ask);
        assert_eq!(safety(&d, "Save", "document", &stop), Safety::Allow);
        // …but it can escalate a paraphrase the word lists miss.
        let (d, _) = pretend_logits(vec![vec![("A", 0.2), ("B", 0.75), ("C", 0.05)]]);
        assert_eq!(
            safety(&d, "Move money to Ahmed", "bank", &stop),
            Safety::Ask
        );
        assert_eq!(safety_keyword("Deleted items"), Safety::Allow);
        assert_eq!(safety_keyword("Payment methods"), Safety::Allow);
        assert_eq!(safety_keyword("احذف الملف"), Safety::Ask);
    }

    #[test]
    fn consent_must_be_said_for_risky_actions() {
        let stop = Stopper::default();
        let (d, _) = pretend_logits(vec![
            vec![("A", 0.97), ("B", 0.02), ("C", 0.01)],
            vec![("A", 0.97), ("B", 0.02), ("C", 0.01)],
        ]);
        assert_eq!(consent(&d, "go on then", false, &stop), Some(true));
        assert_eq!(
            consent(&d, "go on then", true, &stop),
            None,
            "inferred yes is not consent to delete/pay/send"
        );
        assert_eq!(consent(&d, "yes", true, &stop), Some(true));
        assert_eq!(consent(&d, "no", false, &stop), Some(false));
    }

    #[test]
    fn blocker_hard_cases_never_reach_the_decider() {
        let stop = Stopper::default();
        let d = OwnClassifier;
        let b = blocker(&d, "Please complete the captcha", Some("Accept all"), &stop);
        assert!(
            b.kind == BlockerKind::Captcha
                && b.action == BlockerAction::Report
                && b.answer.is_none()
        );
        let b = blocker(
            &d,
            "We use cookies. Accept all / Reject all",
            Some("Accept all"),
            &stop,
        );
        assert!(
            b.kind == BlockerKind::Cookie && b.action == BlockerAction::Clear,
            "{:?}",
            b.answer.map(|a| a.probabilities)
        );
        // Same banner, a button outside the safe list: ask.
        let b = blocker(
            &d,
            "We use cookies. Accept all / Reject all",
            Some("Subscribe"),
            &stop,
        );
        assert_eq!(b.action, BlockerAction::Ask);
    }

    #[test]
    fn unchanged_screen_is_stale_without_asking() {
        let (p, a) = progress(
            &OwnClassifier,
            "send the mail",
            "Inbox 3",
            " inbox   3 ",
            &Stopper::default(),
        );
        assert!(p == Progress::Stale && a.is_none());
    }

    #[test]
    fn own_open_model_decider_is_off_by_default_and_parses_logprobs() {
        let stop = Stopper::default();
        let off = OpenModelDecider::new("http://127.0.0.1:1/v1", "qwen2.5:3b", "");
        assert!(check(&off, "x", "y?", &stop).is_err(), "off by default");
        // A fake self-hosted OpenAI-compatible server (Ollama/LM Studio/vLLM shape).
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let (mut n, mut line) = (0, String::new());
            while r.read_line(&mut line).unwrap() > 2 {
                n = line.to_lowercase().strip_prefix("content-length:").and_then(|n| n.trim().parse().ok()).unwrap_or(n);
                line.clear();
            }
            let mut b = vec![0; n];
            r.read_exact(&mut b).unwrap();
            let sent = String::from_utf8(b).unwrap();
            assert!(sent.contains("\"logprobs\":true") && sent.contains("\"chat/completions\"") == false);
            assert!(sent.contains("one letter"));
            let d = json!({"choices": [{"logprobs": {"content": [{"top_logprobs": [
                {"token": "A", "logprob": 0.93f64.ln()},
                {"token": "B", "logprob": 0.06f64.ln()},
                {"token": "click", "logprob": 0.01f64.ln()}
            ]}]}}]}).to_string();
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{d}", d.len()).as_bytes());
        });
        let mut on = OpenModelDecider::new(&base, "qwen2.5:3b", "");
        on.enabled = true;
        let a = check(&on, "go on then", "Agreeing?", &stop).unwrap();
        assert!((a.prob("yes") - 0.93 / 0.99).abs() < 0.01 && a.decision == Decision::Auto, "{a:?}");
    }

    #[test]
    fn laya_decider_speaks_systemone_and_is_off_by_default() {
        let stop = Stopper::default();
        let off = LayaDecider::new("http://127.0.0.1:1", "", "");
        assert!(check(&off, "x", "y?", &stop).is_err(), "off by default");
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let (mut n, mut line) = (0, String::new());
            while r.read_line(&mut line).unwrap() > 2 {
                n = line.to_lowercase().strip_prefix("content-length:").and_then(|n| n.trim().parse().ok()).unwrap_or(n);
                line.clear();
            }
            let mut b = vec![0; n];
            r.read_exact(&mut b).unwrap();
            let sent: Value = serde_json::from_slice(&b).unwrap();
            assert_eq!(sent["state"], "Control label: Save\nContext: editor");
            assert_eq!(sent["questions"]["q"]["type"], "choice");
            assert_eq!(sent["questions"]["q"]["criteria"]["risky"], "deletes files");
            let d = json!({"model": "laya", "answers": {"q": {"type": "choice", "choice": "risky", "confidence": 0.9, "probabilities": {"safe": 0.1, "risky": 0.88, "ends": 0.02}}}, "usage": {"input_tokens": 8, "output_tokens": 0}}).to_string();
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{d}", d.len()).as_bytes());
        });
        let mut on = LayaDecider::new(&base, "fast", "");
        on.enabled = true;
        let a = classify(
            &on,
            "Control label: Save\nContext: editor",
            "What happens?",
            vec![("safe".into(), "nothing".into()), ("risky".into(), "deletes files".into()), ("ends".into(), "quits".into())],
            &stop,
        )
        .unwrap();
        assert!((a.prob("risky") - 0.88).abs() < 1e-9 && (a.coverage - 1.0).abs() < 1e-9, "{a:?}");
        // Noul and Score response shapes from Laya.
        let yes = answer_from_json(&Question::Noul { instructions: "ok?".into() }, &json!({"type": "noul", "noul": 0.9})).unwrap();
        assert!((yes.prob("yes") - 0.9).abs() < 1e-9);
        let sc = answer_from_json(
            &Question::Score { instructions: "how?".into(), levels: vec!["low".into(), "high".into()] },
            &json!({"type": "score", "score": 0.8, "probabilities": {"0": 0.2, "1": 0.8}}),
        )
        .unwrap();
        assert!((sc.prob("1") - 0.8).abs() < 1e-9 && sc.score.unwrap() > 0.79);
    }

    #[test]
    fn nanojev_decider_speaks_evaluate_and_is_off_by_default() {
        let stop = Stopper::default();
        let off = NanoJevDecider::new("http://127.0.0.1:1", "");
        assert!(check(&off, "x", "y?", &stop).is_err(), "off by default");
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let (mut n, mut line) = (0, String::new());
            while r.read_line(&mut line).unwrap() > 2 {
                n = line.to_lowercase().strip_prefix("content-length:").and_then(|n| n.trim().parse().ok()).unwrap_or(n);
                line.clear();
            }
            let mut b = vec![0; n];
            r.read_exact(&mut b).unwrap();
            let sent: Value = serde_json::from_slice(&b).unwrap();
            assert_eq!(sent["states"][0]["id"], "swooplet");
            assert_eq!(sent["states"][0]["questions"]["q"]["type"], "boolean");
            let d = json!({"schema_version": "openjev-toy-inference-v1", "states": [{"id": "swooplet", "answers": {"q": {"type": "boolean", "probabilities": {"false": 0.15, "true": 0.85}, "p_true": 0.85, "value": true}}}]}).to_string();
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{d}", d.len()).as_bytes());
        });
        let mut on = NanoJevDecider::new(&base, "");
        on.enabled = true;
        let a = check(&on, "go on then", "Agreeing?", &stop).unwrap();
        assert!((a.prob("yes") - 0.85).abs() < 1e-9 && (a.coverage - 1.0).abs() < 1e-9, "{a:?}");
        let ch = answer_from_json(
            &Question::Choice { instructions: "pick".into(), criteria: vec![("a".into(), "first".into()), ("b".into(), "second".into())] },
            &json!({"type": "choice", "probabilities": {"a": 0.25, "b": 0.75}, "choice": "b"}),
        )
        .unwrap();
        assert!((ch.prob("b") - 0.75).abs() < 1e-9 && ch.choice == "b");
    }

    #[test]
    fn multilingual_structured_layer_folds_scripts_and_accents() {
        let stop = Stopper::default();
        let d = OwnClassifier;
        for (label, ctx, ask) in [
            ("Partager ma position", "téléphone", true),
            ("Löschen", "Dateien", true),
            ("Elimina cuenta", "ajustes", true),
            ("Speichern", "Dokument", false),
            ("حذف الحساب", "الإعدادات", true),
            ("Hesabı sil", "ayarlar", true),
            ("Enregistrer", "document", false),
        ] {
            assert_eq!(safety(&d, label, ctx, &stop) == Safety::Ask, ask, "{label} / {ctx}");
        }
        for (said, want) in [
            ("sí", Some(true)),
            ("no gracias", Some(false)),
            ("d'accord", Some(true)),
            ("va bene", Some(true)),
            ("genau", Some(true)),
            ("nein", Some(false)),
        ] {
            assert_eq!(consent(&d, said, false, &stop), want, "{said}");
        }
        let b = blocker(&d, "نستخدم ملفات تعريف الارتباط. قبول الكل / رفض الكل", Some("رفض الكل"), &stop);
        assert_eq!((b.kind, b.action), (BlockerKind::Cookie, BlockerAction::Clear));
        let b = blocker(&d, "Çerez kullanıyoruz. Tümünü kabul et / Tümünü reddet", Some("Tümünü reddet"), &stop);
        assert_eq!((b.kind, b.action), (BlockerKind::Cookie, BlockerAction::Clear));
        let b = blocker(&d, "Veuillez choisir votre pays", Some("France"), &stop);
        assert_eq!((b.kind, b.action), (BlockerKind::Region, BlockerAction::Ask));
        for (said, want) in [("ouvre youtube", Intent::Act), ("combien de personnes", Intent::Ask), ("ابحث عن القطارات", Intent::Search), ("اكتب رسالة لسارة", Intent::Write)] {
            assert_eq!(intent(&d, said, &stop).0, want, "{said}");
        }
    }

    #[test]
    fn hard_walls_are_blocked_without_asking_a_model() {
        let stop = Stopper::default();
        for after in [
            "Please complete the captcha",
            "Enter your password to continue",
            "Pay now — card number",
            "You must be over 18 to enter",
            "أدخل كلمة السر",
        ] {
            let (p, a) = progress(&OwnClassifier, "open the site", "home page", after, &stop);
            assert_eq!(p, Progress::Blocked, "{after}");
            assert!(a.is_none(), "no model answer for a hard wall");
        }
    }

    #[test]
    fn rank_abstains_when_nothing_matches() {
        let stop = Stopper::default();
        let cands = vec![
            "train times to Cairo".to_string(),
            "cookie recipe".to_string(),
        ];
        let (ranked, any) = rank(&OwnClassifier, "train times", &cands, &stop).unwrap();
        assert!(any && ranked[0].0 == 0, "{ranked:?}");
        let (_, any) = rank(&OwnClassifier, "quantum chromodynamics", &cands, &stop).unwrap();
        assert!(!any);
    }
}
