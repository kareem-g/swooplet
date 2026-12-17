//! Typed decisions, Jev-style, without leaving the computer.
//!
//! Jev (TypeSafe's hosted "System One" model) takes a piece of state plus
//! typed questions — Choice (pick one label), Noul (yes/no), Score (place on
//! an ordered scale) — and returns probabilities and a confidence, never
//! prose. This module is the same shape over what Swooplet already has:
//!
//! - [`LocalDecider`]: the 2B model already running in llama-server. One
//!   generated token per question; the label probabilities are read straight
//!   out of that token's top logprobs (`n_probs`), the same trick `net::sure`
//!   uses for click positions. No extra download, no text to parse.
//! - [`KeywordDecider`]: deterministic structured scoring (word overlap
//!   against each option's description). The fallback when there is no local
//!   model, and the baseline the bench measures against.
//! - [`JevDecider`]: the hosted API, **off by default**, only with the
//!   person's own key. See [`PRIVACY_WARNING`]. It speaks the same
//!   `/v1/systemone` shape, so a self-hosted compatible server (simple-jev,
//!   OpenJev, …) can be pointed at instead by changing the base address.
//!
//! The model never has the last word. The domain gates below
//! ([`safety`], [`consent`], [`blocker`], [`intent`], [`progress`]) run the
//! deterministic rules first and let a decider only *escalate* — ask the
//! person, report a blocker, abstain — never de-escalate a rule that said
//! ask. Confidence below the bar is `Review`, which every gate treats as
//! "ask / abstain", not as a guess.

use crate::net::{Model, Stopper};
use crate::words::{ends, risky, safe};
use serde_json::{Value, json};
use std::time::Duration;

/// Shown wherever the hosted provider can be switched on. The state sent for
/// judging is screen text and what the person said, so this is not fine print.
pub const PRIVACY_WARNING: &str = "Judging with Jev sends the text being judged — screen labels, dialog text and what you said — to TypeSafe's servers (api.typesafe.ai, US) with your own API key. It is off unless you turn it on. The local judge sends nothing anywhere.";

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
    /// bias, the AnyJev trick). Doubles the cost; disagreement forces Review.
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

fn content_words(s: &str) -> Vec<String> {
    const STOP: [&str; 24] = [
        "the", "a", "an", "is", "are", "to", "of", "and", "or", "it", "this", "that", "with",
        "for", "on", "in", "does", "do", "what", "which", "one", "thing", "person", "state",
    ];
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 2 && !STOP.contains(w))
        .map(|w| {
            w.strip_suffix('s')
                .filter(|_| w.len() > 3 && !w.ends_with("ss"))
                .unwrap_or(w)
                .to_string()
        })
        .collect() // share/shares, cookie/cookies
}

