//! Offline, deterministic benchmark harness for the generic Brain controller.
//!
//! The harness talks to the real [`Brain`] through the real [`Host`]/[`Tell`]
//! traits and a real [`Mind::Local`] backed by a tiny in-process llama-server
//! clone (HTTP over 127.0.0.1). It adds no production routing or prompt logic:
//! scenarios only script model responses and a mock screen/action host, then
//! report observable controller metrics.
#![allow(dead_code)]

use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use swooplet_brain::mind::Mind;
use swooplet_brain::net::Model;
use swooplet_brain::run::{Act, Brain, Host, Kind, Mark, Outcome, Said, Spot, Tell};
use swooplet_brain::words::{How, Item, Platform, Screen};

// ---------- fake llama-server / OpenAI-compatible model endpoint ----------

/// The kind of call the controller made, classified structurally from the
/// wire request (endpoint, streaming flag, response_format schema keys, and
/// multimodal prompt shape). No prompt wording is inspected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModelRole {
    Vision,
    Action,
    Decision,
    Remaining,
    Resume,
    Question,
    ChoiceRow,
    RouteTool,
    Visual,
    Generic,
}

impl ModelRole {
    pub fn label(self) -> &'static str {
        match self {
            ModelRole::Vision => "vision",
            ModelRole::Action => "action",
            ModelRole::Decision => "decision",
            ModelRole::Remaining => "remaining",
            ModelRole::Resume => "resume",
            ModelRole::Question => "question",
            ModelRole::ChoiceRow => "choice_row",
            ModelRole::RouteTool => "route_tool",
            ModelRole::Visual => "visual",
            ModelRole::Generic => "generic",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ModelCall {
    pub role: ModelRole,
    pub path: String,
    pub stream: bool,
}

#[derive(Default)]
struct RoleQueue {
    queue: VecDeque<String>,
    fallback: Option<String>,
}

impl RoleQueue {
    fn next(&mut self) -> Option<String> {
        self.queue.pop_front().or_else(|| self.fallback.clone())
    }
}

#[derive(Default)]
struct ServerState {
    queues: BTreeMap<ModelRole, RoleQueue>,
    calls: Vec<ModelCall>,
    script_errors: Vec<String>,
}

/// A deterministic response script for the fake model. Each response is a
/// string returned as assistant content for one role. Later entries in a role
/// queue are consumed in order; an optional fallback handles repeated calls
/// for that role. A missing fallback/exhausted queue turns the request into a
/// 500 error so unexpected model traffic is visible.
#[derive(Default)]
pub struct Script {
    queues: BTreeMap<ModelRole, RoleQueue>,
}

impl Script {
    pub fn new() -> Self {
        Self::default()
    }
    fn push(mut self, role: ModelRole, content: impl Into<String>) -> Self {
        self.queues
            .entry(role)
            .or_default()
            .queue
            .push_back(content.into());
        self
    }
    fn fallback(mut self, role: ModelRole, content: &str) -> Self {
        self.queues.entry(role).or_default().fallback = Some(content.to_string());
        self
    }
    pub fn vision(self, content: &str) -> Self {
        self.push(ModelRole::Vision, content)
    }
    pub fn vision_default(self, content: &str) -> Self {
        self.fallback(ModelRole::Vision, content)
    }
    pub fn action(self, content: &str) -> Self {
        self.push(ModelRole::Action, content)
    }
    pub fn action_default(self, content: &str) -> Self {
        self.fallback(ModelRole::Action, content)
    }
    pub fn decision(self, content: &str) -> Self {
        self.push(ModelRole::Decision, content)
    }
    pub fn decision_default(self, content: &str) -> Self {
        self.fallback(ModelRole::Decision, content)
    }
    pub fn remaining(self, content: &str) -> Self {
        self.push(ModelRole::Remaining, content)
    }
    pub fn remaining_default(self, content: &str) -> Self {
        self.fallback(ModelRole::Remaining, content)
    }
    pub fn resume(self, content: &str) -> Self {
        self.push(ModelRole::Resume, content)
    }
    pub fn question(self, content: &str) -> Self {
        self.push(ModelRole::Question, content)
    }
    pub fn choice_row(self, content: &str) -> Self {
        self.push(ModelRole::ChoiceRow, content)
    }
    pub fn route_tool(self, content: &str) -> Self {
        self.push(ModelRole::RouteTool, content)
    }
    pub fn visual(self, content: &str) -> Self {
        self.push(ModelRole::Visual, content)
    }
    pub fn visual_default(self, content: &str) -> Self {
        self.fallback(ModelRole::Visual, content)
    }
    pub fn generic(self, content: &str) -> Self {
        self.push(ModelRole::Generic, content)
    }
}

pub struct FakeModel {
    port: u16,
    state: Arc<Mutex<ServerState>>,
}

impl FakeModel {
    pub fn start(script: Script) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake model");
        let port = listener.local_addr().expect("fake model addr").port();
        let state = Arc::new(Mutex::new(ServerState {
            queues: script.queues,
            ..Default::default()
        }));
        let shared = state.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(mut stream) => handle_connection(&mut stream, &shared),
                    Err(_) => break,
                }
            }
        });
        FakeModel { port, state }
    }
    pub fn mind(&self) -> Mind {
        Mind::Local(Model::new(self.port, ""))
    }
    pub fn calls(&self) -> Vec<ModelCall> {
        self.state.lock().unwrap().calls.clone()
    }
    pub fn call_count(&self) -> usize {
        self.state.lock().unwrap().calls.len()
    }
    pub fn count(&self, role: ModelRole) -> usize {
        self.calls().iter().filter(|c| c.role == role).count()
    }
    pub fn counts(&self) -> BTreeMap<ModelRole, usize> {
        let mut out = BTreeMap::new();
        for call in self.calls() {
            *out.entry(call.role).or_insert(0) += 1;
        }
        out
    }
    pub fn script_errors(&self) -> Vec<String> {
        self.state.lock().unwrap().script_errors.clone()
    }
}

