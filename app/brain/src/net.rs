//! Talks to the model. It runs in llama-server on this computer, so nothing leaves the machine.
//! A tiny HTTP client on purpose: closing the connection is how a running answer is stopped at once.
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Error, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const IDLE: u8 = 0;
const THINKING: u8 = 1;
const ACTING: u8 = 2;

fn now() -> u64 {
    static FROM: OnceLock<Instant> = OnceLock::new();
    FROM.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Lightweight per-model request timing counters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallMetrics {
    pub calls: u64,
    pub failures: u64,
    pub total_us: u64,
    pub last_us: u64,
}

impl CallMetrics {
    pub fn average_us(&self) -> u64 {
        if self.calls == 0 { 0 } else { self.total_us / self.calls }
    }

    pub fn record(&mut self, elapsed: Duration, ok: bool) {
        let us = elapsed.as_micros().min(u64::MAX as u128) as u64;
        self.calls = self.calls.saturating_add(1);
        if !ok {
            self.failures = self.failures.saturating_add(1);
        }
        self.total_us = self.total_us.saturating_add(us);
        self.last_us = us;
    }

    pub fn to_json(&self) -> Value {
        json!({
            "calls": self.calls,
            "failures": self.failures,
            "total_us": self.total_us,
            "last_us": self.last_us,
            "avg_us": self.average_us(),
        })
    }
}

fn local_metrics() -> &'static Mutex<HashMap<u16, CallMetrics>> {
    static METRICS: OnceLock<Mutex<HashMap<u16, CallMetrics>>> = OnceLock::new();
    METRICS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn record_local(port: u16, elapsed: Duration, ok: bool) {
    let mut map = local_metrics().lock().unwrap_or_else(|e| e.into_inner());
    map.entry(port).or_default().record(elapsed, ok);
}

const MAX_IDLE_PER_PORT: usize = 2;
const IDLE_MAX_AGE: Duration = Duration::from_secs(30);

struct IdleConnection {
    stream: TcpStream,
    since: Instant,
}

fn idle_pool() -> &'static Mutex<HashMap<u16, Vec<IdleConnection>>> {
    static POOL: OnceLock<Mutex<HashMap<u16, Vec<IdleConnection>>>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(HashMap::new()))
}

fn connection_is_idle(stream: &TcpStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return false;
    }
    let mut probe = [0u8; 1];
    let idle = matches!(stream.peek(&mut probe), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
    let _ = stream.set_nonblocking(false);
    idle
}

fn take_idle(port: u16) -> Option<TcpStream> {
    let mut map = idle_pool().lock().unwrap_or_else(|e| e.into_inner());
    let list = map.get_mut(&port)?;
    let now = Instant::now();
    while let Some(idle) = list.pop() {
        if now.duration_since(idle.since) <= IDLE_MAX_AGE && connection_is_idle(&idle.stream) {
            return Some(idle.stream);
        }
    }
    None
}

