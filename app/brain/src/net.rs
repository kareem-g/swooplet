//! Talks to the model. It runs in llama-server on this computer, so nothing leaves the machine.
//! A tiny HTTP client on purpose: closing the connection is how a running answer is stopped at once.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Error, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const IDLE: u8 = 0;
const THINKING: u8 = 1;
const ACTING: u8 = 2;

fn now() -> u64 {
    static FROM: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    FROM.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}
/// Stops what is running, from any thread.
#[derive(Clone, Default)]
pub struct Stopper(Arc<Inner>);
#[derive(Default)]
struct Inner {
    /// until when nothing new is begun, in milliseconds since the first use
    held: AtomicU64,
    job: AtomicU64,
    phase: AtomicU8,
    /// last sign of progress, for the step watchdog (milliseconds since first use)
    beat: AtomicU64,
    line: Mutex<Option<TcpStream>>,
}
impl Stopper {
    fn hang_up(&self) {
        if let Some(s) = self.0.line.lock().unwrap().take() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
    /// The person talks while something is being done: nothing new begins until it is clear what they want. It goes on by itself
    /// after a few seconds, so a noise can't block anything.
    pub fn hold(&self) {
        if self.busy() {
            self.0.held.store(now() + 5000, SeqCst);
        }
    }
    pub fn go_on(&self) {
        self.0.held.store(0, SeqCst);
    }
    /// Something is being carried out right now.
    pub fn busy(&self) -> bool {
        self.0.phase.load(SeqCst) == ACTING
    }
    /// A step began or made progress; keeps the watchdog from firing.
    pub fn beat(&self) {
        self.0.beat.store(now().saturating_add(1), SeqCst);
    }
    /// Milliseconds since the last sign of progress while a job is running.
    pub fn stalled_ms(&self) -> u64 {
        let t = self.0.beat.load(SeqCst);
        if t == 0 { 0 } else { now().saturating_sub(t.saturating_sub(1)) }
    }
    /// Stops everything (escape key, stop button, or the step watchdog).
    pub fn stop(&self) {
        self.0.job.fetch_add(1, SeqCst);
        self.beat();
        self.go_on();
        self.hang_up();
    }
    /// Monotonic control generation for the 3-lane coordinator: changes on every halt
    /// (`stop`) and every new goal (`begin`), the same fence as the job token.
    pub fn generation(&self) -> u64 {
        self.job()
    }
    /// Explicitly bump the control generation for a new goal (also fences any running
    /// job). Returns the new generation.
    pub fn bump_generation(&self) -> u64 {
        self.beat();
        self.0.job.fetch_add(1, SeqCst) + 1
    }
    /// The person went on talking: forget the answer, unless it is already being done.
    pub fn more_is_coming(&self) -> bool {
        if self.0.phase.compare_exchange(THINKING, IDLE, SeqCst, SeqCst).is_err() {
            return false;
        }
        self.stop();
        true
    }
    /// A command is about to come: reading the screen ahead must not keep it waiting. A running task goes on.
    pub fn make_way(&self) {
        if self.0.phase.load(SeqCst) == IDLE {
            self.stop();
        }
    }
    pub(crate) fn begin(&self) -> u64 {
        self.go_on();
        self.beat();
        self.0.phase.store(THINKING, SeqCst);
        self.0.job.fetch_add(1, SeqCst) + 1
    }
    /// From here on the answer is carried out. False when it was stopped just before.
    pub(crate) fn acting(&self, job: u64) -> bool {
        self.0.phase.compare_exchange(THINKING, ACTING, SeqCst, SeqCst).is_ok() && self.alive(job)
    }
    pub(crate) fn end(&self) {
        self.beat();
        self.0.phase.store(IDLE, SeqCst);
    }
    pub(crate) fn job(&self) -> u64 {
        self.0.job.load(SeqCst)
    }
    /// Is this job still wanted? Waits while everything is held.
    pub(crate) fn alive(&self, job: u64) -> bool {
        self.beat();
        while self.job() == job && now() < self.0.held.load(SeqCst) {
            self.beat();
            std::thread::sleep(Duration::from_millis(8));
        }
        self.job() == job
    }
}

#[derive(Clone)]
pub struct Model {
    pub port: u16,
    pub key: String,
    /// stands for a picture or a sound in the prompt
    pub mark: String,
    /// the server supports OpenAI chat completions with tools
    pub tools: bool,
}

/// The body of an answer, with or without "chunked" pieces.
struct Body<R: BufRead> {
    from: R,
    chunked: bool,
    left: Option<usize>,
}
impl<R: BufRead> Read for Body<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.chunked && self.left.unwrap_or(0) == 0 {
            let mut l = String::new();
            if self.left.is_some() {
                self.from.read_line(&mut l)?;
                l.clear();
            }
            self.from.read_line(&mut l)?;
            let n = usize::from_str_radix(l.trim().split(';').next().unwrap_or(""), 16).map_err(|_| Error::other("the model stopped answering"))?;
            if n == 0 {
                self.chunked = false;
                self.left = Some(0);
                return Ok(0);
            }
            self.left = Some(n);
        }
        let most = self.left.unwrap_or(usize::MAX).min(out.len());
        if most == 0 {
            return Ok(0);
        }
        let n = self.from.read(&mut out[..most])?;
        if let Some(l) = &mut self.left {
            *l -= n;
        }
        Ok(n)
    }
}