fn handle_connection(stream: &mut TcpStream, state: &Arc<Mutex<ServerState>>) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let Ok(clone) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(clone);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_string();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed.to_ascii_lowercase().strip_prefix("content-length:") {
            if let Ok(n) = value.trim().parse::<usize>() {
                content_length = n;
            }
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if path == "/props" {
        respond_json(
            stream,
            &json!({"media_marker": "<__media__>", "chat_template": "bench"}),
        );
        return;
    }
    if path == "/completion" && request["n_predict"].as_i64() == Some(0) {
        respond_json(stream, &json!({"content": ""}));
        return;
    }
    let role = classify_request(&path, &request);
    let streaming = request["stream"].as_bool().unwrap_or(false);
    let content = {
        let mut guard = state.lock().unwrap();
        guard.calls.push(ModelCall {
            role,
            path: path.clone(),
            stream: streaming,
        });
        match guard.queues.get_mut(&role).and_then(RoleQueue::next) {
            Some(content) => Some(content),
            None => {
                guard
                    .script_errors
                    .push(format!("script exhausted for role {}", role.label()));
                None
            }
        }
    };
    let Some(content) = content else {
        respond_raw(
            stream,
            "500 Internal Server Error",
            "application/json",
            &json!({"error": {"message": "script exhausted"}}).to_string(),
        );
        return;
    };
    if path == "/completion" {
        if streaming {
            let body = format!(
                "data: {}\n\ndata: {}\n\n",
                json!({"content": content, "stop": false}),
                json!({"content": "", "stop": true})
            );
            respond_raw(stream, "200 OK", "text/event-stream", &body);
        } else {
            respond_json(
                stream,
                &json!({"content": content, "completion_probabilities": []}),
            );
        }
        return;
    }
    respond_json(
        stream,
        &json!({"choices": [{"message": {"role": "assistant", "content": content}}]}),
    );
}

fn classify_request(path: &str, request: &Value) -> ModelRole {
    if path.ends_with("/chat/completions") {
        if let Some(schema) = request["response_format"]["json_schema"]["schema"].as_object() {
            let props = schema.get("properties").and_then(Value::as_object);
            let has = |key: &str| props.is_some_and(|p| p.contains_key(key));
            if has("needs_person") {
                return ModelRole::Decision;
            }
            if has("complete") && has("remaining") {
                return ModelRole::Remaining;
            }
            if has("resume") && has("option") {
                return ModelRole::Resume;
            }
            if has("question") {
                return ModelRole::Question;
            }
            if has("row") {
                return ModelRole::ChoiceRow;
            }
            if has("tool") {
                return ModelRole::RouteTool;
            }
            return ModelRole::Generic;
        }
        if messages_have_image(&request["messages"]) {
            return ModelRole::Vision;
        }
        return ModelRole::Generic;
    }
    if path == "/completion" {
        if request["prompt"].is_object() {
            return ModelRole::Visual;
        }
        if request["stream"].as_bool() == Some(true) {
            return ModelRole::Generic;
        }
        return ModelRole::Action;
    }
    ModelRole::Generic
}