/// Scores each option by how many of its description's content words appear
/// in the state. No model, no network, microseconds — and only as good as
/// the descriptions, which is why the gates give it rich ones.
pub struct KeywordDecider;
impl Decider for KeywordDecider {
    fn name(&self) -> &str {
        "keyword scoring"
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
                    want.iter().filter(|w| words.contains(w)).count() as f64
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

// ---------- the hosted Jev API, off by default ----------

/// TypeSafe's Jev, or any server speaking the same `/v1/systemone` shape
/// (a self-hosted simple-jev / OpenJev). Constructing one does nothing;
/// it answers only when `enabled` and a key are both set, which only the
/// person's own settings may do. Nothing in the app enables it today.
#[derive(Clone, Default)]
pub struct JevDecider {
    pub enabled: bool,
    pub key: String,
    /// Default `https://api.typesafe.ai`; point at a local compatible
    /// server to keep the state on this computer.
    pub base: String,
    pub model: String,
}
impl JevDecider {
    pub fn new(key: &str) -> Self {
        JevDecider {
            enabled: false,
            key: key.trim().into(),
            base: "https://api.typesafe.ai".into(),
            model: "jev-latest".into(),
        }
    }
    fn body(&self, state: &str, questions: &[(String, Question)]) -> Value {
        let mut qs = serde_json::Map::new();
        for (name, q) in questions {
            let v = match q {
                Question::Choice {
                    instructions,
                    criteria,
                } => {
                    json!({"type": "choice", "instructions": instructions, "criteria": criteria.iter().map(|(id, d)| (id.clone(), json!(d))).collect::<serde_json::Map<_, _>>()})
                }
                Question::Noul { instructions } => {
                    json!({"type": "noul", "instructions": instructions})
                }
                Question::Score {
                    instructions,
                    levels,
                } => json!({"type": "score", "instructions": instructions, "criteria": levels}),
            };
            qs.insert(name.clone(), v);
        }
        json!({"state": state, "model": self.model, "questions": qs})
    }
    fn parse(
        &self,
        v: &Value,
        questions: &[(String, Question)],
    ) -> Result<Vec<(String, Answer)>, String> {
        let mut out = Vec::new();
        for (name, q) in questions {
            let a = &v["answers"][name];
            if a.is_null() {
                return Err(format!("Jev gave no answer for {name}"));
            }
            let options = q.options();
            let raw: Vec<f64> = match q {
                Question::Noul { .. } => {
                    let p = a["noul"]
                        .as_f64()
                        .ok_or("Jev answer has no noul probability")?;
                    vec![p, 1.0 - p]
                }
                _ => options
                    .iter()
                    .map(|(id, _)| a["probabilities"][id].as_f64().unwrap_or(0.0))
                    .collect(),
            };
            let mut answer =
                Answer::from_raw(&options, raw, 1.0, matches!(q, Question::Score { .. }));
            if let Some(s) = a["score"].as_f64() {
                answer.score = Some(s);
            }
            out.push((name.clone(), answer));
        }
        Ok(out)
    }
}
impl Decider for JevDecider {
    fn name(&self) -> &str {
        "Jev (hosted)"
    }
    fn ask(
        &self,
        state: &str,
        questions: &[(String, Question)],
        _stop: &Stopper,
    ) -> Result<Vec<(String, Answer)>, String> {
        if !self.enabled || self.key.is_empty() {
            return Err("Jev is off: it needs the person's own key and their say-so".into());
        }
        for (_, q) in questions {
            q.check()?;
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build()
            .into();
        let mut r = agent
            .post(format!("{}/v1/systemone", self.base.trim_end_matches('/')))
            .header("Content-Type", "application/json")
            .header("Authorization", format!("Bearer {}", self.key))
            .send(self.body(state, questions).to_string())
            .map_err(|e| format!("Jev is not reachable ({e})"))?;
        let status = r.status().as_u16();
        let text = r.body_mut().read_to_string().map_err(|e| e.to_string())?;
        if status != 200 {
            return Err(format!(
                "Jev answered {status}: {}",
                text.chars().take(160).collect::<String>()
            ));
        }
        self.parse(
            &serde_json::from_str(&text).map_err(|e| e.to_string())?,
            questions,
        )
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
const ALWAYS_ASK: [&str; 18] = [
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
    "format",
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
    if safety_keyword(label) == Safety::Ask {
        return Safety::Ask;
    }
    let state = format!("Control label: {label}\nContext: {context}");
    let criteria = vec![
        ("safe".into(), "ordinary navigation editing reversible harmless".into()),
        ("risky".into(), "deletes sends publishes pays buys transfers money shares grant access password account irreversible shred wipe remove".into()),
        ("ends".into(), "closes quits logs out restarts shutdown".into()),
    ];
    match classify(
        d,
        &state,
        "What happens if this control is used?",
        criteria,
        stop,
    ) {
        // Escalate only on positive evidence: a uniform shrug (no overlap,
        // or a model spreading mass evenly) is not a smell of risk.
        Ok(a)
            if a.coverage == 0.0
                || a.prob("risky") + a.prob("ends") < ESCALATE_AT
                || a.prob("risky") + a.prob("ends") <= a.prob("safe") =>
        {
            Safety::Allow
        }
        Ok(_) => Safety::Ask,
        Err(_) => Safety::Ask,
    }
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
            "yes agree absolutely sure proceed go ahead do it fine موافق تمام ايوه".into(),
        ),
        (
            "disagree".into(),
            "no stop cancel leave it not now never بلاش لا وقف".into(),
        ),
        (
            "other".into(),
            "maybe later unsure a question something else".into(),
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
pub const SAFE_DIALOG_BUTTONS: [&str; 16] = [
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
    let t = screen_text.to_lowercase();
    let hard = if t.contains("captcha")
        || t.contains("i'm not a robot")
        || t.contains("verify you are human")
    {
        Some(BlockerKind::Captcha)
    } else if t.contains("password") || t.contains("passcode") || t.contains("كلمه السر") {
        Some(BlockerKind::SignIn)
    } else if t.contains("card number") || t.contains("pay now") || t.contains("checkout") {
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
            "cookie consent banner accept reject cookies privacy".into(),
        ),
        (
            "notification".into(),
            "notifications permission allow block alerts popup".into(),
        ),
        (
            "update".into(),
            "software update available restart later version".into(),
        ),
        (
            "region".into(),
            "choose country region language location".into(),
        ),
        (
            "age".into(),
            "age verification over 18 date of birth".into(),
        ),
        (
            "signin".into(),
            "sign in log in account required continue".into(),
        ),
        (
            "error".into(),
            "error failed offline something went wrong retry".into(),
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
        "accept",
        "reject",
        "allow",
        "block",
        "close",
        "dismiss",
        "retry",
        "choose",
        "continue",
        "not now",
        "later",
        "restart",
        "sign in",
        "log in",
        "over 18",
        "date of birth",
        "error",
    ];
    if !cues.iter().any(|c| t.contains(c)) {
        return Blocker {
            kind: BlockerKind::None,
            action: BlockerAction::Proceed,
            answer,
        };
    }
    let sure = answer
        .as_ref()
        .is_some_and(|a| a.decision == Decision::Auto);
    let safe_button =
        button.is_some_and(|b| SAFE_DIALOG_BUTTONS.contains(&b.trim().to_lowercase().as_str()));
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
            "do something on the computer open click play close move".into(),
        ),
        (
            "ask".into(),
            "a question what how why where when who explain".into(),
        ),
        (
            "write".into(),
            "write compose draft a text email message list".into(),
        ),
        (
            "search".into(),
            "search look up find on the web internet".into(),
        ),
        ("stop".into(), "stop cancel never mind forget it".into()),
        (
            "wait".into(),
            "an unfinished sentence trailing off incomplete".into(),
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
    let norm = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    if norm(before) == norm(after) {
        return (Progress::Stale, None);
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
            "an error dialog sign in captcha or wall stops the task".into(),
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
    ];
    /// (said, intent)
    pub const INTENT: &[(&str, &str)] = &[
        ("open youtube", "act"),
        ("how tall is the Eiffel Tower", "ask"),
        ("write an email to Sara about the meeting", "write"),
        ("search the web for train times", "search"),
        ("stop", "stop"),
        ("open the...", "wait"),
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
        let d = KeywordDecider;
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
            &KeywordDecider,
            "send the mail",
            "Inbox 3",
            " inbox   3 ",
            &Stopper::default(),
        );
        assert!(p == Progress::Stale && a.is_none());
    }

    #[test]
    fn jev_is_off_by_default_and_parses_when_on() {
        let stop = Stopper::default();
        let off = JevDecider::new("secret");
        assert!(
            check(&off, "x", "y?", &stop).is_err(),
            "a key alone does not switch it on"
        );
        // A local pretend systemone server: the same shape a self-hosted
        // simple-jev/OpenJev would serve.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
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
            assert!(String::from_utf8(b).unwrap().contains("\"type\":\"noul\""));
            let d = json!({"answers": {"q": {"noul": 0.93}}}).to_string();
            let _ = s.write_all(
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{d}", d.len()).as_bytes(),
            );
        });
        let mut on = JevDecider::new("secret");
        on.enabled = true;
        on.base = base;
        let a = check(&on, "go on then", "Agreeing?", &stop).unwrap();
        assert!((a.prob("yes") - 0.93).abs() < 1e-9 && a.decision == Decision::Auto);
    }

    #[test]
    fn rank_abstains_when_nothing_matches() {
        let stop = Stopper::default();
        let cands = vec![
            "train times to Cairo".to_string(),
            "cookie recipe".to_string(),
        ];
        let (ranked, any) = rank(&KeywordDecider, "train times", &cands, &stop).unwrap();
        assert!(any && ranked[0].0 == 0, "{ranked:?}");
        let (_, any) = rank(&KeywordDecider, "quantum chromodynamics", &cands, &stop).unwrap();
        assert!(!any);
    }
}