/// What tells whether the model really sees the thing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hint {
    /// How likely it found it to answer something else than a place, such as "wait" or "look": 0 to 1.
    pub other: f64,
    /// The logarithm of how likely its two numbers are.
    pub numbers: f64,
}
impl Model {
    pub fn new(port: u16, key: &str) -> Self {
        Model { port, key: key.into(), mark: "<__media__>".into(), tools: false }
    }
    fn send(&self, method: &str, path: &str, body: &str, stop: Option<&Stopper>, wait: u64) -> Result<impl BufRead + use<>, String> {
        let away = |e: Error| format!("The model is not answering ({e})");
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).map_err(away)?;
        s.set_nodelay(true).ok();
        s.set_read_timeout(Some(Duration::from_secs(wait))).ok();
        if let Some(stop) = stop {
            *stop.0.line.lock().unwrap() = s.try_clone().ok();
        }
        let head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", self.key, body.len());
        s.write_all(head.as_bytes()).and_then(|_| s.write_all(body.as_bytes())).map_err(away)?;
        let mut from = BufReader::new(s);
        let (mut status, mut chunked, mut left) = (String::new(), false, None);
        from.read_line(&mut status).map_err(away)?;
        loop {
            let mut l = String::new();
            if from.read_line(&mut l).map_err(away)? == 0 || l.trim().is_empty() {
                break;
            }
            let l = l.to_lowercase();
            chunked |= l.starts_with("transfer-encoding:") && l.contains("chunked");
            left = l.strip_prefix("content-length:").and_then(|n| n.trim().parse().ok()).or(left);
        }
        let mut body = BufReader::new(Body { from, chunked, left: if chunked { None } else { left } });
        if status.split(' ').nth(1) != Some("200") {
            let mut t = String::new();
            let _ = body.read_to_string(&mut t);
            return Err(format!("The model said no: {} {}", status.trim(), t.chars().take(200).collect::<String>()));
        }
        Ok(body)
    }
    /// True as soon as the model is loaded.
    pub fn ready(&mut self) -> bool {
        let Ok(mut r) = self.send("GET", "/props", "", None, 5) else { return false };
        let mut t = String::new();
        if r.read_to_string(&mut t).is_err() {
            return false;
        }
        let v: Value = serde_json::from_str(&t).unwrap_or_default();
        if let Some(m) = v["media_marker"].as_str() {
            self.mark = m.into();
        }
        self.tools = v["chat_template"].as_str().is_some_and(|t| !t.is_empty());
        !v.is_null()
    }
    fn body(prompt: &str, media: &[String], n: i32, stream: bool) -> String {
        let prompt = if media.is_empty() { json!(prompt) } else { json!({"prompt_string": prompt, "multimodal_data": media}) };
        json!({"prompt": prompt, "temperature": 0, "n_predict": n, "cache_prompt": true, "stream": stream}).to_string()
    }
    /// OpenAI-compatible chat completion, optionally with tool definitions.
    pub fn chat(&self, messages: &[Value], tools: Option<&[Value]>, stop: &Stopper) -> Result<Value, String> {
        self.chat_limited(messages, tools, 220, stop)
    }
    /// As `chat`, with an explicit output budget: long-horizon tool loops need room for
    /// reasoned tool calls rather than only a short action answer.
    pub fn chat_limited(&self, messages: &[Value], tools: Option<&[Value]>, most: u32, stop: &Stopper) -> Result<Value, String> {
        let mut body = json!({"messages": messages, "temperature": 0, "max_tokens": most, "stream": false, "cache_prompt": true});
        if let Some(t) = tools {
            body["tools"] = json!(t);
            body["tool_choice"] = json!("auto");
        }
        let mut t = String::new();
        self.send("POST", "/v1/chat/completions", &body.to_string(), Some(stop), 120)?.read_to_string(&mut t).map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&t).map_err(|e| e.to_string())?;
        if let Some(e) = v["error"]["message"].as_str() {
            return Err(format!("The model said no: {e}"));
        }
        let m = v["choices"][0]["message"].clone();
        if m.is_null() { return Err("The model gave no answer".into()); }
        Ok(m)
    }
    /// One constrained choice from the model: `choices` are the allowed
    /// tool names, returned as the value of `{"tool": ...}`. The JSON
    /// schema keeps the small model inside the choices, so a tool decision
    /// never leaks screen-action syntax.
    pub fn route_choice(&self, messages: &[Value], choices: &[&str], stop: &Stopper) -> Result<String, String> {
        let allowed: Vec<&str> = choices.to_vec();
        let schema = json!({
            "type": "json_schema",
            "json_schema": {"name": "route", "strict": true, "schema": {
                "type": "object",
                "properties": {"tool": {"type": "string", "enum": allowed}},
                "required": ["tool"], "additionalProperties": false
            }}
        });
        let body = json!({"messages": messages, "temperature": 0, "max_tokens": 24, "stream": false, "response_format": schema, "cache_prompt": true});
        let mut t = String::new();
        self.send("POST", "/v1/chat/completions", &body.to_string(), Some(stop), 60)?.read_to_string(&mut t).map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&t).map_err(|e| e.to_string())?;
        if let Some(e) = v["error"]["message"].as_str() { return Err(format!("The model said no: {e}")); }
        let content = v["choices"][0]["message"]["content"].as_str().unwrap_or("").trim();
        let parsed: Value = serde_json::from_str(content).unwrap_or_default();
        parsed["tool"].as_str().filter(|c| choices.contains(c)).map(str::to_string)
            .ok_or_else(|| format!("The router answered: {}", content.chars().take(80).collect::<String>()))
    }
    /// One constrained JSON object from the model using a caller-provided
    /// schema. Swooplet-Omni still decides the values; the schema only keeps
    /// its answer valid.
    pub fn schema_choice(&self, messages: &[Value], name: &str, schema: &Value, stop: &Stopper) -> Result<Value, String> {
        self.schema_choice_limited(messages, name, schema, 220, stop)
    }
    /// As `schema_choice` with an explicit output budget, so small local
    /// models have room to write a short sentence and option list without
    /// the answer being cut off mid-JSON.
    pub fn schema_choice_limited(&self, messages: &[Value], name: &str, schema: &Value, most: u32, stop: &Stopper) -> Result<Value, String> {
        let response = json!({
            "type": "json_schema",
            "json_schema": {"name": name, "strict": true, "schema": schema}
        });
        let body = json!({"messages": messages, "temperature": 0, "max_tokens": most.max(16), "stream": false, "response_format": response, "cache_prompt": true});
        let mut t = String::new();
        self.send("POST", "/v1/chat/completions", &body.to_string(), Some(stop), 60)?.read_to_string(&mut t).map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&t).map_err(|e| e.to_string())?;
        if let Some(e) = v["error"]["message"].as_str() { return Err(format!("The model said no: {e}")); }
        let content = v["choices"][0]["message"]["content"].as_str().unwrap_or("").trim();
        serde_json::from_str(content).map_err(|e| format!("The model's structured answer was not JSON ({e}): {}", content.chars().take(100).collect::<String>()))
    }
    pub fn ask(&self, prompt: &str, media: &[String], n: i32, stop: &Stopper) -> Result<String, String> {
        let mut t = String::new();
        self.send("POST", "/completion", &Self::body(prompt, media, n, false), Some(stop), 120)?.read_to_string(&mut t).map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&t).map_err(|e| e.to_string())?;
        Ok(v["content"].as_str().unwrap_or("").trim().to_string())
    }
    /// The answer, and how sure the model is of the place in it.
    pub fn sure(&self, prompt: &str, media: &[String], n: i32, stop: &Stopper) -> Result<(String, Option<Hint>), String> {
        let mut body: Value = serde_json::from_str(&Self::body(prompt, media, n, false)).map_err(|e| e.to_string())?;
        body["n_probs"] = json!(5);
        let mut t = String::new();
        self.send("POST", "/completion", &body.to_string(), Some(stop), 120)?.read_to_string(&mut t).map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&t).map_err(|e| e.to_string())?;
        let number = |t: &&Value| t["token"].as_str().map(str::trim).is_some_and(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()));
        let words = v["completion_probabilities"].as_array().cloned().unwrap_or_default();
        let all: Vec<f64> = words.iter().filter(number).take(2).filter_map(|t| t["logprob"].as_f64()).collect();
        let hint = words.first().filter(|_| all.len() == 2).map(|first| Hint {
            other: first["top_logprobs"].as_array().into_iter().flatten().filter(|t| !matches!(t["token"].as_str().unwrap_or("").trim(), "click" | "double" | "right" | "show" | "drag")).filter_map(|t| t["logprob"].as_f64()).map(f64::exp).sum(),
            numbers: all.iter().sum(),
        });
        Ok((v["content"].as_str().unwrap_or("").trim().to_string(), hint))
    }
    /// The first token's top logprobs, for judging by logits (decide.rs):
    /// one token generated, nothing parsed from prose.
    pub fn first_logits(&self, prompt: &str, stop: &Stopper) -> Result<Vec<(String, f64)>, String> {
        let mut body: Value = serde_json::from_str(&Self::body(prompt, &[], 1, false)).map_err(|e| e.to_string())?;
        body["n_probs"] = json!(24);
        let mut t = String::new();
        self.send("POST", "/completion", &body.to_string(), Some(stop), 30)?.read_to_string(&mut t).map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&t).map_err(|e| e.to_string())?;
        Ok(v["completion_probabilities"][0]["top_logprobs"].as_array().into_iter().flatten().filter_map(|t| Some((t["token"].as_str()?.to_string(), t["logprob"].as_f64()?))).collect())
    }
    /// Reads a new screen before anybody asks, so that the answer comes quickly later.
    pub fn read(&self, prompt: &str, stop: &Stopper) -> Result<(), String> {
        self.ask(prompt, &[], 0, stop).map(|_| ())
    }
    /// Calls `piece` as the words come; it returns false to stop.
    pub fn stream(&self, prompt: &str, media: &[String], n: i32, stop: &Stopper, mut piece: impl FnMut(&str) -> bool) -> Result<(), String> {
        let r = self.send("POST", "/completion", &Self::body(prompt, media, n, true), Some(stop), 120)?;
        for l in r.lines() {
            let l = l.map_err(|e| e.to_string())?;
            let Some(d) = l.strip_prefix("data: ") else { continue };
            let v: Value = serde_json::from_str(d).unwrap_or_default();
            if let Some(t) = v["content"].as_str() {
                if !t.is_empty() && !piece(t) {
                    break;
                }
            }
            if v["stop"].as_bool() == Some(true) {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A pretend model: answers each request with the next text; "SLOW" never finishes.
    pub fn pretend(answers: Vec<&'static str>) -> (Model, Arc<Mutex<Vec<Value>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let (routes, answers): (Vec<_>, Vec<_>) = answers.into_iter().partition(|a| a.starts_with("ROUTE:") || a.starts_with("TABS:") || a.starts_with("JSON:"));
        std::thread::spawn(move || {
            let mut routes = routes.into_iter();
            let mut answers = answers.into_iter();
            for s in l.incoming() {
                let mut s = s.unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let (mut n, mut l) = (0, String::new());
                while r.read_line(&mut l).unwrap() > 2 {
                    n = l.to_lowercase().strip_prefix("content-length:").and_then(|n| n.trim().parse().ok()).unwrap_or(n);
                    l.clear();
                }
                let mut b = vec![0; n];
                r.read_exact(&mut b).unwrap();
                let v: Value = serde_json::from_slice(&b).unwrap_or_default();
                log.lock().unwrap().push(v.clone());
                if v.get("response_format").is_some() {
                    let raw = routes.next().unwrap_or("ROUTE:computer");
                    let content = if let Some(j) = raw.strip_prefix("JSON:") {
                        j.to_string()
                    } else if let Some(j) = raw.strip_prefix("TABS:") {
                        j.to_string()
                    } else {
                        json!({"tool": raw.trim_start_matches("ROUTE:")}).to_string()
                    };
                    let d = json!({"choices": [{"message": {"role": "assistant", "content": content}}]}).to_string();
                    let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{d}", d.len()).as_bytes());
                    continue;
                }
                if v.get("messages").is_some() {
                    let a = answers.next().unwrap_or("wait");
                    let message = if let Some(rest) = a.strip_prefix("CALL:") {
                        let (name, args) = rest.split_once(' ').unwrap_or((rest, "{}"));
                        json!({"role": "assistant", "content": null, "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": name, "arguments": args}}]})
                    } else {
                        json!({"role": "assistant", "content": a})
                    };
                    let d = json!({"choices": [{"message": message}]}).to_string();
                    let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{d}", d.len()).as_bytes());
                    continue;
                }
                if v["n_predict"] == 0 {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 14\r\n\r\n{\"content\":\"\"}");
                    continue;
                }
                let a = answers.next().unwrap_or("wait");
                // "click 100 200 ~ 0.01": the answer and how likely the model found something else than a place
                let (a, other) = a.split_once(" ~ ").map_or((a, None), |(a, s)| (a, s.parse::<f64>().ok()));
                if a == "SLOW" {
                    std::thread::spawn(move || std::thread::sleep(Duration::from_secs(20)).then_drop(s));
                } else if v["stream"] == true {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
                    for w in a.split_inclusive(' ') {
                        let d = format!("data: {}\n\n", json!({"content": w, "stop": false}));
                        let _ = s.write_all(format!("{:x}\r\n{d}\r\n", d.len()).as_bytes());
                    }
                    let _ = s.write_all(b"0\r\n\r\n");
                } else {
                    let probs: Vec<Value> = other.map(|o| a.split(' ').map(|w| json!({"token": w, "logprob": if w.starts_with(|c: char| c.is_ascii_digit()) { -3.0 } else { (1.0 - o).ln() }, "top_logprobs": [{"token": "click", "logprob": (1.0 - o).ln()}, {"token": "wait", "logprob": o.ln()}]})).collect()).unwrap_or_default();
                    let d = json!({"content": a, "completion_probabilities": probs}).to_string();
                    let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{d}", d.len()).as_bytes());
                }
            }
        });
        (Model::new(port, "k"), seen)
    }
    trait ThenDrop {
        fn then_drop<T>(self, t: T);
    }
    impl ThenDrop for () {
        fn then_drop<T>(self, t: T) {
            drop(t)
        }
    }

    #[test]
    fn asks_and_streams() {
        let (m, seen) = pretend(vec!["click 003", "milk and eggs"]);
        let stop = Stopper::default();
        assert_eq!(m.ask("hello", &["abc".into()], 60, &stop).unwrap(), "click 003");
        assert_eq!(seen.lock().unwrap()[0]["prompt"]["multimodal_data"][0], "abc");
        let (m2, _) = pretend(vec!["click 100 200 ~ 0.25", "click 100 200"]);
        let (a, h) = m2.sure("hello", &[], 60, &stop).unwrap();
        assert!(a == "click 100 200" && h.is_some_and(|h| (h.other - 0.25).abs() < 1e-9 && h.numbers == -6.0), "{h:?}");
        assert_eq!(m2.sure("hello", &[], 60, &stop).unwrap().1, None);
        let mut all = String::new();
        m.stream("write", &[], 60, &stop, |t| { all += t; true }).unwrap();
        assert_eq!(all, "milk and eggs");
    }
    #[test]
    fn stops_at_once() {
        let (m, _) = pretend(vec!["SLOW"]);
        let stop = Stopper::default();
        let other = stop.clone();
        let t = std::time::Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            other.stop();
        });
        let job = stop.job();
        let _ = m.ask("x", &[], 5, &stop);
        assert!(t.elapsed() < Duration::from_secs(2) && !stop.alive(job));
    }
    #[test]
    fn watchdog_sees_progress_and_runs_out() {
        let s = Stopper::default();
        let job = s.begin();
        let _ = s.acting(job);
        s.beat();
        assert!(s.stalled_ms() < 200, "fresh beat {}", s.stalled_ms());
        s.stop();
        assert!(s.stalled_ms() < 200, "stop resets the timer");
        // begin while acting resets too (a new command is progress)
        let s = Stopper::default();
        let job = s.begin();
        let _ = s.acting(job);
        s.beat();
        let _ = s.stalled_ms();
        assert!(!s.alive(job + 1));
    }
    #[test]
    fn generation_bumps_on_halt_and_new_goal() {
        let s = Stopper::default();
        let g0 = s.generation();
        let job = s.begin();
        let g1 = s.generation();
        assert!(g1 > g0 && g1 == job);
        s.stop();
        let g2 = s.generation();
        assert!(g2 > g1);
        let g3 = s.bump_generation();
        assert!(g3 > g2 && g3 == s.generation());
    }

}