fn messages_have_image(messages: &Value) -> bool {
    messages.as_array().is_some_and(|list| {
        list.iter().any(|message| {
            message["content"]
                .as_array()
                .is_some_and(|parts| parts.iter().any(|part| part["type"] == "image_url"))
        })
    })
}

fn respond_json(stream: &mut TcpStream, value: &Value) {
    respond_raw(stream, "200 OK", "application/json", &value.to_string());
}

fn respond_raw(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

// ---------- mock Host and Tell ----------

#[derive(Clone)]
pub struct MockHost(Rc<RefCell<HostState>>);

struct HostState {
    screen: Screen,
    actions: Vec<Act>,
    grid_shots: usize,
    shots: usize,
    after_row_click: Vec<(String, Screen)>,
    frame: u64,
    released_held: usize,
    draws: usize,
}

impl MockHost {
    pub fn new(screen: Screen) -> Self {
        MockHost(Rc::new(RefCell::new(HostState {
            screen,
            actions: Vec::new(),
            grid_shots: 0,
            shots: 0,
            after_row_click: Vec::new(),
            frame: 0,
            released_held: 0,
            draws: 0,
        })))
    }
    pub fn after_row_click(&self, label: &str, screen: Screen) {
        self.0
            .borrow_mut()
            .after_row_click
            .push((label.to_string(), screen));
    }
    pub fn actions(&self) -> Vec<Act> {
        self.0.borrow().actions.clone()
    }
    pub fn action_count(&self) -> usize {
        self.0.borrow().actions.len()
    }
    pub fn grid_shots(&self) -> usize {
        self.0.borrow().grid_shots
    }
    pub fn shot_count(&self) -> usize {
        self.0.borrow().shots
    }
    pub fn released_held(&self) -> usize {
        self.0.borrow().released_held
    }
    pub fn draw_count(&self) -> usize {
        self.0.borrow().draws
    }
}

impl Host for MockHost {
    fn platform(&self) -> Platform {
        Platform::Linux
    }
    fn screen(&self) -> Option<Screen> {
        Some(self.0.borrow().screen.clone())
    }
    fn shot(&self, _part: Option<[f64; 4]>, _w: u32, _h: u32) -> Result<String, String> {
        self.0.borrow_mut().shots += 1;
        Ok("cGlj".into())
    }
    fn shot_grid(&self, _part: Option<[f64; 4]>, _w: u32, _h: u32) -> Result<String, String> {
        self.0.borrow_mut().grid_shots += 1;
        Ok("cGlj".into())
    }
    fn shot_pair(&self, _part: Option<[f64; 4]>, _w: u32, _h: u32) -> Result<(String, String), String> {
        self.0.borrow_mut().grid_shots += 1;
        Ok(("cGlj".into(), "cGlj".into()))
    }
    fn probe_shot(&self, _part: [f64; 4]) -> Option<String> {
        None
    }
    fn act(&self, action: &Act) -> Result<(), String> {
        let mut state = self.0.borrow_mut();
        state.actions.push(action.clone());
        state.frame += 1;
        if let Act::Click(_, Spot::Row(row)) = action {
            if let Some((_, next)) = state
                .after_row_click
                .iter()
                .find(|(label, _)| label == &row.name)
                .cloned()
            {
                state.screen = next;
            }
        }
        Ok(())
    }
    fn draw(&self, _marks: &[Mark]) {
        self.0.borrow_mut().draws += 1;
    }
    fn pen(&self) {}
    fn mouse(&self) -> (f64, f64) {
        (0.0, 0.0)
    }
    fn settle(&self, _go: &dyn Fn() -> bool) {}
    fn frame_key(&self) -> Option<u64> {
        Some(self.0.borrow().frame)
    }
    fn release_held(&self) {
        self.0.borrow_mut().released_held += 1;
    }
}

#[derive(Clone)]
pub struct MockTell(Rc<RefCell<TellState>>);

struct TellState {
    events: Vec<(String, Value)>,
    blocked: Vec<(String, Vec<String>)>,
    unblocked: usize,
    done: Vec<(Vec<String>, f64)>,
    statuses: Vec<(Kind, String)>,
    answers: Vec<(String, bool)>,
    confirms: Vec<String>,
    confirm_answer: bool,
}

impl MockTell {
    pub fn new() -> Self {
        MockTell(Rc::new(RefCell::new(TellState {
            events: Vec::new(),
            blocked: Vec::new(),
            unblocked: 0,
            done: Vec::new(),
            statuses: Vec::new(),
            answers: Vec::new(),
            confirms: Vec::new(),
            confirm_answer: false,
        })))
    }
    pub fn events(&self) -> Vec<(String, Value)> {
        self.0.borrow().events.clone()
    }
    pub fn events_named(&self, name: &str) -> Vec<Value> {
        self.events()
            .into_iter()
            .filter(|(event, _)| event == name)
            .map(|(_, data)| data)
            .collect()
    }
    pub fn event_count(&self, name: &str) -> usize {
        self.events()
            .iter()
            .filter(|(event, _)| event == name)
            .count()
    }
    pub fn blocked_calls(&self) -> Vec<(String, Vec<String>)> {
        self.0.borrow().blocked.clone()
    }
    pub fn blocked_count(&self) -> usize {
        self.0.borrow().blocked.len()
    }
    pub fn unblocked_count(&self) -> usize {
        self.0.borrow().unblocked
    }
    pub fn done_count(&self) -> usize {
        self.0.borrow().done.len()
    }
    pub fn done_calls(&self) -> Vec<(Vec<String>, f64)> {
        self.0.borrow().done.clone()
    }
    pub fn resume_count(&self) -> usize {
        self.events_named("resume_decision")
            .into_iter()
            .filter(|data| data["resume"].as_bool() == Some(true))
            .count()
    }
}

impl Tell for MockTell {
    fn status(&self, kind: Kind, text: &str) {
        self.0.borrow_mut().statuses.push((kind, text.to_string()));
    }
    fn confirm(&self, what: &str) -> bool {
        let mut state = self.0.borrow_mut();
        state.confirms.push(what.to_string());
        state.confirm_answer
    }
    fn answer(&self, text: &str, finished: bool) {
        self.0
            .borrow_mut()
            .answers
            .push((text.to_string(), finished));
    }
    fn done(&self, did: &[String], seconds: f64) {
        self.0.borrow_mut().done.push((did.to_vec(), seconds));
    }
    fn blocked(&self, why: &str, options: &[String]) {
        self.0
            .borrow_mut()
            .blocked
            .push((why.to_string(), options.to_vec()));
    }
    fn unblocked(&self) {
        self.0.borrow_mut().unblocked += 1;
    }
    fn trace(&self, event: &str, data: Value) {
        self.0.borrow_mut().events.push((event.to_string(), data));
    }
}

// ---------- scenario plumbing ----------

#[derive(Default)]
struct Checks {
    failures: Vec<String>,
}

impl Checks {
    fn require(&mut self, condition: bool, message: impl Into<String>) {
        if !condition {
            self.failures.push(message.into());
        }
    }
    fn equal<T: PartialEq + std::fmt::Debug>(&mut self, what: &str, got: T, want: T) {
        if got != want {
            self.failures
                .push(format!("{what}: expected {want:?}, got {got:?}"));
        }
    }
}

struct Observed {
    outcome: Outcome,
    host: MockHost,
    tell: MockTell,
    model: FakeModel,
    checks: Checks,
}

pub struct ScenarioResult {
    pub name: String,
    pub passed: bool,
    pub outcome: String,
    pub actions: usize,
    pub blocked: usize,
    pub resumes: usize,
    pub model_calls: usize,
    pub model_calls_by_role: BTreeMap<String, usize>,
    pub continuations: usize,
    pub continuation_stopped: usize,
    pub grid_shots: usize,
    pub wall_ms: f64,
    pub failures: Vec<String>,
}

fn outcome_name(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Done => "done",
        Outcome::Wait => "wait",
        Outcome::Stopped => "stopped",
        Outcome::Failed => "failed",
    }
}