fn return_idle(port: u16, stream: TcpStream) {
    if !connection_is_idle(&stream) {
        return;
    }
    let mut map = idle_pool().lock().unwrap_or_else(|e| e.into_inner());
    let list = map.entry(port).or_default();
    if list.len() >= MAX_IDLE_PER_PORT {
        list.remove(0);
    }
    list.push(IdleConnection { stream, since: Instant::now() });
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
    /// after a few seconds, so a noise can't block anything. Covers both thinking and acting jobs; an idle app has nothing to hold.
    pub fn hold(&self) {
        if self.active() {
            self.0.held.store(now() + 5000, SeqCst);
        }
    }
    pub fn go_on(&self) {
        self.0.held.store(0, SeqCst);
    }
    /// A task is thinking or acting right now (not merely speaking its answer).
    pub fn active(&self) -> bool {
        self.0.phase.load(SeqCst) != IDLE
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
        self.go_on();
        self.0.phase.store(IDLE, SeqCst);
    }
    /// Changes with every `stop` and every new job.
    pub fn job(&self) -> u64 {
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

/// For `write_down`. The last sentence made it keep names from other languages
/// in their own letters more often; names that it does not know still come out
/// as they sound. Names on the computer, or its own name, in here made it
/// answer with actions instead.
const WRITE_DOWN: &str = "You write down what a person says, word for word, in the language they speak. Write only their words. Never answer, translate or explain. Write names from other languages in their own letters.";
/// For `to_english`. Asked without examples, the model answered some sentences
/// with actions ("click 012"). They only show the task: each is in another
/// language and script, one mixes two, and one needs nothing.
const TO_ENGLISH: &str = "You get what a person asks their computer to do. First say whether the request is in English already: a name, a borrowed word or a quoted text in it does not change that. If it is not, or only in part, give the whole request in English, word for word, with nothing left out. Apps and websites, also their nicknames, get their English names. Never answer the request.";
const TO_ENGLISH_LIKE: [(&str, &str); 4] = [
    ("apri la posta e cerca la fattura di marzo", "Open the mail and search for the invoice from March."),
    ("open the café page and scroll down", ""),
    ("ईमेल खोलो और last message पढ़ो", "Open the email and read the last message."),
    ("اكتب رسالة إلى أمي أنني سأتأخر", "Write a message to Mom that I will be late."),
];
/// For `steps_as_said`.
const STEPS_AS_SAID: &str = "You get what a person said, and the steps that are done for it, in English. Write each step again in the language of the person's own words, using their words where they fit. Keep the order and the number of steps. Never add, answer or explain anything. Answer with a JSON list of strings.";
#[derive(Clone)]
pub struct Model {
    pub port: u16,
    pub key: String,
    /// stands for a picture or a sound in the prompt
    pub mark: String,
    /// the server supports OpenAI chat completions with tools
    pub tools: bool,
    /// how many choices of an action are being made right now
    choosing: Arc<AtomicUsize>,
    /// a long question that is being answered, but can be asked again later
    patient: Arc<Mutex<Option<(Stopper, Arc<AtomicBool>)>>>,
    /// how many questions the model has now, without a quiet one
    open: Arc<AtomicUsize>,
    /// the quiet question that is being answered: every other one breaks it off
    quiet: Arc<Mutex<Option<Stopper>>>,
    /// this one asks the quiet question
    quietly: bool,
}
/// A question that the model has, until its answer was read.
struct Open(Arc<AtomicUsize>);
impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}
/// While one of these exists, an action is being chosen. It takes a few short
/// questions, and the model answers one thing at a time.
pub struct Choosing(Arc<AtomicUsize>);
impl Drop for Choosing {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}
impl Model {
    pub fn choosing(&self) -> Choosing {
        self.choosing.fetch_add(1, SeqCst);
        if let Some((stop, aside)) = self.patient.lock().unwrap_or_else(|e| e.into_inner()).take() {
            aside.store(true, SeqCst);
            stop.stop();
        }
        Choosing(self.choosing.clone())
    }
    /// Asks a long question that nobody waits for. It steps aside for the
    /// choice of an action, twice at most, and is then asked again. None when
    /// `stop` came for another reason.
    pub fn patiently<T>(&self, most: Duration, stop: &Stopper, ask: impl Fn() -> Option<T>) -> Option<T> {
        for again in (0..3).rev() {
            if !self.after_choosing(most, stop) {
                return None;
            }
            let aside = Arc::new(AtomicBool::new(false));
            let place = || self.patient.lock().unwrap_or_else(|e| e.into_inner());
            if again > 0 {
                *place() = Some((stop.clone(), aside.clone()));
            }
            let answer = ask();
            place().take();
            if answer.is_some() || !aside.load(SeqCst) {
                return answer;
            }
        }
        None
    }
    /// For long questions that nobody waits for: lets an action be chosen
    /// first, `most` long. False when `stop` came meanwhile.
    pub fn after_choosing(&self, most: Duration, stop: &Stopper) -> bool {
        let (until, job) = (Instant::now() + most, stop.job());
        while self.choosing.load(SeqCst) > 0 && Instant::now() < until && stop.job() == job {
            std::thread::sleep(Duration::from_millis(5));
        }
        stop.job() == job
    }
}

/// Reads one CRLF line from a socket with a short read timeout, checking for a stop meanwhile.
/// A blocking read on Windows is not woken by shutdown() from another thread, so we poll.
fn read_line_poll(from: &mut BufReader<TcpStream>, stop: Option<&Stopper>, job: u64, wait: Duration) -> std::io::Result<Option<String>> {
    let mut out: Vec<u8> = Vec::new();
    let started = Instant::now();
    loop {
        if let Some(s) = stop {
            if s.job() != job {
                return Err(Error::new(std::io::ErrorKind::ConnectionAborted, "stopped"));
            }
        }
        match from.fill_buf() {
            Ok([]) => {
                return if out.is_empty() { Ok(None) } else { Ok(Some(String::from_utf8_lossy(&out).into_owned())) };
            }
            Ok(buf) => {
                if let Some(i) = buf.iter().position(|&b| b == b'\n') {
                    out.extend_from_slice(&buf[..=i]);
                    from.consume(i + 1);
                    return Ok(Some(String::from_utf8_lossy(&out).into_owned()));
                }
                let len = buf.len();
                out.extend_from_slice(buf);
                from.consume(len);
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                if started.elapsed() > wait {
                    return Err(e);
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// The body of an answer, with or without "chunked" pieces.
struct Body {
    from: BufReader<TcpStream>,
    chunked: bool,
    left: Option<usize>,
    finished: bool,
    stop: Option<Stopper>,
    job: u64,
    wait: Duration,
    idle: Instant,
}
impl Body {
    fn stopped(&self) -> bool {
        self.stop.as_ref().is_some_and(|s| s.job() != self.job)
    }
    fn read_line(&mut self) -> std::io::Result<Option<String>> {
        read_line_poll(&mut self.from, self.stop.as_ref(), self.job, self.wait)
    }
}
impl Read for Body {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.finished || out.is_empty() {
            return Ok(0);
        }
        if self.stopped() {
            return Err(Error::new(std::io::ErrorKind::ConnectionAborted, "stopped"));
        }
        if self.chunked && self.left.unwrap_or(0) == 0 {
            if self.left.is_some() {
                if self.read_line()?.is_none() {
                    return Err(Error::new(std::io::ErrorKind::UnexpectedEof, "the model stopped answering"));
                }
            }
            loop {
                let Some(l) = self.read_line()? else {
                    return Err(Error::new(std::io::ErrorKind::UnexpectedEof, "the model stopped answering"));
                };
                let n = usize::from_str_radix(l.trim().split(';').next().unwrap_or(""), 16).map_err(|_| Error::other("the model stopped answering"))?;
                if n == 0 {
                    loop {
                        match self.read_line()? {
                            None => break,
                            Some(trailer) if trailer.trim().is_empty() => break,
                            Some(_) => {}
                        }
                    }
                    self.chunked = false;
                    self.left = Some(0);
                    self.finished = true;
                    return Ok(0);
                }
                self.left = Some(n);
                break;
            }
        }
        let most = self.left.unwrap_or(usize::MAX).min(out.len());
        if most == 0 {
            if !self.chunked && self.left.is_some() {
                self.finished = true;
            }
            return Ok(0);
        }
        let n = loop {
            if self.stopped() {
                return Err(Error::new(std::io::ErrorKind::ConnectionAborted, "stopped"));
            }
            match self.from.read(&mut out[..most]) {
                Ok(n) => break n,
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                    if self.idle.elapsed() > self.wait {
                        return Err(e);
                    }
                }
                Err(e) => return Err(e),
            }
        };
        if n == 0 {
            if self.chunked || self.left.is_some() {
                return Err(Error::new(std::io::ErrorKind::UnexpectedEof, "the model stopped answering"));
            }
            self.finished = true;
            return Ok(0);
        }
        self.idle = Instant::now();
        if let Some(left) = &mut self.left {
            *left -= n;
            if *left == 0 && !self.chunked {
                self.finished = true;
            }
        }
        Ok(n)
    }
}

struct ExchangeError {
    message: String,
    retryable: bool,
}

/// A completed HTTP exchange whose connection returns to the pool when fully read.
struct Reply {
    reader: Option<BufReader<Body>>,
    port: u16,
    started: Instant,
    failed: bool,
    reusable: bool,
    open: Option<Open>,
}

impl Read for Reply {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let result = self.reader.as_mut().expect("reply reader").read(out);
        match result {
            Ok(n) => Ok(n),
            Err(e) => {
                self.failed = true;
                Err(e)
            }
        }
    }
}

impl BufRead for Reply {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        match self.reader.as_mut().expect("reply reader").fill_buf() {
            Ok(buf) => Ok(buf),
            Err(e) => {
                self.failed = true;
                Err(e)
            }
        }
    }

    fn consume(&mut self, amt: usize) {
        self.reader.as_mut().expect("reply reader").consume(amt);
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        record_local(self.port, self.started.elapsed(), !self.failed);
        let Some(reader) = self.reader.take() else { return };
        if !self.reusable || self.failed || !reader.buffer().is_empty() {
            return;
        }
        let body = reader.into_inner();
        if !body.finished || !body.from.buffer().is_empty() {
            return;
        }
        return_idle(self.port, body.from.into_inner());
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
        Model { port, key: key.into(), mark: "<__media__>".into(), tools: false, choosing: Arc::default(), patient: Arc::default(), open: Arc::default(), quiet: Arc::default(), quietly: false }
    }
    /// Request timing counters accumulated for this local model port.
    pub fn metrics(&self) -> CallMetrics {
        let map = local_metrics().lock().unwrap_or_else(|e| e.into_inner());
        map.get(&self.port).cloned().unwrap_or_default()
    }
    fn exchange(&self, mut s: TcpStream, pooled: bool, method: &str, path: &str, body: &str, stop: Option<&Stopper>, wait: u64, started: Instant) -> Result<Reply, ExchangeError> {
        let away = |e: Error| ExchangeError { message: format!("The model is not answering ({e})"), retryable: pooled };
        s.set_nodelay(true).ok();
        // A short poll interval; the full wait is enforced by read_line_poll and Body.
        s.set_read_timeout(Some(Duration::from_millis(150))).ok();
        let job = stop.map(Stopper::job).unwrap_or(0);
        if let Some(stop) = stop {
            *stop.0.line.lock().unwrap_or_else(|e| e.into_inner()) = s.try_clone().ok();
            // its stopper is new, so any other number means that it was broken off before it was asked
            if self.quietly && stop.job() != 0 {
                return Err(ExchangeError { message: "Something else came first".into(), retryable: false });
            }
        }
        let head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n", self.key, body.len());
        if let Err(e) = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body.as_bytes())) {
            return Err(away(e));
        }
        let mut from = BufReader::new(s);
        let header_wait = Duration::from_secs(wait);
        let status = match read_line_poll(&mut from, stop, job, header_wait) {
            Ok(Some(l)) if !l.trim().is_empty() => l,
            Ok(_) => return Err(ExchangeError { message: "The model is not answering (connection closed)".into(), retryable: pooled }),
            Err(e) => return Err(away(e)),
        };
        let (mut chunked, mut left, mut close, mut keep_alive_header) = (false, None, false, false);
        loop {
            match read_line_poll(&mut from, stop, job, header_wait) {
                Ok(None) => break,
                Ok(Some(l)) if l.trim().is_empty() => break,
                Ok(Some(l)) => {
                    let lower = l.to_lowercase();
                    chunked |= lower.starts_with("transfer-encoding:") && lower.contains("chunked");
                    if let Some(value) = lower.strip_prefix("connection:") {
                        for token in value.split(',') {
                            let token = token.trim();
                            close |= token == "close";
                            keep_alive_header |= token == "keep-alive";
                        }
                    }
                    left = lower.strip_prefix("content-length:").and_then(|n| n.trim().parse().ok()).or(left);
                }
                Err(e) => return Err(away(e)),
            }
        }
        let version = status.split_whitespace().next().unwrap_or("");
        let keep_alive = if version.eq_ignore_ascii_case("HTTP/1.1") { !close } else { keep_alive_header && !close };
        let status_ok = status.split_whitespace().nth(1) == Some("200");
        let mut body_reader = Body {
            from,
            chunked,
            left: if chunked { None } else { left },
            finished: !chunked && left == Some(0),
            stop: stop.cloned(),
            job,
            wait: Duration::from_secs(wait),
            idle: Instant::now(),
        };
        if !status_ok {
            let mut t = String::new();
            let _ = body_reader.read_to_string(&mut t);
            return Err(ExchangeError { message: format!("The model said no: {} {}", status.trim(), t.chars().take(200).collect::<String>()), retryable: false });
        }
        let reusable = keep_alive && (chunked || left.is_some());
        Ok(Reply { reader: Some(BufReader::new(body_reader)), port: self.port, started, failed: false, reusable, open: None })
    }
    fn send(&self, method: &str, path: &str, body: &str, stop: Option<&Stopper>, wait: u64) -> Result<impl BufRead + use<>, String> {
        let started = Instant::now();
        let job = stop.map(Stopper::job);
        let mut open = (!self.quietly).then(|| self.first());
        let mut last_error = String::new();
        for attempt in 0..2u8 {
            let (stream, pooled) = if attempt == 0 {
                match take_idle(self.port) {
                    Some(stream) => (stream, true),
                    None => match TcpStream::connect(("127.0.0.1", self.port)) {
                        Ok(stream) => (stream, false),
                        Err(e) => {
                            let message = format!("The model is not answering ({e})");
                            record_local(self.port, started.elapsed(), false);
                            return Err(message);
                        }
                    },
                }
            } else {
                match TcpStream::connect(("127.0.0.1", self.port)) {
                    Ok(stream) => (stream, false),
                    Err(e) => {
                        let message = format!("The model is not answering ({e})");
                        record_local(self.port, started.elapsed(), false);
                        return Err(message);
                    }
                }
            };
            match self.exchange(stream, pooled, method, path, body, stop, wait, started) {
                Ok(mut reply) => {
                    reply.open = open.take();
                    if std::env::var_os("SWOOPLET_CALLS").is_some() {
                        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
                        let v: Value = serde_json::from_str(body).unwrap_or_default();
                        let prompt = v["prompt"].as_str().or_else(|| v["prompt"]["prompt_string"].as_str()).unwrap_or(path);
                        let end: String = prompt.chars().rev().take(70).collect::<Vec<_>>().into_iter().rev().collect();
                        eprintln!("[call] {at} {} ms, {} letters, {} to say: {end:?}", started.elapsed().as_millis(), prompt.len(), v["n_predict"]);
                    }
                    return Ok(reply);
                }
                Err(err) if err.retryable && attempt == 0 => {
                    if let (Some(stop), Some(job)) = (stop, job) {
                        if !stop.alive(job) {
                            record_local(self.port, started.elapsed(), false);
                            return Err(err.message);
                        }
                    }
                    last_error = err.message;
                }
                Err(err) => {
                    record_local(self.port, started.elapsed(), false);
                    return Err(err.message);
                }
            }
        }
        record_local(self.port, started.elapsed(), false);
        Err(if last_error.is_empty() { "The model is not answering".into() } else { last_error })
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
    fn body_value(prompt: &str, media: &[String], n: i32, stream: bool) -> Value {
        let prompt = if media.is_empty() { json!(prompt) } else { json!({"prompt_string": prompt, "multimodal_data": media}) };
        json!({"prompt": prompt, "temperature": 0, "n_predict": n, "cache_prompt": true, "stream": stream})
    }
    fn body(prompt: &str, media: &[String], n: i32, stream: bool) -> String {
        Self::body_value(prompt, media, n, stream).to_string()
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
    /// The words of a sentence in any language, from its sound (WAV in base64).
    pub fn write_down(&self, wav: &str, stop: &Stopper) -> Result<String, String> {
        let prompt = format!("<|im_start|>system\n{WRITE_DOWN}<|im_end|>\n<|im_start|>user\n{}<|im_end|>\n<|im_start|>assistant\n<think></think>", self.mark);
        let w = self.ask(&prompt, &[wav.to_string()], 120, stop)?;
        Ok(w.trim().trim_matches(['"', '“', '”']).trim().to_string())
    }
    /// A request in any language, in English, for the parts of Swooplet that
    /// read English. None: it is English already, which the model tells with
    /// its first words, so nothing more is waited for.
    pub fn to_english(&self, said: &str, stop: &Stopper) -> Result<Option<String>, String> {
        let said = said.replace('\n', " ");
        let turn = |said: &str| format!("<|im_start|>user\nSaid: {said}<|im_end|>\n<|im_start|>assistant\n<think></think>");
        let mut prompt = format!("<|im_start|>system\n{TO_ENGLISH}<|im_end|>\n");
        for (said, text) in TO_ENGLISH_LIKE {
            prompt += &format!("{}{}<|im_end|>\n", turn(said), json!({"already_english": text.is_empty(), "text": text}));
        }
        let mut body = Self::body_value(&(prompt + &turn(&said)), &[], (64 + said.len() as i32).min(800), true);
        body["json_schema"] = json!({"type": "object", "properties": {"already_english": {"type": "boolean"}, "text": {"type": "string"}}, "required": ["already_english", "text"], "additionalProperties": false});
        let (mut t, mut same) = (String::new(), false);
        self.pieces(&body.to_string(), stop, 60, |w| {
            t += w;
            same = t.split_once(':').is_some_and(|(_, v)| v.trim_start().starts_with("true"));
            !same
        })?;
        if same {
            return Ok(None);
        }
        let v: Value = serde_json::from_str(t.trim()).map_err(|e| e.to_string())?;
        let text = v["text"].as_str().unwrap_or("").trim();
        if text.is_empty() { Err("The model gave no answer".into()) } else { Ok(Some(text.into())) }
    }
    /// Counts a question, and breaks off the quiet one: the model does one thing at a time.
    fn first(&self) -> Open {
        self.open.fetch_add(1, SeqCst);
        if let Some(q) = self.quiet.lock().unwrap_or_else(|e| e.into_inner()).take() {
            q.stop();
        }
        Open(self.open.clone())
    }
    /// A question that must never be in the way. It is only asked when the
    /// model has nothing else to do, and any other question breaks it off.
    /// None: it was not asked, or broken off.
    fn when_idle<T>(&self, ask: impl FnOnce(&Model, &Stopper) -> T) -> Option<T> {
        let stop = Stopper::default();
        {
            let mut quiet = self.quiet.lock().unwrap_or_else(|e| e.into_inner());
            if self.open.load(SeqCst) > 0 || self.choosing.load(SeqCst) > 0 || quiet.is_some() {
                return None;
            }
            *quiet = Some(stop.clone());
        }
        let answer = ask(&Model { quietly: true, ..self.clone() }, &stop);
        let mut quiet = self.quiet.lock().unwrap_or_else(|e| e.into_inner());
        if stop.job() != 0 {
            return None; // `quiet` may be a newer one by now
        }
        quiet.take();
        Some(answer)
    }
    /// The steps of a request in the language it was said in, for the person
    /// to read. `said`: their own words, which show the language. Only asked
    /// when the model is idle. None: it was not; Some(None): the answer is no
    /// use. A step that came back unchanged is empty.
    pub fn steps_as_said(&self, said: &str, steps: &[String]) -> Option<Option<Vec<String>>> {
        let ask = json!({"said": said, "steps": steps});
        let prompt = format!("<|im_start|>system\n{STEPS_AS_SAID}<|im_end|>\n<|im_start|>user\n{ask}<|im_end|>\n<|im_start|>assistant\n<think></think>");
        self.when_idle(|m, stop| {
            // word by word: the server notices a hang-up at the next word
            let mut body = Self::body_value(&prompt, &[], (32 + 32 * steps.len() as i32).min(800), true);
            body["json_schema"] = json!({"type": "array", "items": {"type": "string"}, "minItems": steps.len(), "maxItems": steps.len()});
            let mut t = String::new();
            m.pieces(&body.to_string(), stop, 30, |w| {
                t += w;
                stop.job() == 0
            }).ok()?;
            let all: Vec<String> = serde_json::from_str(t.trim()).ok()?;
            if all.len() != steps.len() {
                return None;
            }
            let all: Vec<String> = all.iter().zip(steps).map(|(a, b)| if a.trim().to_lowercase() == b.trim().to_lowercase() { String::new() } else { a.trim().to_string() }).collect();
            all.iter().any(|a| !a.is_empty()).then_some(all)
        })
    }
    /// The answer, and how sure the model is of the place in it.
    pub fn sure(&self, prompt: &str, media: &[String], n: i32, stop: &Stopper) -> Result<(String, Option<Hint>), String> {
        let mut body = Self::body_value(prompt, media, n, false);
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
    /// An answer that has to follow a grammar, so that it can only be one of
    /// the things that make sense here.
    pub fn ask_within(&self, prompt: &str, grammar: &str, n: i32, stop: &Stopper) -> Result<String, String> {
        self.ask_within_leaning(prompt, grammar, n, &[], 0.0, stop)
    }
    /// The same, with some pieces of the answer made likelier (or less).
    pub fn ask_within_leaning(&self, prompt: &str, grammar: &str, n: i32, to: &[&str], by: f64, stop: &Stopper) -> Result<String, String> {
        // Word by word, although it is used as a whole: the server notices a
        // hang-up at the next word. Otherwise it looks once a second, and goes
        // on with an answer that nobody wants any more.
        let mut body = Self::body_value(prompt, &[], n, true);
        body["grammar"] = json!(grammar);
        if !to.is_empty() {
            body["logit_bias"] = to.iter().map(|t| json!([t, by])).collect();
        }
        let mut t = String::new();
        self.pieces(&body.to_string(), stop, 30, |w| {
            t.push_str(w);
            true
        })?;
        Ok(t.trim().to_string())
    }
    /// The first token's top logprobs, for judging by logits (decide.rs):
    /// one token generated, nothing parsed from prose.
    pub fn first_logits(&self, prompt: &str, stop: &Stopper) -> Result<Vec<(String, f64)>, String> {
        let mut body = Self::body_value(prompt, &[], 1, false);
        // "yes" and "no" can both be far down; the limits in `judge` were measured with 60
        body["n_probs"] = json!(60);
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
    pub fn stream(&self, prompt: &str, media: &[String], n: i32, stop: &Stopper, piece: impl FnMut(&str) -> bool) -> Result<(), String> {
        self.pieces(&Self::body(prompt, media, n, true), stop, 120, piece)
    }
    fn pieces(&self, body: &str, stop: &Stopper, wait: u64, mut piece: impl FnMut(&str) -> bool) -> Result<(), String> {
        let r = self.send("POST", "/completion", body, Some(stop), wait)?;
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
        let (only, answers): (Vec<_>, Vec<_>) = answers.into_iter().partition(|a| a.starts_with("ONLY:"));
        let only = Mutex::new(only);
        let (routes, answers): (Vec<_>, Vec<_>) = answers.into_iter().partition(|a| a.starts_with("ROUTE:") || a.starts_with("TABS:") || a.starts_with("JSON:"));
        std::thread::spawn(move || {
            let mut routes = routes.into_iter();
            let mut answers = answers.into_iter();
            for s in l.incoming() {
                let mut s = s.unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let (mut n, mut l) = (0, String::new());
                while r.read_line(&mut l).unwrap_or(0) > 2 {
                    n = l.to_lowercase().strip_prefix("content-length:").and_then(|n| n.trim().parse().ok()).unwrap_or(n);
                    l.clear();
                }
                let mut b = vec![0; n];
                if r.read_exact(&mut b).is_err() {
                    continue; // hung up before it was asked
                }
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
                if v.get("grammar").is_some() {
                    // answered only where a test says so, with "ONLY:..."
                    let mut rest = only.lock().unwrap();
                    let a = if rest.is_empty() { "" } else { rest.remove(0) };
                    let d = format!("data: {}\n\n", json!({"content": a.trim_start_matches("ONLY:"), "stop": true}));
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
                    let probs: Vec<Value> = other.map(|o| a.split(' ').map(|w| json!({"token": w, "logprob": if w.starts_with(|c: char| c.is_ascii_digit()) { -3.0 } else { (1.0 - o).ln() }, "top_logprobs": [{"token": a.split(' ').next(), "logprob": (1.0 - o).ln()}, {"token": "wait", "logprob": o.ln()}]})).collect()).unwrap_or_default();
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
    fn reuses_keep_alive_connection_and_records_metrics() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server_accepts = accepts.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                server_accepts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut writer = match stream.try_clone() {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                let mut reader = BufReader::new(stream);
                loop {
                    let mut request_line = String::new();
                    match reader.read_line(&mut request_line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    if request_line.trim().is_empty() {
                        continue;
                    }
                    let (mut n, mut keep) = (0usize, true);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                            break;
                        }
                        let lower = line.to_lowercase();
                        if let Some(v) = lower.strip_prefix("content-length:") {
                            n = v.trim().parse().unwrap_or(0);
                        }
                        if let Some(v) = lower.strip_prefix("connection:") {
                            keep = !v.contains("close");
                        }
                    }
                    let mut body = vec![0; n];
                    if n > 0 && reader.read_exact(&mut body).is_err() {
                        break;
                    }
                    let response = json!({"content": "ok"}).to_string();
                    let connection = if keep { "keep-alive" } else { "close" };
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: {connection}\r\n\r\n", response.len());
                    if writer.write_all(head.as_bytes()).and_then(|_| writer.write_all(response.as_bytes())).is_err() {
                        break;
                    }
                    if !keep {
                        break;
                    }
                }
            }
        });
        let model = Model::new(port, "k");
        let stop = Stopper::default();
        let before = model.metrics();
        assert_eq!(model.ask("first", &[], 8, &stop).unwrap(), "ok");
        assert_eq!(model.ask("second", &[], 8, &stop).unwrap(), "ok");
        let after = model.metrics();
        assert_eq!(accepts.load(std::sync::atomic::Ordering::SeqCst), 1, "second request should reuse the pooled connection");
        assert_eq!(after.calls, before.calls + 2);
        assert_eq!(after.failures, before.failures);
        assert_eq!(after.to_json()["calls"].as_u64(), Some(after.calls));
    }

    #[test]
    fn retries_when_a_pooled_connection_was_closed() {
        let (m, _) = pretend(vec!["first", "second"]);
        let stop = Stopper::default();
        assert_eq!(m.ask("a", &[], 8, &stop).unwrap(), "first");
        assert_eq!(m.ask("b", &[], 8, &stop).unwrap(), "second");
    }

    #[test]
    fn schema_calls_keep_cache_prompt_and_stable_body() {
        let (m, seen) = pretend(vec!["JSON:{\"ok\":true}", "JSON:{\"ok\":true}"]);
        let stop = Stopper::default();
        let schema = json!({"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]});
        let messages = vec![json!({"role":"user","content":"probe"})];
        assert_eq!(m.schema_choice(&messages, "probe", &schema, &stop).unwrap()["ok"], true);
        assert_eq!(m.schema_choice(&messages, "probe", &schema, &stop).unwrap()["ok"], true);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0], seen[1]);
        assert_eq!(seen[0]["cache_prompt"], true);
        assert_eq!(seen[0]["response_format"]["json_schema"]["name"], "probe");
    }

    #[test]
    fn call_metrics_track_average_and_failures() {
        let mut metrics = CallMetrics::default();
        metrics.record(Duration::from_micros(20), true);
        metrics.record(Duration::from_micros(60), false);
        assert_eq!((metrics.calls, metrics.failures, metrics.total_us, metrics.last_us, metrics.average_us()), (2, 1, 80, 60, 40));
        assert_eq!(metrics.to_json()["avg_us"], 40);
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
    #[test]
    fn a_long_question_lets_an_action_be_chosen_first() {
        let (m, stop) = (Model::new(1, "k"), Stopper::default());
        let turn = m.clone().choosing();
        let t = Instant::now();
        assert!(m.after_choosing(Duration::from_millis(60), &stop));
        assert!(t.elapsed() >= Duration::from_millis(60), "it waits, but not for ever");
        let (other, halt) = (m.clone(), stop.clone());
        let waiting = std::thread::spawn(move || other.after_choosing(Duration::from_secs(5), &halt));
        std::thread::sleep(Duration::from_millis(20));
        stop.stop();
        assert!(!waiting.join().unwrap(), "stopped while it waited");
        drop(turn);
        let t = Instant::now();
        assert!(m.after_choosing(Duration::from_secs(5), &stop));
        assert!(t.elapsed() < Duration::from_secs(1));
    }
    #[test]
    fn the_model_tells_whether_a_request_is_english() {
        let (m, seen) = pretend(vec![r#"{"already_english": false, "text": "Open YouTube and search for a piano lesson."}"#, r#"{"already_english": true, "text": ""}"#, r#"{"already_english": false, "text": "#]);
        let stop = Stopper::default();
        // plain Latin letters say nothing about the language, and an accent does not either
        assert_eq!(m.to_english("apri YouTube e cerca una lezione di piano", &stop), Ok(Some("Open YouTube and search for a piano lesson.".into())));
        assert_eq!(m.to_english("open the café page", &stop), Ok(None));
        assert!(m.to_english("буд", &stop).is_err(), "half an answer is none");
        assert_eq!(seen.lock().unwrap().len(), 3);
    }
    #[test]
    fn steps_in_the_persons_language_in_one_call() {
        let steps = ["Open YouTube".to_string(), "play some music".to_string()];
        let (m, seen) = pretend(vec![r#"["apri YouTube", "metti un po' di musica"]"#, r#"["only one"]"#, "not a list", r#"["Open YouTube", "metti musica"]"#]);
        let said = "apri YouTube e metti un po' di musica";
        assert_eq!(m.steps_as_said(said, &steps), Some(Some(vec!["apri YouTube".into(), "metti un po' di musica".into()])));
        let body = seen.lock().unwrap()[0].clone();
        assert!(body["prompt"].as_str().unwrap().contains(said) && body["stream"] == true);
        assert_eq!((&body["json_schema"]["minItems"], &body["json_schema"]["maxItems"]), (&json!(2), &json!(2)));
        assert_eq!(m.steps_as_said(said, &steps), Some(None), "another number of steps");
        assert_eq!(m.steps_as_said(said, &steps), Some(None), "no list");
        assert_eq!(m.steps_as_said(said, &steps), Some(Some(vec!["".into(), "metti musica".into()])), "still English");
        assert_eq!(seen.lock().unwrap().len(), 4);
    }
    #[test]
    fn a_quiet_question_is_never_in_the_way() {
        let (m, seen) = pretend(vec!["SLOW", "done"]);
        let steps = ["save it".to_string()];
        // an action is being chosen, or a question is open: it is not asked at all
        let turn = m.choosing();
        assert_eq!(m.steps_as_said("salva", &steps), None);
        drop(turn);
        let open = m.first();
        assert_eq!(m.steps_as_said("salva", &steps), None);
        drop(open);
        assert!(seen.lock().unwrap().is_empty());
        // the model is at it when an action is needed: it is broken off at once
        let other = m.clone();
        let quiet = std::thread::spawn(move || other.steps_as_said("salva", &["save it".to_string()]));
        while seen.lock().unwrap().is_empty() {
            std::thread::sleep(Duration::from_millis(2));
        }
        let t = Instant::now();
        assert_eq!(m.ask("click what?", &[], 5, &Stopper::default()).unwrap(), "done");
        assert_eq!(quiet.join().unwrap(), None);
        assert!(t.elapsed() < Duration::from_secs(2));
        assert_eq!(m.open.load(SeqCst), 0);
    }
    #[test]
    fn a_long_question_steps_aside_for_an_action_and_is_asked_again() {
        let (m, stop) = (Model::new(1, "k"), Stopper::default());
        let asked = AtomicUsize::new(0);
        let answer = m.patiently(Duration::from_secs(5), &stop, || {
            let job = stop.job();
            if asked.fetch_add(1, SeqCst) > 0 {
                return Some("whole");
            }
            let turn = m.choosing(); // an action is needed now
            assert_ne!(stop.job(), job, "the question is broken off");
            drop(turn);
            None
        });
        assert_eq!((answer, asked.load(SeqCst)), (Some("whole"), 2));
        // newer words: it is not asked again
        let asked = AtomicUsize::new(0);
        let answer = m.patiently(Duration::from_secs(5), &stop, || {
            asked.fetch_add(1, SeqCst);
            stop.stop();
            None::<()>
        });
        assert_eq!((answer, asked.load(SeqCst)), (None, 1));
        // it does not step aside for ever
        let asked = AtomicUsize::new(0);
        m.patiently(Duration::from_millis(10), &stop, || {
            asked.fetch_add(1, SeqCst);
            drop(m.choosing());
            None::<()>
        });
        assert_eq!(asked.load(SeqCst), 3);
    }
    #[test]
    fn hold_covers_thinking_and_acting_but_not_idle() {
        let s = Stopper::default();
        s.hold();
        assert_eq!(s.0.held.load(SeqCst), 0, "idle has nothing to hold");
        let job = s.begin();
        assert!(s.active() && !s.busy(), "begin enters thinking");
        s.hold();
        let held = s.0.held.load(SeqCst);
        assert!(held > 0, "thinking job is held while the person speaks");
        s.go_on();
        assert_eq!(s.0.held.load(SeqCst), 0);
        s.hold();
        assert!(s.0.held.load(SeqCst) > 0);
        assert!(s.acting(job));
        assert!(s.busy() && s.active());
        s.go_on();
        s.end();
        assert!(!s.active() && !s.busy());
        s.hold();
        assert_eq!(s.0.held.load(SeqCst), 0, "an ended task is not held again");
    }

}