fn finish(name: &str, started: Instant, observed: Observed) -> ScenarioResult {
    let wall_ms = (started.elapsed().as_secs_f64() * 1_000_000.0).round() / 1000.0;
    let mut model_calls_by_role = BTreeMap::new();
    for (role, count) in observed.model.counts() {
        model_calls_by_role.insert(role.label().to_string(), count);
    }
    let failures = observed.checks.failures;
    ScenarioResult {
        name: name.to_string(),
        passed: failures.is_empty(),
        outcome: outcome_name(observed.outcome).to_string(),
        actions: observed.host.action_count(),
        blocked: observed.tell.blocked_count(),
        resumes: observed.tell.resume_count(),
        model_calls: observed.model.call_count(),
        model_calls_by_role,
        continuations: observed.tell.event_count("continuation"),
        continuation_stopped: observed.tell.event_count("continuation_stopped"),
        grid_shots: observed.host.grid_shots(),
        wall_ms,
        failures,
    }
}

fn measured(name: &str, work: impl FnOnce() -> Observed) -> ScenarioResult {
    let started = Instant::now();
    let observed = work();
    finish(name, started, observed)
}

// ---------- screens and scripted model answers ----------

const TASK: &str = "perform the task";
const VISION_PROSE: &str = "An ordinary application window is visible with a few controls.";
const DIALOG_PROSE: &str = "A dialog is waiting for a choice between Option A and Option B.";
const NOT_BLOCKED: &str = r#"{"needs_person":false,"reply":"","options":[]}"#;
const COMPLETE: &str = r#"{"complete":true,"remaining":""}"#;

fn item(id: u64, role: &'static str, name: &str) -> Item {
    Item {
        id,
        role,
        name: name.into(),
        value: String::new(),
    }
}

fn base_screen() -> Screen {
    Screen {
        app: "Editor".into(),
        title: "Document".into(),
        items: vec![item(1, "button", "Primary"), item(2, "link", "Details")],
        size: (1000.0, 800.0),
        scale: 2.0,
        ..Default::default()
    }
}

fn next_screen() -> Screen {
    Screen {
        app: "Editor".into(),
        title: "Document".into(),
        items: vec![item(1, "button", "Secondary"), item(2, "link", "Details")],
        size: (1000.0, 800.0),
        scale: 2.0,
        ..Default::default()
    }
}

fn modal_screen() -> Screen {
    Screen {
        app: "Editor".into(),
        title: "Notice".into(),
        items: vec![item(1, "button", "Option A"), item(2, "button", "Option B")],
        size: (1000.0, 800.0),
        scale: 2.0,
        ..Default::default()
    }
}

fn incomplete(part: &str) -> String {
    json!({"complete": false, "remaining": part}).to_string()
}

fn blocked_choice() -> String {
    json!({
        "needs_person": true,
        "reply": "A dialog is asking which option to choose.",
        "options": ["Option A", "Option B"]
    })
    .to_string()
}

// ---------- scenarios ----------

fn scenario_direct_native_action() -> Observed {
    let script = Script::new()
        .vision_default(VISION_PROSE)
        .decision_default(NOT_BLOCKED)
        .action("click 001")
        .remaining(COMPLETE);
    let model = FakeModel::start(script);
    let host = MockHost::new(base_screen());
    let tell = MockTell::new();
    let mut brain = Brain::new(host.clone(), tell.clone(), Some(model.mind()));
    let outcome = brain.run(&Said::Text(TASK.into()));
    let mut checks = Checks::default();
    checks.equal("outcome", outcome, Outcome::Done);
    checks.equal("actions", host.action_count(), 1);
    match host.actions().as_slice() {
        [Act::Click(How::Click, Spot::Row(row))] => {
            checks.equal("clicked row", row.name.as_str(), "Primary")
        }
        other => checks.require(false, format!("unexpected actions: {other:?}")),
    }
    checks.equal("blocked", tell.blocked_count(), 0);
    checks.equal("resumes", tell.resume_count(), 0);
    checks.equal("done callbacks", tell.done_count(), 1);
    checks.require(
        model.script_errors().is_empty(),
        format!("script errors: {:?}", model.script_errors()),
    );
    checks.equal("model calls", model.call_count(), 6);
    Observed {
        outcome,
        host,
        tell,
        model,
        checks,
    }
}

fn scenario_multi_step_continuation() -> Observed {
    let script = Script::new()
        .vision_default(VISION_PROSE)
        .decision_default(NOT_BLOCKED)
        .action_default("click 001")
        .remaining(&incomplete("part 2"))
        .remaining(COMPLETE);
    let model = FakeModel::start(script);
    let host = MockHost::new(base_screen());
    host.after_row_click("Primary", next_screen());
    let tell = MockTell::new();
    let mut brain = Brain::new(host.clone(), tell.clone(), Some(model.mind()));
    let outcome = brain.run(&Said::Text(TASK.into()));
    let mut checks = Checks::default();
    checks.equal("outcome", outcome, Outcome::Done);
    checks.equal("actions", host.action_count(), 2);
    checks.equal("continuations", tell.event_count("continuation"), 1);
    checks.equal(
        "continuation stops",
        tell.event_count("continuation_stopped"),
        0,
    );
    if let [first, second] = host.actions().as_slice() {
        match first {
            Act::Click(How::Click, Spot::Row(row)) => {
                checks.equal("first row", row.name.as_str(), "Primary")
            }
            other => checks.require(false, format!("unexpected first action: {other:?}")),
        }
        match second {
            Act::Click(How::Click, Spot::Row(row)) => {
                checks.equal("second row", row.name.as_str(), "Secondary")
            }
            other => checks.require(false, format!("unexpected second action: {other:?}")),
        }
    } else {
        checks.require(
            false,
            format!("expected two actions, got {:?}", host.actions()),
        );
    }
    checks.require(
        tell.events_named("continuation")
            .iter()
            .any(|data| data["remaining"] == "part 2" && data["deep"] == 1),
        "continuation trace should carry remaining part and depth",
    );
    checks.require(
        model.script_errors().is_empty(),
        format!("script errors: {:?}", model.script_errors()),
    );
    checks.equal("model calls", model.call_count(), 12);
    Observed {
        outcome,
        host,
        tell,
        model,
        checks,
    }
}

fn scenario_interruption_block_resume() -> Observed {
    let script = Script::new()
        .vision(DIALOG_PROSE)
        .vision(VISION_PROSE)
        .vision(VISION_PROSE)
        .decision(&blocked_choice())
        .decision(NOT_BLOCKED)
        .decision(NOT_BLOCKED)
        .resume(r#"{"resume":true,"option":1}"#)
        .action("click 001")
        .remaining(COMPLETE);
    let model = FakeModel::start(script);
    let host = MockHost::new(modal_screen());
    host.after_row_click("Option A", base_screen());
    let tell = MockTell::new();
    let mut brain = Brain::new(host.clone(), tell.clone(), Some(model.mind()));
    let first = brain.run(&Said::Text(TASK.into()));
    let mut checks = Checks::default();
    checks.equal("first outcome", first, Outcome::Failed);
    checks.equal("actions while blocked", host.action_count(), 0);
    checks.equal("blocked callbacks", tell.blocked_count(), 1);
    checks.equal("done while blocked", tell.done_count(), 0);
    let blocked = tell.blocked_calls();
    if let Some((why, options)) = blocked.first() {
        checks.require(why.contains("choose"), format!("blocked question: {why}"));
        checks.equal(
            "blocked options",
            options.clone(),
            vec!["Option A".to_string(), "Option B".to_string()],
        );
    } else {
        checks.require(false, "missing blocked callback");
    }
    let second = brain.run(&Said::Text("Option A".into()));
    checks.equal("second outcome", second, Outcome::Done);
    checks.equal("total actions", host.action_count(), 2);
    checks.equal("unblocked callbacks", tell.unblocked_count(), 1);
    checks.equal("resume decisions", tell.resume_count(), 1);
    checks.equal("continuations", tell.event_count("continuation"), 1);
    checks.require(
        tell.events_named("resume_click")
            .iter()
            .any(|data| data["option"] == "Option A" && data["screen_changed"] == true),
        "resume click trace should show the chosen option changed the screen",
    );
    checks.require(
        tell.events_named("continuation")
            .iter()
            .any(|data| data["resumed"] == true && data["remaining"] == TASK),
        "resume continuation trace should carry the preserved task",
    );
    match host.actions().as_slice() {
        [
            Act::Click(How::Click, Spot::Row(first)),
            Act::Click(How::Click, Spot::Row(second)),
        ] => {
            checks.equal("resume option row", first.name.as_str(), "Option A");
            checks.equal("follow-up row", second.name.as_str(), "Primary");
        }
        other => checks.require(false, format!("unexpected actions: {other:?}")),
    }
    checks.equal("done callbacks", tell.done_count(), 1);
    checks.require(
        model.script_errors().is_empty(),
        format!("script errors: {:?}", model.script_errors()),
    );
    checks.equal("model calls", model.call_count(), 9);
    Observed {
        outcome: second,
        host,
        tell,
        model,
        checks,
    }
}

fn scenario_visual_grid_no_change() -> Observed {
    let script = Script::new()
        .vision_default(VISION_PROSE)
        .decision_default(NOT_BLOCKED)
        .action("look")
        .route_tool(r#"{"tool":"computer"}"#)
        .visual_default("click 250 500");
    let model = FakeModel::start(script);
    let host = MockHost::new(base_screen());
    let tell = MockTell::new();
    let mut brain = Brain::new(host.clone(), tell.clone(), Some(model.mind()));
    let outcome = brain.run(&Said::Text(TASK.into()));
    let mut checks = Checks::default();
    checks.require(
        host.grid_shots() >= 1,
        "visual fallback should request a grid-annotated screenshot",
    );
    checks.require(
        (1..=3).contains(&host.action_count()),
        format!(
            "grid no-change handling should be bounded, actions={}",
            host.action_count()
        ),
    );
    let plans = tell.events_named("visual_action_plan");
    let done = tell.events_named("visual_action_done");
    checks.require(!plans.is_empty(), "visual action plan should be traced");
    checks.require(!done.is_empty(), "visual action result should be traced");
    checks.require(
        done.iter()
            .all(|data| data["screen_changed"].as_bool() == Some(false)),
        "unchanged screen must be reported as screen_changed=false",
    );
    checks.require(
        done.iter()
            .all(|data| data["acted"].as_bool() == Some(true)),
        "scripted visual click should execute",
    );
    checks.require(
        model.script_errors().is_empty(),
        format!("script errors: {:?}", model.script_errors()),
    );
    Observed {
        outcome,
        host,
        tell,
        model,
        checks,
    }
}

fn scenario_long_horizon_step_budget() -> Observed {
    let mut script = Script::new()
        .vision_default(VISION_PROSE)
        .decision_default(NOT_BLOCKED)
        .action_default("click 001");
    for i in 1..=60 {
        script = script.remaining(&incomplete(&format!("part {i}")));
    }
    let model = FakeModel::start(script);
    let host = MockHost::new(base_screen());
    let tell = MockTell::new();
    let mut brain = Brain::new(host.clone(), tell.clone(), Some(model.mind()));
    let outcome = brain.run(&Said::Text(TASK.into()));
    let mut checks = Checks::default();
    checks.equal("outcome", outcome, Outcome::Failed);
    checks.require(
        host.action_count() >= 2,
        "long-horizon scenario should perform multiple actions",
    );
    checks.equal(
        "action/continuation relationship",
        host.action_count(),
        tell.event_count("continuation") + 1,
    );
    checks.require(
        tell.events_named("continuation_stopped")
            .iter()
            .any(|data| data["reason"] == "too_many_steps"),
        "continuation limit should trace continuation_stopped too_many_steps",
    );
    checks.equal("done callbacks", tell.done_count(), 0);
    checks.require(
        model.script_errors().is_empty(),
        format!("script errors: {:?}", model.script_errors()),
    );
    Observed {
        outcome,
        host,
        tell,
        model,
        checks,
    }
}

fn scenario_completion_gating() -> Observed {
    let script = Script::new()
        .vision_default(VISION_PROSE)
        .decision_default(NOT_BLOCKED)
        .action_default("click 001")
        .remaining(&incomplete("part 2"))
        .remaining(&incomplete("part 2"));
    let model = FakeModel::start(script);
    let host = MockHost::new(base_screen());
    host.after_row_click("Primary", next_screen());
    let tell = MockTell::new();
    let mut brain = Brain::new(host.clone(), tell.clone(), Some(model.mind()));
    let outcome = brain.run(&Said::Text(TASK.into()));
    let mut checks = Checks::default();
    checks.equal("outcome", outcome, Outcome::Done);
    checks.equal("actions", host.action_count(), 2);
    checks.equal("continuations", tell.event_count("continuation"), 1);
    checks.require(
        tell.events_named("continuation_stopped")
            .iter()
            .any(|data| data["reason"] == "repeat_or_empty"),
        "repeated remainder should be gated by repeat_or_empty",
    );
    checks.equal("done callbacks", tell.done_count(), 1);
    checks.equal(
        "remaining schema calls",
        model.count(ModelRole::Remaining),
        2,
    );
    checks.require(
        model.script_errors().is_empty(),
        format!("script errors: {:?}", model.script_errors()),
    );
    Observed {
        outcome,
        host,
        tell,
        model,
        checks,
    }
}

// ---------- public scenario registry and output ----------

pub const SCENARIO_NAMES: [&str; 6] = [
    "direct_native_action",
    "multi_step_continuation",
    "interruption_block_resume",
    "visual_grid_no_change",
    "long_horizon_step_budget",
    "completion_gating",
];

pub fn scenario_names() -> &'static [&'static str] {
    &SCENARIO_NAMES
}

pub fn run_scenario(name: &str) -> Option<ScenarioResult> {
    match name {
        "direct_native_action" => Some(measured(name, scenario_direct_native_action)),
        "multi_step_continuation" => Some(measured(name, scenario_multi_step_continuation)),
        "interruption_block_resume" => Some(measured(name, scenario_interruption_block_resume)),
        "visual_grid_no_change" => Some(measured(name, scenario_visual_grid_no_change)),
        "long_horizon_step_budget" => Some(measured(name, scenario_long_horizon_step_budget)),
        "completion_gating" => Some(measured(name, scenario_completion_gating)),
        _ => None,
    }
}

pub fn run_all() -> Vec<ScenarioResult> {
    SCENARIO_NAMES
        .iter()
        .filter_map(|name| run_scenario(name))
        .collect()
}

pub fn render_json(results: &[ScenarioResult], deterministic: bool) -> String {
    let scenarios: Vec<Value> = results
        .iter()
        .map(|r| {
            let roles: Map<String, Value> = r
                .model_calls_by_role
                .iter()
                .map(|(name, count)| (name.clone(), json!(count)))
                .collect();
            json!({
                "name": r.name,
                "pass": r.passed,
                "outcome": r.outcome,
                "action_count": r.actions,
                "blocked_count": r.blocked,
                "resume_count": r.resumes,
                "model_call_count": r.model_calls,
                "model_calls_by_role": Value::Object(roles),
                "continuation_count": r.continuations,
                "continuation_stopped_count": r.continuation_stopped,
                "grid_shot_count": r.grid_shots,
                "wall_ms": if deterministic { 0.0 } else { r.wall_ms },
                "failures": r.failures,
            })
        })
        .collect();
    let passed = results.iter().filter(|r| r.passed).count();
    let failed = results.len() - passed;
    let doc = json!({
        "scenarios": scenarios,
        "summary": {"passed": passed, "failed": failed},
    });
    serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".into())
}

pub fn render_table(results: &[ScenarioResult], deterministic: bool) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{:<30} {:<6} {:>7} {:>7} {:>7} {:>11} {:>13} {:>9}\n",
        "scenario",
        "result",
        "actions",
        "blocked",
        "resumes",
        "model_calls",
        "continuations",
        "wall_ms"
    ));
    for r in results {
        let wall = if deterministic { 0.0 } else { r.wall_ms };
        out.push_str(&format!(
            "{:<30} {:<6} {:>7} {:>7} {:>7} {:>11} {:>13} {:>9.2}\n",
            r.name,
            if r.passed { "PASS" } else { "FAIL" },
            r.actions,
            r.blocked,
            r.resumes,
            r.model_calls,
            r.continuations,
            wall
        ));
    }
    let passed = results.iter().filter(|r| r.passed).count();
    let failed = results.len() - passed;
    out.push_str(&format!("\n{passed} passed, {failed} failed\n"));
    for r in results {
        for failure in &r.failures {
            out.push_str(&format!("  {}: {}\n", r.name, failure));
        }
    }
    out
}
