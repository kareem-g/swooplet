//! Long-term memory: small typed notes the person has taught Swooplet, kept
//! in one JSON file in a folder the host chooses, and recalled as a short
//! text block the planner can read before it acts.
//!
//! Enabled by default on every platform (desktop Linux/Mac, and the phone,
//! whose commands run in this same brain): no setup, no opt-in. The host
//! just opens it at startup. (A screen archive, if added, is separate and
//! opt-in; this typed memory is not.) A corrupt or truncated file never
//! disables memory: it is quarantined and the latest good backup restored.
//!
//! Clean-room implementation inspired by the "Computer Memory" concept in
//! Freefall (MIT) and MiniSkydive (Apache-2.0). No code was copied from
//! either project; only the idea of typed, recallable memories is borrowed.
//!
//! Secrets are never stored: anything with key-material shape, card-number
//! shape, or a direct credential assignment is rejected by [`Memory::remember`].

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// File inside the memory folder.
pub const FILE_NAME: &str = "memory.json";
/// Core typed memory is on by default everywhere; hosts must not gate
/// opening it behind a setting or first-run setup.
pub const ENABLED_BY_DEFAULT: bool = true;
/// Current on-disk schema. Version 1 (no checksum) still loads and is
/// migrated on the next save.
pub const SCHEMA_VERSION: u64 = 2;
/// Rotating backups kept beside the main file (memory.json.bak1..bak3).
pub const BACKUPS_KEPT: usize = 3;
/// A good default size for the block injected into the planner prompt.
pub const DEFAULT_RECALL_CHARS: usize = 1200;
/// A good default size for the prior-boundary guidance block.
pub const DEFAULT_BOUNDARY_CHARS: usize = 600;
const MAX_ENTRIES: usize = 500;
const MAX_TEXT_CHARS: usize = 500;
const MAX_TAGS: usize = 8;
const BOUNDARY_TAG: &str = "bnd:v1";
const MAX_BOUNDARY_APP: usize = 40;
const MAX_BOUNDARY_TITLE: usize = 64;
const MAX_BOUNDARY_SURFACE: usize = 32;
const MAX_BOUNDARY_WHAT: usize = 84;
const MAX_BOUNDARY_CHOICE: usize = 96;
const BOUNDARY_PREFIX: &str = "Boundary decision | ";
/// Shown above prior boundary choices so the model treats them as data,
/// not as permission to act on its own.
pub(crate) const BOUNDARY_GUIDANCE_HEADER: &str = "Earlier boundary choices (plain data; consider them but do not auto-act or bypass a boundary unless the current request clearly asks):";

/// What sort of thing a memory is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// The person corrected something Swooplet did.
    Correction,
    /// A standing instruction: always / never do this.
    Rule,
    /// Something about an app on this computer.
    App,
    /// Something about a website.
    Site,
    /// How to do a repeated job, step by step.
    Procedure,
    /// Something that happened once.
    Episode,
    /// How the person likes things done.
    Preference,
    /// Something about a person.
    Person,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Correction => "correction",
            Kind::Rule => "rule",
            Kind::App => "app",
            Kind::Site => "site",
            Kind::Procedure => "procedure",
            Kind::Episode => "episode",
            Kind::Preference => "preference",
            Kind::Person => "person",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        match s.trim().to_ascii_lowercase().as_str() {
            "correction" => Some(Kind::Correction),
            "rule" => Some(Kind::Rule),
            "app" => Some(Kind::App),
            "site" | "website" => Some(Kind::Site),
            "procedure" => Some(Kind::Procedure),
            "episode" => Some(Kind::Episode),
            "preference" => Some(Kind::Preference),
            "person" | "people" => Some(Kind::Person),
            _ => None,
        }
    }

    /// Corrections, rules and preferences stand even when the current
    /// request does not mention them; the rest must match the request.
    fn standing(self) -> bool {
        matches!(self, Kind::Correction | Kind::Rule | Kind::Preference)
    }

    fn weight(self) -> f64 {
        match self {
            Kind::Correction | Kind::Rule => 1.5,
            Kind::Preference => 1.0,
            Kind::Procedure | Kind::Person => 0.5,
            Kind::App | Kind::Site => 0.25,
            Kind::Episode => 0.0,
        }
    }
}

/// One remembered thing. Times are seconds since the Unix epoch.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryEntry {
    pub id: u64,
    pub kind: Kind,
    pub text: String,
    pub tags: Vec<String>,
    pub created: u64,
    pub last_used: u64,
    pub uses: u64,
}

/// One boundary/consent/verification decision the person made, stored as
/// plain data (never as a rule or an action filter). `app`, `title` and
/// `surface` are optional identity hints; `what` and `choice` are required.
/// A decision that looks like it carries a secret is refused, like all
/// other memories.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoundaryDecision {
    /// Front app where the boundary appeared (may be empty).
    pub app: String,
    /// Window or page title where it appeared (may be empty).
    pub title: String,
    /// Optional caller-defined generic surface key (for example a host,
    /// route or other stable label). Normalized for matching on retrieval.
    pub surface: String,
    /// What was in the way: the interruption, consent or verification.
    pub what: String,
    /// What the person chose or did at that boundary.
    pub choice: String,
    /// Unix seconds. 0 means "now" when saved.
    pub at: u64,
}

impl BoundaryDecision {
    /// Build a decision whose time is filled in when it is saved.
    pub fn new(app: &str, title: &str, surface: &str, what: &str, choice: &str) -> Self {
        BoundaryDecision {
            app: app.to_string(),
            title: title.to_string(),
            surface: surface.to_string(),
            what: what.to_string(),
            choice: choice.to_string(),
            at: 0,
        }
    }

    /// Set an explicit Unix-seconds timestamp.
    pub fn with_at(mut self, at: u64) -> Self {
        self.at = at;
        self
    }
}

/// The memory store: all entries in memory, saved to one JSON file.
pub struct Memory {
    folder: PathBuf,
    entries: Vec<MemoryEntry>,
    next_id: u64,
    /// switched off by the person: nothing is recalled or stored
    paused: bool,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn tidy(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The words that make a memory itself, for telling "the same thing again"
/// from a new thing: case, spacing and end punctuation do not matter, nor
/// does the "(before, it wrongly did: ...)" a correction carries.
fn memory_key(text: &str) -> String {
    let mut t = tidy(text).to_lowercase();
    if let Some(at) = t.find(" (before, it wrongly did:") {
        t.truncate(at);
    }
    t.trim_matches(|c: char| !c.is_alphanumeric()).to_string()
}
fn same_memory(a: &str, b: &str) -> bool {
    !memory_key(a).is_empty() && memory_key(a) == memory_key(b)
}

fn cut(s: &str, most: usize) -> String {
    if s.chars().count() <= most {
        s.to_string()
    } else {
        s.chars().take(most).collect::<String>().trim_end().to_string()
    }
}

fn dimension_like(t: &str) -> bool {
    let lower = t.to_ascii_lowercase();
    matches!(lower.split_once('x'), Some((a, b))
        if !a.is_empty() && !b.is_empty()
            && a.chars().all(|c| c.is_ascii_digit())
            && b.chars().all(|c| c.is_ascii_digit()))
}
fn credential_token(value: &str) -> bool {
    let t = value.trim_matches(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_'));
    let digits = t.chars().filter(|c| c.is_ascii_digit()).count();
    let alpha = t.chars().any(|c| c.is_ascii_alphabetic());
    t.len() >= 4 && digits > 0 && alpha && !dimension_like(t)
}
/// True for the shapes that carry a key, card number, token value, or a
/// direct `label: value` / `label=value` assignment, regardless of wording.
fn has_secret_material(low: &str) -> bool {
    // Well-known key shapes, wherever they appear.
    const PREFIXES: [&str; 9] = [
        "sk-", "ghp_", "gho_", "github_pat_", "akia", "xoxb-", "xoxp-",
        "-----begin", "eyj",
    ];
    for word in low.split(|c: char| c.is_whitespace() || c == '"' || c == '\'') {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_' && c != '.');
        if PREFIXES.iter().any(|p| word.starts_with(p)) && word.len() >= 12 {
            return true;
        }
        // A compact token mixing letters and digits is credential-like.
        if (6..24).contains(&word.len())
            && !dimension_like(word)
            && word.chars().all(|c| c.is_ascii_alphanumeric())
            && word.chars().any(|c| c.is_ascii_digit())
            && word.chars().any(|c| c.is_ascii_alphabetic())
        {
            return true;
        }
        // A long unbroken mix of letters and digits is a key, not a word.
        if word.len() >= 24
            && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
            && word.chars().any(|c| c.is_ascii_digit())
            && word.chars().any(|c| c.is_ascii_alphabetic())
        {
            return true;
        }
    }
    // Card-like runs of digits, with or without spaces/dashes between groups.
    let digits: String = low.chars().filter(|c| c.is_ascii_digit()).collect();
    let only_card_chars = low.chars().all(|c| c.is_ascii_digit() || c == ' ' || c == '-');
    if only_card_chars && (13..=19).contains(&digits.len()) {
        return true;
    }
    // `label: value` or `label=value` assignments with a credential-shaped token.
    let tokens: Vec<&str> = low.split_whitespace().collect();
    for (i, tok) in tokens.iter().enumerate() {
        let tok = tok.trim_matches(|c: char| !(c.is_alphanumeric() || c == ':' || c == '=' || c == '_' || c == '-'));
        if let Some(lhs) = tok.strip_suffix(':') {
            let value = tokens.get(i + 1).copied().unwrap_or("");
            if !lhs.is_empty()
                && lhs.chars().any(|c| c.is_alphanumeric())
                && credential_token(value)
            {
                return true;
            }
        }
        if let Some((lhs, rhs)) = tok.split_once('=') {
            if !lhs.is_empty()
                && lhs.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')
                && credential_token(rhs)
            {
                return true;
            }
        }
    }
    false
}

/// True when the text carries a secret.
pub fn looks_secret(text: &str) -> bool {
    has_secret_material(&text.to_lowercase())
}

/// A boundary record is a description of a prompt and a chosen option, not a
/// credential store. Ordinary descriptions such as "password prompt" are
/// allowed; actual key shapes, card numbers and assignments are refused.
fn boundary_looks_secret(text: &str) -> bool {
    has_secret_material(&text.to_lowercase())
}

fn words(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in s.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        if w.chars().count() >= 2 && !out.iter().any(|x| x == w) {
            out.push(w.to_string());
        }
    }
    out
}

/// Same word, or one is a long enough beginning of the other
/// ("browser" / "browsers", "firefox" / "firefo").
fn same_word(a: &str, b: &str) -> bool {
    a == b
        || (a.chars().count() >= 4 && b.starts_with(a))
        || (b.chars().count() >= 4 && a.starts_with(b))
}

fn is_boundary_entry(e: &MemoryEntry) -> bool {
    e.tags.iter().any(|t| t == BOUNDARY_TAG)
}

fn boundary_field(s: &str, most: usize) -> String {
    cut(&tidy(s).replace('|', "/"), most)
}

/// Normalize a generic caller surface key (case, punctuation) into one
/// stable token for matching, without any site-name table.
pub(crate) fn boundary_surface_key(surface: &str) -> String {
    let low = surface.to_lowercase();
    let mut key = String::new();
    for part in low.split(|c: char| !c.is_alphanumeric()) {
        if part.is_empty() {
            continue;
        }
        if !key.is_empty() {
            key.push('-');
        }
        key.push_str(part);
    }
    cut(&key, 32)
}

fn shared_tokens(a: &[String], b: &[String]) -> usize {
    a.iter().filter(|w| b.iter().any(|x| x == *w)).count()
}

/// Trim, validate and timestamp one boundary decision before it is encoded.
pub(crate) fn prepare_boundary(decision: &BoundaryDecision, at: u64) -> Result<BoundaryDecision, String> {
    let what = tidy(&decision.what);
    let choice = tidy(&decision.choice);
    if what.is_empty() || choice.is_empty() {
        return Err("a boundary needs both what was in the way and the person's choice".to_string());
    }
    let app = tidy(&decision.app);
    let title = tidy(&decision.title);
    let surface = tidy(&decision.surface);
    for field in [&app, &title, &surface, &what, &choice] {
        if boundary_looks_secret(field) {
            return Err("that looks like a secret, so it was not saved".to_string());
        }
    }
    Ok(BoundaryDecision {
        app,
        title,
        surface,
        what,
        choice,
        at: if at == 0 { now() } else { at },
    })
}

/// Encode a decision into the normal memory text field so existing
/// storage, dedup, checksum and backup recovery keep working unchanged.
pub(crate) fn encode_boundary(d: &BoundaryDecision) -> String {
    format!(
        "{BOUNDARY_PREFIX}app={} | title={} | surface={} | what={} | choice={} | at={}",
        boundary_field(&d.app, MAX_BOUNDARY_APP),
        boundary_field(&d.title, MAX_BOUNDARY_TITLE),
        boundary_field(&d.surface, MAX_BOUNDARY_SURFACE),
        boundary_field(&d.what, MAX_BOUNDARY_WHAT),
        boundary_field(&d.choice, MAX_BOUNDARY_CHOICE),
        d.at,
    )
}

/// Decode one stored boundary decision; None for anything malformed.
pub(crate) fn decode_boundary_text(text: &str, fallback_at: u64) -> Option<BoundaryDecision> {
    let rest = text.strip_prefix(BOUNDARY_PREFIX)?;
    let mut d = BoundaryDecision::default();
    let mut any = false;
    for part in rest.split(" | ") {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        match key.trim() {
            "app" => { d.app = value.to_string(); any = true; }
            "title" => { d.title = value.to_string(); any = true; }
            "surface" => { d.surface = value.to_string(); any = true; }
            "what" => { d.what = value.to_string(); any = true; }
            "choice" => { d.choice = value.to_string(); any = true; }
            "at" => { d.at = value.parse().unwrap_or(0); }
            _ => {}
        }
    }
    if !any || d.what.is_empty() || d.choice.is_empty() {
        return None;
    }
    if d.at == 0 {
        d.at = fallback_at;
    }
    Some(d)
}

/// How relevant a stored decision is for the current surface. Matching uses
/// only normalized generic surface keys and normalized app/title tokens.
/// Two explicit, different surface keys never cross-match by title alone.
pub(crate) fn boundary_match_score(d: &BoundaryDecision, app: &str, title: &str, surface: &str) -> usize {
    let q_surface = boundary_surface_key(surface);
    let d_surface = boundary_surface_key(&d.surface);
    let surface_exact = !q_surface.is_empty() && q_surface == d_surface;
    let app_overlap = shared_tokens(&words(app), &words(&d.app));
    let mut q_tokens = words(title);
    for t in words(surface) {
        if !q_tokens.contains(&t) {
            q_tokens.push(t);
        }
    }
    let mut d_tokens = words(&d.title);
    for t in words(&d.surface) {
        if !d_tokens.contains(&t) {
            d_tokens.push(t);
        }
    }
    let title_overlap = shared_tokens(&q_tokens, &d_tokens);
    if !q_surface.is_empty() && !d_surface.is_empty() && !surface_exact {
        return 0;
    }
    usize::from(surface_exact) * 6 + app_overlap * 3 + title_overlap
}

pub(crate) fn boundary_what_overlap(d: &BoundaryDecision, what: &str) -> usize {
    let asked = words(what);
    if asked.is_empty() {
        return 0;
    }
    let have = words(&d.what);
    asked.iter().filter(|w| have.iter().any(|x| x == *w)).count()
}

pub(crate) fn boundary_prompt_line(d: &BoundaryDecision) -> String {
    let mut place = String::new();
    if !d.app.is_empty() {
        place.push_str(&d.app);
    }
    if !d.title.is_empty() {
        if !place.is_empty() {
            place.push_str(" / ");
        }
        place.push_str(&d.title);
    }
    if !d.surface.is_empty() {
        if !place.is_empty() {
            place.push_str(" / ");
        }
        place.push_str("surface: ");
        place.push_str(&d.surface);
    }
    if place.is_empty() {
        place.push_str("unknown surface");
    }
    format!("- On {place}: {} -> person chose: {}", d.what, d.choice)
}

/// Rank already-recorded decisions for a query and assemble the bounded
/// plain-prompt block. Returns the block and the memory/event ids that fit.
pub(crate) fn boundary_guidance_block(
    mut candidates: Vec<(u64, BoundaryDecision)>,
    app: &str,
    title: &str,
    surface: &str,
    what: &str,
    max_chars: usize,
) -> (String, Vec<u64>) {
    if max_chars == 0 || BOUNDARY_GUIDANCE_HEADER.chars().count() >= max_chars {
        return (String::new(), Vec::new());
    }
    let mut ranked: Vec<((usize, usize, u64), u64, BoundaryDecision)> = Vec::new();
    for (id, d) in candidates.drain(..) {
        let score = boundary_match_score(&d, app, title, surface);
        if score == 0 {
            continue;
        }
        let rank = (score, boundary_what_overlap(&d, what), d.at);
        ranked.push((rank, id, d));
    }
    if ranked.is_empty() {
        return (String::new(), Vec::new());
    }
    ranked.sort_by(|a, b| {
        b.0.0.cmp(&a.0.0)
            .then(b.0.1.cmp(&a.0.1))
            .then(b.0.2.cmp(&a.0.2))
            .then(a.1.cmp(&b.1))
    });
    let mut block = BOUNDARY_GUIDANCE_HEADER.to_string();
    let mut used_ids: Vec<u64> = Vec::new();
    let mut seen_lines: Vec<String> = Vec::new();
    for (_, id, d) in ranked {
        let line = format!("\n{}", boundary_prompt_line(&d));
        if seen_lines.contains(&line) {
            continue;
        }
        if block.chars().count() + line.chars().count() <= max_chars {
            block.push_str(&line);
            seen_lines.push(line);
            used_ids.push(id);
        } else if used_ids.is_empty() {
            let room = max_chars.saturating_sub(block.chars().count());
            if room > 16 {
                block.push_str(&cut(&line, room));
                used_ids.push(id);
            }
            break;
        }
    }
    if used_ids.is_empty() {
        return (String::new(), Vec::new());
    }
    (block, used_ids)
}


/// FNV-1a over a canonical rendering of the entries: enough to notice a
/// torn or tampered file, no dependency needed.
fn checksum(entries: &[MemoryEntry], next_id: u64) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(next_id.to_string().as_bytes());
    for e in entries {
        feed(format!("\n{}|{}|{}|{}|{}|{}|{}", e.id, e.kind.as_str(), e.text,
                     e.tags.join(","), e.created, e.last_used, e.uses).as_bytes());
    }
    format!("{h:016x}")
}

/// Parse and sanitize one memory file body (any schema version we know).
/// Broken entries are dropped, secrets never resurrect, a checksum
/// mismatch (when present) rejects the whole body so the caller can
/// fall back to a backup.
fn parse(raw: &str) -> Result<(Vec<MemoryEntry>, u64, bool), String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| format!("not readable memory: {e}"))?;
    if !v.is_object() {
        return Err("memory file is not an object".into());
    }
    if v["version"].as_u64().unwrap_or(1) > SCHEMA_VERSION {
        return Err("memory file is from a newer Swooplet".into());
    }
    let mut entries: Vec<MemoryEntry> = Vec::new();
    let mut next_id = v["next_id"].as_u64().unwrap_or(1).max(1);
    if let Some(list) = v["memories"].as_array() {
        for item in list {
            let (Some(id), Some(kind), Some(text)) = (
                item["id"].as_u64(),
                item["kind"].as_str().and_then(Kind::parse),
                item["text"].as_str(),
            ) else { continue };
            let text = cut(&tidy(text), MAX_TEXT_CHARS);
            let raw_tags: Vec<&str> = item["tags"]
                .as_array()
                .map(|a| a.iter().filter_map(|t| t.as_str()).collect())
                .unwrap_or_default();
            let boundary = raw_tags.iter().any(|t| *t == BOUNDARY_TAG);
            let safe = if boundary {
                decode_boundary_text(&text, 0).is_some_and(|d| {
                    ![&d.app, &d.title, &d.surface, &d.what, &d.choice]
                        .iter()
                        .any(|f| boundary_looks_secret(f))
                })
            } else {
                !looks_secret(&text)
            };
            if text.is_empty() || !safe || entries.iter().any(|e| e.id == id) {
                continue;
            }
            let mut tags: Vec<String> = Vec::new();
            if let Some(a) = item["tags"].as_array() {
                for t in a.iter().filter_map(|t| t.as_str()) {
                    let t = cut(&tidy(t).to_lowercase(), 40);
                    if !t.is_empty() && !looks_secret(&t) && !tags.contains(&t) && tags.len() < MAX_TAGS {
                        tags.push(t);
                    }
                }
            }
            entries.push(MemoryEntry {
                id, kind, text, tags,
                created: item["created"].as_u64().unwrap_or(0),
                last_used: item["last_used"].as_u64().unwrap_or(0),
                uses: item["uses"].as_u64().unwrap_or(0),
            });
            next_id = next_id.max(id + 1);
            if entries.len() >= MAX_ENTRIES { break; }
        }
    }
    if let Some(want) = v["checksum"].as_str() {
        if want != checksum(&entries, next_id) {
            return Err("memory checksum mismatch".into());
        }
    }
    // One thing remembered twice is one memory: merge duplicates an
    // older build stored, whatever kind they were filed under.
    let mut kept: Vec<MemoryEntry> = Vec::new();
    for e in entries {
        if let Some(old) = kept.iter_mut().find(|k| same_memory(&k.text, &e.text)) {
            for tag in e.tags {
                if !old.tags.contains(&tag) && old.tags.len() < MAX_TAGS { old.tags.push(tag); }
            }
            old.uses += e.uses;
            old.last_used = old.last_used.max(e.last_used);
            old.created = old.created.min(e.created);
        } else { kept.push(e); }
    }
    Ok((kept, next_id, v["paused"].as_bool().unwrap_or(false)))
}

/// Cross-process write lock: a create-new lock file, spun on briefly,
/// broken when stale, and given up on (proceeding unlocked) rather than
/// ever blocking or crashing memory.
struct FileLock { path: PathBuf, held: bool }
impl FileLock {
    fn acquire(folder: &Path) -> FileLock {
        let path = folder.join(".memory.lock");
        for _ in 0..500 {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = writeln!(f, "{}", std::process::id());
                    return FileLock { path, held: true };
                }
                Err(_) => {
                    let stale = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .map(|t| t.elapsed().map(|d| d.as_secs() > 15).unwrap_or(false))
                        .unwrap_or(false);
                    if stale { let _ = std::fs::remove_file(&path); continue; }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
        eprintln!("swooplet memory: write lock busy, saving without it");
        FileLock { path, held: false }
    }
}
impl Drop for FileLock {
    fn drop(&mut self) {
        if self.held { let _ = std::fs::remove_file(&self.path); }
    }
}

impl Memory {
    /// Open (creating if needed) the memory folder and load what is
    /// there. On by default: a fresh folder just works, and a corrupt
    /// or truncated file is quarantined with the latest good backup
    /// restored instead of memory silently turning off. Only a folder
    /// that cannot be created is an error.
    pub fn open(folder: &Path) -> Result<Memory, String> {
        std::fs::create_dir_all(folder)
            .map_err(|e| format!("cannot make the memory folder {}: {e}", folder.display()))?;
        let mut memory = Memory { folder: folder.to_path_buf(), entries: Vec::new(), next_id: 1, paused: false };
        let path = memory.path();
        match std::fs::read_to_string(&path) {
            Ok(raw) if !raw.trim().is_empty() => match parse(&raw) {
                Ok((entries, next_id, paused)) => {
                    memory.entries = entries;
                    memory.next_id = next_id;
                    memory.paused = paused;
                    // Migrate an old plain (v1, no checksum) file in place.
                    if !raw.contains("\"checksum\"") {
                        let _lock = FileLock::acquire(folder);
                        let _ = memory.save();
                    }
                    return Ok(memory);
                }
                Err(e) => {
                    eprintln!("swooplet memory: {} is corrupt ({e}); recovering", path.display());
                    let quarantine = folder.join(format!(
                        "{FILE_NAME}.corrupt-{}-{}", now(), std::process::id()));
                    let _ = std::fs::rename(&path, &quarantine);
                }
            },
            Ok(_) => {} // empty file: fresh, or truncated to nothing; backups below decide
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("swooplet memory: cannot read {}: {e}; recovering", path.display()),
        }
        // Main file missing/corrupt/empty: restore the latest good backup.
        for n in 1..=BACKUPS_KEPT {
            let bak = folder.join(format!("{FILE_NAME}.bak{n}"));
            if let Ok(raw) = std::fs::read_to_string(&bak) {
                if let Ok((entries, next_id, paused)) = parse(&raw) {
                    eprintln!("swooplet memory: restored {} memories from {}", entries.len(), bak.display());
                    memory.entries = entries;
                    memory.next_id = next_id;
                    memory.paused = paused;
                    let _lock = FileLock::acquire(folder);
                    let _ = memory.save();
                    return Ok(memory);
                }
            }
        }
        Ok(memory) // nothing good to restore: start empty, memory stays on
    }

    /// Re-read the file under the write lock so two processes (or
    /// threads with their own handle) remembering at once merge
    /// instead of overwriting each other. Best effort: an unreadable
    /// file keeps the in-memory state, which the next save rewrites.
    fn reload(&mut self) {
        if let Ok(raw) = std::fs::read_to_string(self.path()) {
            if !raw.trim().is_empty() {
                if let Ok((entries, next_id, paused)) = parse(&raw) {
                    self.entries = entries;
                    self.next_id = next_id;
                    self.paused = paused;
                }
            }
        }
    }

    /// The file the memories live in (for showing in Settings).
    pub fn path(&self) -> PathBuf {
        self.folder.join(FILE_NAME)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every memory, oldest first. For a Settings list.
    pub fn list(&self) -> &[MemoryEntry] {
        &self.entries
    }

    /// Paused by the person: [`Memory::recall`] says nothing and nothing
    /// new is stored until it is switched back on.
    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn set_paused(&mut self, paused: bool) -> Result<(), String> {
        if self.paused == paused {
            return Ok(());
        }
        self.paused = paused;
        if let Err(e) = self.save() {
            self.paused = !paused;
            return Err(e);
        }
        Ok(())
    }

    /// Change one memory. False when there was no such id. The same
    /// secret rule as [`Memory::remember`] applies.
    pub fn edit(&mut self, id: u64, kind: Kind, text: &str, tags: &[&str]) -> Result<bool, String> {
        let text = cut(&tidy(text), MAX_TEXT_CHARS);
        if text.is_empty() {
            return Err("a memory cannot be empty".to_string());
        }
        if looks_secret(&text) || tags.iter().any(|t| looks_secret(t)) {
            return Err("that looks like a secret, so it was not saved".to_string());
        }
        if self.entries.iter().any(|e| e.id != id && same_memory(&e.text, &text)) {
            return Err("that is already remembered".to_string());
        }
        let mut clean_tags: Vec<String> = Vec::new();
        for tag in tags {
            let tag = cut(&tidy(tag).to_lowercase(), 40);
            if !tag.is_empty() && !clean_tags.contains(&tag) && clean_tags.len() < MAX_TAGS {
                clean_tags.push(tag);
            }
        }
        let before = self.entries.clone();
        let Some(e) = self.entries.iter_mut().find(|e| e.id == id) else {
            return Ok(false);
        };
        e.kind = kind;
        e.text = text;
        e.tags = clean_tags;
        e.last_used = now();
        if let Err(err) = self.save() {
            self.entries = before;
            return Err(err);
        }
        Ok(true)
    }

    /// Forget everything at once. The pause choice stays as it is.
    pub fn clear(&mut self) -> Result<(), String> {
        let before = std::mem::take(&mut self.entries);
        if let Err(e) = self.save() {
            self.entries = before;
            return Err(e);
        }
        Ok(())
    }

    /// All of it as one JSON document, the same shape as the file, for
    /// exporting or for showing on the phone.
    pub fn snapshot(&self) -> Value {
        json!({
            "paused": self.paused,
            "memories": self.entries.iter().map(|e| json!({
                "id": e.id,
                "kind": e.kind.as_str(),
                "text": e.text,
                "tags": e.tags,
                "created": e.created,
                "last_used": e.last_used,
                "uses": e.uses,
            })).collect::<Vec<_>>(),
        })
    }

    /// The export file's contents.
    pub fn export_json(&self) -> String {
        let mut v = self.snapshot();
        v["version"] = json!(1);
        serde_json::to_string_pretty(&v).unwrap_or_default()
    }

    /// Remember one thing. Returns its id. Remembering the same thing
    /// again (same words, any kind) merges tags and counts as a use
    /// instead of duplicating.
    /// Text that looks like a secret is refused.
    pub fn remember(&mut self, kind: Kind, text: &str, tags: &[&str]) -> Result<u64, String> {
        if self.paused {
            return Err("Memory is paused, so that was not remembered. Switch it back on in Settings".to_string());
        }
        let text = cut(&tidy(text), MAX_TEXT_CHARS);
        if text.is_empty() {
            return Err("nothing to remember".to_string());
        }
        if tags.iter().any(|t| looks_secret(t)) {
            return Err("that looks like a secret, so it was not remembered".to_string());
        }
        if tags.iter().any(|t| *t == BOUNDARY_TAG) {
            let Some(d) = decode_boundary_text(&text, now()) else {
                return Err("that boundary record is not valid".to_string());
            };
            if [&d.app, &d.title, &d.surface, &d.what, &d.choice].iter().any(|f| boundary_looks_secret(f)) {
                return Err("that looks like a secret, so it was not remembered".to_string());
            }
        } else if looks_secret(&text) {
            return Err("that looks like a secret, so it was not remembered".to_string());
        }
        let mut clean_tags: Vec<String> = Vec::new();
        for tag in tags {
            let tag = cut(&tidy(tag).to_lowercase(), 40);
            if !tag.is_empty() && !clean_tags.contains(&tag) && clean_tags.len() < MAX_TAGS {
                clean_tags.push(tag);
            }
        }
        let _lock = FileLock::acquire(&self.folder);
        self.reload();
        let before = self.entries.clone();
        let at = now();
        let id = if let Some(old) = self
            .entries
            .iter_mut()
            .find(|e| same_memory(&e.text, &text))
        {
            for tag in clean_tags {
                if !old.tags.contains(&tag) && old.tags.len() < MAX_TAGS {
                    old.tags.push(tag);
                }
            }
            old.uses += 1;
            old.last_used = at;
            old.id
        } else {
            let id = self.next_id;
            self.next_id += 1;
            self.entries.push(MemoryEntry {
                id,
                kind,
                text,
                tags: clean_tags,
                created: at,
                last_used: at,
                uses: 0,
            });
            id
        };
        // Keep the store bounded: drop the least used, oldest, least
        // standing memories first.
        while self.entries.len() > MAX_ENTRIES {
            let worst = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| (e.kind.standing(), e.uses, e.last_used))
                .map(|(i, _)| i)
                .unwrap_or(0);
            self.entries.remove(worst);
        }
        if let Err(e) = self.save() {
            self.entries = before;
            return Err(e);
        }
        Ok(id)
    }

    /// Forget one memory by id. False when there was no such id.
    pub fn forget(&mut self, id: u64) -> Result<bool, String> {
        let _lock = FileLock::acquire(&self.folder);
        self.reload();
        let before = self.entries.clone();
        self.entries.retain(|e| e.id != id);
        if self.entries.len() == before.len() {
            return Ok(false);
        }
        if let Err(e) = self.save() {
            self.entries = before;
            return Err(e);
        }
        Ok(true)
    }

    /// The memories that matter for `query`, as a short block of text of at
    /// most `max_chars` characters (empty when nothing is worth saying).
    /// Ranked by tag and word overlap, then kind, recency and past use.
    /// Included memories count as used. Pass [`DEFAULT_RECALL_CHARS`] for
    /// the usual planner-sized block.
    pub fn recall(&mut self, query: &str, max_chars: usize) -> String {
        if self.paused || max_chars == 0 || self.entries.is_empty() {
            return String::new();
        }
        let asked = words(query);
        let at = now();
        let is_lesson = |e: &MemoryEntry| e.tags.iter().any(|t| t == "lesson");
        let mut ranked: Vec<(f64, usize)> = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            // Boundary decisions are structured data with their own
            // restricted guidance API; keep them out of generic recall.
            if is_boundary_entry(e) {
                continue;
            }
            let mut overlap = 0.0;
            for tag in &e.tags {
                if words(tag).iter().any(|t| asked.iter().any(|q| same_word(q, t))) {
                    overlap += 4.0;
                }
            }
            for w in words(&e.text) {
                if asked.iter().any(|q| same_word(q, &w)) {
                    overlap += 2.0;
                }
            }
            if asked.iter().any(|q| q == e.kind.as_str()) {
                overlap += 1.0;
            }
            if !asked.is_empty() && overlap == 0.0 && !e.kind.standing() {
                continue;
            }
            let age_days = at.saturating_sub(e.last_used.max(e.created)) as f64 / 86_400.0;
            // Failure lessons are useful when the query touches them, but must
            // not crowd out the person's actual rules/preferences forever:
            // they rank below an equally relevant normal memory.
            let failure_penalty = if is_lesson(e) { 0.9 } else { 0.0 };
            let score = overlap
                + e.kind.weight()
                - failure_penalty
                + 2.0 / (1.0 + age_days / 30.0)
                + (e.uses as f64).ln_1p() * 0.5;
            ranked.push((score, i));
        }
        ranked.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(self.entries[b.1].last_used.cmp(&self.entries[a.1].last_used))
                .then(self.entries[a.1].id.cmp(&self.entries[b.1].id))
        });

        let head = "Remembered from before (follow corrections and rules):";
        if head.chars().count() >= max_chars {
            return String::new();
        }
        let mut block = head.to_string();
        let mut used: Vec<usize> = Vec::new();
        let mut failures_used = 0usize;
        for (_, i) in ranked {
            let e = &self.entries[i];
            if is_lesson(e) {
                if failures_used >= 2 {
                    continue; // standing rules/preferences and fresh procedures win
                }
                failures_used += 1;
            }
            let line = format!("\n- [{}] {}", e.kind.as_str(), e.text);
            if block.chars().count() + line.chars().count() <= max_chars {
                block.push_str(&line);
                used.push(i);
            } else if used.is_empty() {
                // Even the best memory does not fit whole: say as much of
                // it as fits rather than nothing.
                let room = max_chars - block.chars().count();
                if room > 12 {
                    block.push_str(&cut(&line, room - 1));
                    block.push('…');
                    used.push(i);
                }
                break;
            }
            // Otherwise skip it and let a shorter memory fill the space.
        }
        if used.is_empty() {
            return String::new();
        }
        let used_ids: Vec<u64> = used.iter().map(|&i| self.entries[i].id).collect();
        {
            let _lock = FileLock::acquire(&self.folder);
            self.reload();
            for e in self.entries.iter_mut().filter(|e| used_ids.contains(&e.id)) {
                e.uses += 1;
                e.last_used = at;
            }
            let _ = self.save(); // use counts are nice to keep, never vital
        }
        block
    }

    /// Learn from an explicit correction. `said` is what the person said,
    /// `did` what Swooplet had just done. Both are required; questions,
    /// one-token utterances and secrets are ignored. The same correction
    /// said again merges into the one entry.
    pub fn learn_from_correction(&mut self, said: &str, did: &str) -> Result<Option<u64>, String> {
        let (said, did) = (tidy(said), tidy(did));
        if self.paused
            || said.is_empty()
            || did.is_empty()
            || said.split_whitespace().count() < 2
            || said.trim_end().ends_with('?')
        {
            return Ok(None);
        }
        // Already known: one entry, and saying it again is just a use.
        if let Some((id, kind, text)) = self
            .entries
            .iter()
            .find(|e| same_memory(&e.text, &said))
            .map(|e| (e.id, e.kind, e.text.clone()))
        {
            return Ok(Some(self.remember(kind, &text, &[]).unwrap_or(id)));
        }
        let text = format!("{said} (before, it wrongly did: {})", cut(&did, 160));
        match self.remember(Kind::Correction, &text, &[]) {
            Ok(id) => Ok(Some(id)),
            Err(e) if e.contains("secret") => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Learn from a failure so the same failure is not repeated: what was
    /// asked, why it failed, and a concrete next-time hint, stored as a
    /// correction the planner recalls before retrying. Repeating the
    /// identical failure merges and counts as a use.
    pub fn learn_from_failure(&mut self, said: &str, why: &str, did: &[String]) -> Result<Option<u64>, String> {
        let (said, why) = (tidy(said), tidy(why));
        if said.is_empty() || why.is_empty() {
            return Ok(None);
        }
        let hint = "check what is already open and the current screen, verify each step, and try a different concrete next step instead of repeating the same attempt";
        let mut text = format!(
            "Lesson: when asked \"{}\", it failed: {}. Next time: {hint}.",
            cut(&said, 120),
            cut(&why, 140)
        );
        if !did.is_empty() {
            text.push_str(&format!(" (It had done: {})", cut(&did.join(", "), 120)));
        }
        match self.remember(Kind::Correction, &text, &["lesson"]) {
            Ok(id) => Ok(Some(id)),
            Err(e) if e.contains("secret") => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Learn a proven recipe from a success when at least two actions were
    /// recorded, so a repeated job starts from what already worked.
    pub fn learn_from_success(&mut self, said: &str, did: &[String]) -> Result<Option<u64>, String> {
        let said = tidy(said);
        let useful: Vec<&String> = did.iter().filter(|d| !d.trim().is_empty()).collect();
        if said.is_empty() || useful.len() < 2 {
            return Ok(None);
        }
        let text = format!(
            "Recipe that worked for \"{}\": {}.",
            cut(&said, 140),
            cut(&useful.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("; "), 240)
        );
        match self.remember(Kind::Procedure, &text, &[]) {
            Ok(id) => Ok(Some(id)),
            Err(e) if e.contains("secret") => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Continuous screen learning: notice what app and window the person
    /// is using and keep a short, privacy-filtered note in memory. Secrets
    /// (key shapes, card numbers, credential assignments) are skipped; no
    /// hardcoded site or app-name list is consulted. Runs all day while the
    /// app is open; the caller decides when the setting or pause is off.
    pub fn learn_from_screen(&mut self, app: &str, title: &str) -> Result<Option<u64>, String> {
        if self.paused {
            return Ok(None);
        }
        let clean = |s: &str| tidy(&s.replace('\u{2014}', "-").replace('\u{2013}', "-"));
        let app = clean(app);
        let title = clean(title);
        if app.is_empty() && title.is_empty() {
            return Ok(None);
        }
        let low = format!("{} {}", app, title).to_lowercase();
        if looks_secret(&low) {
            return Ok(None);
        }
        // Keep a stable short label for the app and page. Repeated
        // observations merge through Memory::remember (uses count rises)
        // rather than filling the store with duplicates.
        let text = if app.is_empty() {
            format!("On screen: {title}")
        } else if title.is_empty() {
            format!("On screen: {app}")
        } else {
            format!("On screen: {app} - {title}")
        };
        // Screen memories are episodes: useful for recall ("what was I
        // looking at?") but never standing instructions.
        let id = self.remember(Kind::Episode, &text, &["screen"])?;
        Ok(Some(id))
    }

    /// Record one boundary/consent/verification decision as plain data,
    /// never as a rule or action filter. Stored as a `Kind::App` memory
    /// with an internal marker tag, persisted by the normal checked memory
    /// file. `app`, `title` and `surface` may be empty; `what` and `choice`
    /// are required. A decision that looks like it carries a secret is
    /// refused, and nothing is stored while memory is paused. Returns the
    /// memory id.
    ///
    /// Runtime call: after the person chooses at an interruption, consent
    /// or verification boundary, call this with the front app/title, an
    /// optional generic surface key (host/route), what was in the way and
    /// what they chose. Later turns use [`Memory::recall_boundaries`].
    pub fn remember_boundary(&mut self, decision: &BoundaryDecision) -> Result<u64, String> {
        let at = if decision.at == 0 { now() } else { decision.at };
        let d = prepare_boundary(decision, at)?;
        self.remember(Kind::App, &encode_boundary(&d), &[BOUNDARY_TAG])
    }

    /// Relevant prior boundary choices for a current surface as a short
    /// plain-text block for the model to consider; empty when nothing
    /// matches, memory is paused, or `max_chars` is too small. Matching
    /// uses only the normalized generic surface key and normalized
    /// app/title tokens (no hardcoded site names or phrase tables), and an
    /// explicitly different surface does not leak another surface's
    /// title-only match. The header tells the model these are prior
    /// choices to consider, not permission to auto-act or bypass a
    /// boundary. Included decisions count as used.
    ///
    /// `app`, `title`, `surface` describe the current screen; `what` is the
    /// current interruption description (used only to rank same-surface
    /// matches). Pass [`DEFAULT_BOUNDARY_CHARS`] for the usual prompt-sized
    /// block. See [`crate::context::Context::recall_boundaries`] for the
    /// rolling-context copy.
    pub fn recall_boundaries(
        &mut self,
        app: &str,
        title: &str,
        surface: &str,
        what: &str,
        max_chars: usize,
    ) -> String {
        if self.paused || max_chars == 0 || self.entries.is_empty() {
            return String::new();
        }
        let candidates: Vec<(u64, BoundaryDecision)> = self
            .entries
            .iter()
            .filter(|e| is_boundary_entry(e))
            .filter_map(|e| decode_boundary_text(&e.text, e.created).map(|d| (e.id, d)))
            .collect();
        let (block, used_ids) = boundary_guidance_block(candidates, app, title, surface, what, max_chars);
        if used_ids.is_empty() {
            return String::new();
        }
        let at = now();
        let _lock = FileLock::acquire(&self.folder);
        self.reload();
        for e in self.entries.iter_mut().filter(|e| used_ids.contains(&e.id)) {
            e.uses += 1;
            e.last_used = at;
        }
        let _ = self.save(); // use counts are nice to keep, never vital
        block
    }

    /// Atomic save: rotate the current good file into the backups,
    /// write a unique temp file beside it, fsync, rename over, fsync
    /// the folder. A crash anywhere leaves either the old or the new
    /// complete file, plus backups. Callers hold the write lock.
    fn save(&self) -> Result<(), String> {
        let v = json!({
            "version": SCHEMA_VERSION,
            "next_id": self.next_id,
            "paused": self.paused,
            "checksum": checksum(&self.entries, self.next_id),
            "memories": self.entries.iter().map(|e| json!({
                "id": e.id,
                "kind": e.kind.as_str(),
                "text": e.text,
                "tags": e.tags,
                "created": e.created,
                "last_used": e.last_used,
                "uses": e.uses,
            })).collect::<Vec<_>>(),
        });
        let body = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
        // Rotate backups, but only from a main file that still parses,
        // so a corrupt main can never evict a good backup.
        if let Ok(raw) = std::fs::read_to_string(self.path()) {
            if parse(&raw).is_ok() {
                for n in (1..BACKUPS_KEPT).rev() {
                    let _ = std::fs::rename(
                        self.folder.join(format!("{FILE_NAME}.bak{n}")),
                        self.folder.join(format!("{FILE_NAME}.bak{}", n + 1)));
                }
                let _ = std::fs::copy(self.path(), self.folder.join(format!("{FILE_NAME}.bak1")));
            }
        }
        use std::sync::atomic::{AtomicU64, Ordering};
        static TMP: AtomicU64 = AtomicU64::new(0);
        let tmp = self.folder.join(format!(
            ".{FILE_NAME}.tmp-{}-{}", std::process::id(), TMP.fetch_add(1, Ordering::Relaxed)));
        let write = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, self.path())?;
            #[cfg(unix)]
            std::fs::File::open(&self.folder)?.sync_all()?;
            Ok(())
        })();
        if let Err(e) = write {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("cannot save memory in {}: {e}", self.folder.display()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn folder(name: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join(format!("swooplet-memory-test-{}-{name}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn recall_ranks_tags_and_words_first() {
        let dir = folder("ranking");
        let mut m = Memory::open(&dir).unwrap();
        m.remember(Kind::Episode, "Opened Chrome for the news yesterday", &["browser"]).unwrap();
        let firefox = m
            .remember(Kind::Rule, "Use Firefox as the browser", &["browser", "firefox"])
            .unwrap();
        m.remember(Kind::Preference, "Likes tea without sugar", &["drink"]).unwrap();

        let block = m.recall("open the browser and search", DEFAULT_RECALL_CHARS);
        let firefox_at = block.find("Firefox").expect("firefox recalled");
        let chrome_at = block.find("Chrome").expect("chrome recalled");
        assert!(firefox_at < chrome_at, "best match first:\n{block}");
        assert!(block.starts_with("Remembered from before"));
        // Recalling counts as a use.
        assert_eq!(m.list().iter().find(|e| e.id == firefox).unwrap().uses, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn standing_rules_recall_without_a_match_but_episodes_do_not() {
        let dir = folder("standing");
        let mut m = Memory::open(&dir).unwrap();
        m.remember(Kind::Rule, "Always ask before sending email", &[]).unwrap();
        m.remember(Kind::Episode, "Sent the report on Tuesday", &[]).unwrap();
        let block = m.recall("play some music", DEFAULT_RECALL_CHARS);
        assert!(block.contains("Always ask"), "{block}");
        assert!(!block.contains("Tuesday"), "{block}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn forget_removes_and_reports() {
        let dir = folder("forget");
        let mut m = Memory::open(&dir).unwrap();
        let id = m.remember(Kind::Person, "Mesut likes short answers", &["mesut"]).unwrap();
        assert!(m.forget(id).unwrap());
        assert!(!m.forget(id).unwrap());
        assert!(m.is_empty());
        assert_eq!(m.recall("mesut", DEFAULT_RECALL_CHARS), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn secrets_are_rejected() {
        let dir = folder("secrets");
        let mut m = Memory::open(&dir).unwrap();
        for text in [
            "the wifi password is hunter2",
            "use token abc123 for the site",
            "api key: zzz999",
            "secret: ab12",
            "password=alpha42",
            "key sk-1234567890abcdefghij",
            "4111 1111 1111 1111",
        ] {
            assert!(m.remember(Kind::Rule, text, &[]).is_err(), "accepted: {text}");
        }
        assert!(m.is_empty());
        // Ordinary long words and numbers are fine.
        assert!(m.remember(Kind::App, "LibreOffice Writer is installed", &[]).is_ok());
        assert!(m.remember(Kind::Episode, "Ordered 123456789012 things", &[]).is_ok());
        let saved = std::fs::read_to_string(m.path()).unwrap();
        assert!(!saved.contains("hunter2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn memories_survive_reopen() {
        let dir = folder("persist");
        let id = {
            let mut m = Memory::open(&dir).unwrap();
            let id = m
                .remember(Kind::Procedure, "Invoices: open Files, then the Invoices folder", &["invoice"])
                .unwrap();
            let _ = m.recall("find an invoice", DEFAULT_RECALL_CHARS);
            id
        };
        let mut m = Memory::open(&dir).unwrap();
        assert_eq!(m.len(), 1);
        let e = &m.list()[0];
        assert_eq!(e.id, id);
        assert_eq!(e.kind, Kind::Procedure);
        assert_eq!(e.tags, vec!["invoice".to_string()]);
        assert_eq!(e.uses, 1);
        assert!(e.created > 0 && e.last_used >= e.created);
        // Ids keep climbing after a reopen, never reuse a forgotten one.
        assert!(m.forget(id).unwrap());
        let next = m.remember(Kind::Rule, "Ask before deleting files", &[]).unwrap();
        assert!(next > id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failure_lessons_do_not_crowd_out_rules_and_recalls() {
        let dir = folder("failcap");
        let mut m = Memory::open(&dir).unwrap();
        for i in 0..6 {
            m.remember(Kind::Correction, &format!("Lesson (browser {i}): when asked \"open tab\", it failed: can't find. Next time: check the tab"), &["browser", "lesson"]).unwrap();
        }
        m.remember(Kind::Rule, "Use the blue Chromium window for WhatsApp", &["whatsapp"]).unwrap();
        let block = m.recall("open browser tab", DEFAULT_RECALL_CHARS);
        assert!(block.contains("blue Chromium"), "standing rule must survive:\n{block}");
        assert!(block.matches("it failed:").count() <= 2, "failure lessons capped:\n{block}");
        // Generic case folding and tokenization still finds a tagged lesson.
        m.remember(Kind::Correction, "Use the quux palette on the main display", &["quux"]).unwrap();
        let found = m.recall("open the QUUX palette", DEFAULT_RECALL_CHARS);
        assert!(found.contains("quux palette"), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recall_respects_the_budget() {
        let dir = folder("budget");
        let mut m = Memory::open(&dir).unwrap();
        for i in 0..30 {
            m.remember(
                Kind::Rule,
                &format!("Rule number {i} about the browser and quite a lot of other words to fill space up"),
                &["browser"],
            )
            .unwrap();
        }
        for most in [1200, 300, 120, 60] {
            let block = m.recall("browser", most);
            assert!(block.chars().count() <= most, "{most}: {} chars", block.chars().count());
        }
        assert!(!m.recall("browser", 300).is_empty());
        assert_eq!(m.recall("browser", 0), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn learning_from_corrections() {
        let dir = folder("correction");
        let mut m = Memory::open(&dir).unwrap();
        assert_eq!(m.learn_from_correction("open the browser", "").unwrap(), None);
        let id = m
            .learn_from_correction("no, use Firefox instead", "opened Chrome")
            .unwrap()
            .expect("correction stored");
        let e = m.list().iter().find(|e| e.id == id).unwrap();
        assert_eq!(e.kind, Kind::Correction);
        assert!(e.text.contains("Firefox") && e.text.contains("Chrome"), "{}", e.text);
        assert!(m.learn_from_correction("switch to the other window", "opened the wrong one").unwrap().is_some());
        // The same correction again, after a different mistake, is the
        // same one memory, not a second copy.
        let again = m
            .learn_from_correction("No, use Firefox instead.", "opened Safari")
            .unwrap()
            .expect("correction recognised again");
        assert_eq!(again, id);
        assert_eq!(m.list().iter().filter(|e| e.text.contains("Firefox")).count(), 1);
        // Explicit preferences deduplicate by the same normalized key.
        let pref = m.remember(Kind::Preference, "The main display is preferred", &[]).unwrap();
        assert_eq!(m.remember(Kind::Preference, "the main display is preferred.", &[]).unwrap(), pref);
        assert_eq!(m.list().iter().filter(|e| e.text.to_lowercase().contains("main display")).count(), 1);
        // Questions, empty context and one-token corrections are not lessons.
        assert_eq!(m.learn_from_correction("never mind", "").unwrap(), None);
        assert_eq!(m.learn_from_correction("no", "").unwrap(), None);
        assert_eq!(m.learn_from_correction("no", "opened something").unwrap(), None);
        assert_eq!(m.learn_from_correction("why do you always do that?", "opened something").unwrap(), None);
        // A correction carrying a secret stores nothing and does not fail.
        let before = m.len();
        assert_eq!(m.learn_from_correction("no, the password is hunter2", "opened something").unwrap(), None);
        assert_eq!(m.len(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pause_stops_recall_and_storing_and_survives_reopen() {
        let dir = folder("paused");
        let mut m = Memory::open(&dir).unwrap();
        m.remember(Kind::Rule, "Use Firefox as the browser", &["browser"]).unwrap();
        m.set_paused(true).unwrap();
        assert!(m.paused());
        assert_eq!(m.recall("open the browser", DEFAULT_RECALL_CHARS), "");
        assert!(m.remember(Kind::Rule, "Ask before deleting", &[]).is_err());
        assert_eq!(m.learn_from_correction("no, use Firefox instead", "").unwrap(), None);
        assert_eq!(m.len(), 1, "nothing new was stored while paused");
        // editing and forgetting still work while paused: it is the
        // person's own list either way
        let id = m.list()[0].id;
        assert!(m.edit(id, Kind::Rule, "Use Firefox, always", &["browser"]).unwrap());
        drop(m);
        let mut m = Memory::open(&dir).unwrap();
        assert!(m.paused(), "the pause choice is kept in the file");
        m.set_paused(false).unwrap();
        assert!(m.recall("browser", DEFAULT_RECALL_CHARS).contains("Firefox"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_changes_one_memory_and_keeps_the_rules() {
        let dir = folder("edit");
        let mut m = Memory::open(&dir).unwrap();
        let id = m.remember(Kind::Preference, "Answers in French", &["language"]).unwrap();
        m.remember(Kind::Rule, "Ask before sending email", &[]).unwrap();
        assert!(m.edit(id, Kind::Preference, "Answers in formal French", &["language", "french"]).unwrap());
        let e = m.list().iter().find(|e| e.id == id).unwrap();
        assert_eq!(e.text, "Answers in formal French");
        assert_eq!(e.tags.len(), 2);
        assert!(!m.edit(9999, Kind::Rule, "nothing", &[]).unwrap(), "no such id");
        assert!(m.edit(id, Kind::Rule, "the password is hunter2", &[]).is_err(), "secrets stay out");
        assert!(m.edit(id, Kind::Rule, "ask before sending email", &[]).is_err(), "no duplicates by editing");
        assert!(m.edit(id, Kind::Preference, "  ", &[]).is_err(), "not empty");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_and_clear() {
        let dir = folder("export");
        let mut m = Memory::open(&dir).unwrap();
        m.remember(Kind::Person, "Mesut likes short answers", &["mesut"]).unwrap();
        let v: Value = serde_json::from_str(&m.export_json()).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(v["paused"], false);
        assert_eq!(v["memories"][0]["kind"], "person");
        assert_eq!(v["memories"][0]["text"], "Mesut likes short answers");
        m.clear().unwrap();
        assert!(m.is_empty());
        drop(m);
        assert!(Memory::open(&dir).unwrap().is_empty(), "clearing is saved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fresh_install_is_on_and_a_corrupt_file_is_moved_aside() {
        let dir = folder("corrupt");
        let m = Memory::open(&dir).unwrap();
        assert!(!m.paused(), "memory is on by default");
        drop(m);
        std::fs::write(dir.join(FILE_NAME), "{not json, truncated").unwrap();
        let mut m = Memory::open(&dir).unwrap();
        assert!(m.is_empty() && !m.paused());
        // the damaged file is kept, not overwritten
        let kept: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("corrupt")).collect();
        assert_eq!(kept.len(), 1);
        assert!(std::fs::read_to_string(kept[0].path()).unwrap().contains("truncated"));
        // and memory works again straight away
        m.remember(Kind::Rule, "Use the blue Chromium for WhatsApp", &["chromium", "whatsapp"]).unwrap();
        drop(m);
        let mut m = Memory::open(&dir).unwrap();
        assert!(m.recall("message Mesut on WhatsApp", DEFAULT_RECALL_CHARS).contains("blue Chromium"),
            "recall after restart reaches the planner block");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remembering_twice_merges_instead_of_duplicating() {
        let dir = folder("dedup");
        let mut m = Memory::open(&dir).unwrap();
        let a = m.remember(Kind::Preference, "Answers in French", &["language"]).unwrap();
        let b = m.remember(Kind::Preference, "answers in french", &["french"]).unwrap();
        assert_eq!(a, b);
        assert_eq!(m.len(), 1);
        assert_eq!(m.list()[0].tags.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fresh_install_memory_is_on_by_default() {
        assert!(ENABLED_BY_DEFAULT);
        let dir = folder("default-on");
        // No setup, no opt-in: open a brand-new folder and it just works.
        let mut m = Memory::open(&dir).unwrap();
        assert!(m.is_empty());
        m.remember(Kind::Preference, "The blue Chromium is the browser to use", &["chromium"]).unwrap();
        assert!(m.recall("open the browser", DEFAULT_RECALL_CHARS).contains("blue Chromium"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_recall_reaches_the_planner_block() {
        let dir = folder("restart");
        {
            let mut m = Memory::open(&dir).unwrap();
            m.remember(Kind::App, "Use the blue Chromium, not Chrome", &["browser", "chromium"]).unwrap();
            m.remember(Kind::Person, "Mesut likes the cat story told short", &["mesut", "whatsapp"]).unwrap();
        }
        // After a restart the recalled block the planner prompt carries
        // still names both, for a WhatsApp-to-Mesut style request.
        let mut m = Memory::open(&dir).unwrap();
        let block = m.recall("open WhatsApp and tell Mesut the cat story", DEFAULT_RECALL_CHARS);
        assert!(block.contains("Mesut"), "{block}");
        let block = m.recall("open the browser", DEFAULT_RECALL_CHARS);
        assert!(block.contains("blue Chromium"), "{block}");
        // Forget survives a restart too.
        let id = m.list().iter().find(|e| e.text.contains("Mesut")).unwrap().id;
        assert!(m.forget(id).unwrap());
        let mut m = Memory::open(&dir).unwrap();
        assert!(!m.recall("tell Mesut", DEFAULT_RECALL_CHARS).contains("cat story"));
        assert_eq!(m.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_or_truncated_file_recovers_from_backup() {
        for (name, wreck) in [("corrupt", "not json at all {{{"), ("truncated", "{\"version\":2,\"memor")] {
            let dir = folder(name);
            {
                let mut m = Memory::open(&dir).unwrap();
                m.remember(Kind::Rule, "Always ask before sending", &[]).unwrap();
                m.remember(Kind::Preference, "Answers in French", &[]).unwrap();
            }
            std::fs::write(dir.join(FILE_NAME), wreck).unwrap();
            let mut m = Memory::open(&dir).unwrap(); // never an error, never off
            assert!(m.len() >= 1, "{name}: backup restored, got {}", m.len());
            assert!(m.recall("sending", DEFAULT_RECALL_CHARS).contains("Always ask"), "{name}");
            // The wreck was quarantined, not silently overwritten.
            let quarantined = std::fs::read_dir(&dir).unwrap()
                .filter_map(|e| e.ok())
                .any(|e| e.file_name().to_string_lossy().contains(".corrupt-"));
            assert!(quarantined, "{name}: corrupt file quarantined");
            // And memory keeps working afterwards.
            m.remember(Kind::Rule, "Ask before deleting", &[]).unwrap();
            assert_eq!(Memory::open(&dir).unwrap().len(), m.len());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn corrupt_with_no_backup_starts_empty_but_on() {
        let dir = folder("corrupt-nobak");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME), "garbage").unwrap();
        let mut m = Memory::open(&dir).unwrap();
        assert!(m.is_empty());
        m.remember(Kind::Preference, "Tea without sugar", &[]).unwrap();
        assert_eq!(Memory::open(&dir).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tampered_file_fails_checksum_and_recovers() {
        let dir = folder("tamper");
        {
            let mut m = Memory::open(&dir).unwrap();
            m.remember(Kind::Rule, "Always ask before sending", &[]).unwrap();
            m.remember(Kind::Rule, "Never delete without asking", &[]).unwrap();
        }
        let path = dir.join(FILE_NAME);
        let raw = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, raw.replace("Never delete", "Always delete")).unwrap();
        let m = Memory::open(&dir).unwrap();
        assert!(m.list().iter().all(|e| !e.text.contains("Always delete")),
            "tampered entry must not load: {:?}", m.list());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_plain_v1_file_loads_and_migrates() {
        let dir = folder("v1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME),
            r#"{"version":1,"next_id":7,"memories":[{"id":6,"kind":"person","text":"Mesut likes short answers","tags":["mesut"],"created":1,"last_used":1,"uses":2}]}"#).unwrap();
        let mut m = Memory::open(&dir).unwrap();
        assert_eq!(m.len(), 1);
        assert!(m.recall("mesut", DEFAULT_RECALL_CHARS).contains("short answers"));
        let raw = std::fs::read_to_string(m.path()).unwrap();
        assert!(raw.contains("\"checksum\"") && raw.contains("\"version\": 2"), "{raw}");
        let id = m.remember(Kind::Rule, "Ask first", &[]).unwrap();
        assert!(id >= 7, "ids continue from the old file, got {id}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backups_rotate_and_stay_bounded() {
        let dir = folder("backups");
        let mut m = Memory::open(&dir).unwrap();
        for i in 0..6 {
            m.remember(Kind::Episode, &format!("Thing number {i} happened"), &[]).unwrap();
        }
        for n in 1..=BACKUPS_KEPT {
            assert!(dir.join(format!("{FILE_NAME}.bak{n}")).exists(), "bak{n} exists");
        }
        assert!(!dir.join(format!("{FILE_NAME}.bak{}", BACKUPS_KEPT + 1)).exists());
        // The newest backup is the state before the last save.
        let bak = std::fs::read_to_string(dir.join(format!("{FILE_NAME}.bak1"))).unwrap();
        assert!(bak.contains("Thing number 4") && !bak.contains("Thing number 5"), "{bak}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_remembers_all_survive() {
        let dir = folder("concurrent");
        Memory::open(&dir).unwrap();
        let mut handles = Vec::new();
        for t in 0..8 {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                let mut m = Memory::open(&dir).unwrap();
                for i in 0..5 {
                    m.remember(Kind::Episode, &format!("Thread {t} note {i}"), &[]).unwrap();
                }
            }));
        }
        for h in handles { h.join().unwrap(); }
        let m = Memory::open(&dir).unwrap();
        assert_eq!(m.len(), 40, "no concurrent remember lost: {}", m.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failure_becomes_a_lesson_recalled_next_time() {
        let dir = folder("failure-loop");
        {
            let mut m = Memory::open(&dir).unwrap();
            let id = m.learn_from_failure(
                "open WhatsApp and tell Mesut the cat story",
                "I could not find the Mesut chat",
                &["Opened Chrome".to_string()]).unwrap().expect("lesson stored");
            // The same failure again merges instead of piling up.
            let again = m.learn_from_failure(
                "open WhatsApp and tell Mesut the cat story",
                "I could not find the Mesut chat",
                &["Opened Chrome".to_string()]).unwrap().unwrap();
            assert_eq!(id, again);
            assert_eq!(m.len(), 1);
            assert_eq!(m.list()[0].kind, Kind::Correction);
        }
        // After a restart, the planner block for the same job carries
        // the lesson and its generic next-step guidance.
        let mut m = Memory::open(&dir).unwrap();
        let block = m.recall("open WhatsApp and tell Mesut the cat story", DEFAULT_RECALL_CHARS);
        assert!(block.contains("it failed"), "{block}");
        assert!(block.contains("check what is already open"), "{block}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn proven_recipes_are_recalled_for_their_jobs() {
        let dir = folder("recipes");
        let mut m = Memory::open(&dir).unwrap();
        // Taught once (by correction / explicit remember), then recalled.
        m.learn_from_correction("no, Chrome is the main browser, use Chrome", "opened Firefox").unwrap();
        m.learn_from_correction(
            "no, WhatsApp is in the blue Chromium window, switch to the existing window",
            "opened a new Chrome window").unwrap();
        m.remember(Kind::Procedure,
            "Site-open recipe: focus the existing browser, Ctrl+L address bar, type the URL, Enter, wait, verify the title",
            &["website", "site", "browser"]).unwrap();
        m.learn_from_success("open the YouTube tab and make it fullscreen",
            &["Switched to the existing YouTube tab".into(), "Pressed f for fullscreen".into()]).unwrap();

        let block = m.recall("open the browser", DEFAULT_RECALL_CHARS);
        assert!(block.contains("Chrome is the main browser"), "{block}");
        let block = m.recall("open WhatsApp and message Mesut", DEFAULT_RECALL_CHARS);
        assert!(block.contains("blue Chromium"), "{block}");
        assert!(block.contains("switch to the existing window"), "{block}");
        let block = m.recall("open the website example.com", DEFAULT_RECALL_CHARS);
        assert!(block.contains("Ctrl+L"), "{block}");
        let block = m.recall("make the YouTube tab fullscreen", DEFAULT_RECALL_CHARS);
        assert!(block.contains("Recipe that worked"), "{block}");
        assert!(block.contains("existing YouTube tab"), "{block}");
        // One-off chatter is not learned as a recipe.
        assert_eq!(m.learn_from_success("thanks, that was nice", &["Said you are welcome".into()]).unwrap(), None);
        // Refusals, answers and pure look/point are never stored as "what worked".
        assert_eq!(m.learn_from_success("switch to the first tab", &["Left it alone".into()]).unwrap(), None);
        assert_eq!(m.learn_from_success("open notes", &["Answered".into()]).unwrap(), None);
        assert_eq!(m.learn_from_success("open notes", &["Here is New Tab".into()]).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn screen_learning_merges_skips_secrets_and_respects_pause() {
        let dir = folder("screen_learning");
        let mut m = Memory::open(&dir).unwrap();
        // A normal page is remembered once; seeing it again merges (uses rises).
        let a = m.learn_from_screen("Notes", "Draft").unwrap().expect("stored");
        let b = m.learn_from_screen("Notes", "Draft").unwrap().expect("merged");
        assert_eq!(a, b);
        let e = m.list().iter().find(|e| e.id == a).unwrap();
        assert!(e.text.contains("On screen: Notes - Draft"), "{}", e.text);
        assert!(e.tags.contains(&"screen".to_string()));
        assert_eq!(e.kind, Kind::Episode);
        assert_eq!(e.uses, 1, "second sighting is a use, not a duplicate");
        // Structural secrets and empty input are skipped; ordinary windows
        // are learned without an app/site name table.
        for (app, title) in [
            ("Notepad", "password is hunter2"),
            ("Browser", "key sk-abcdefghijklmnop"),
            ("", ""),
        ] {
            assert_eq!(m.learn_from_screen(app, title).unwrap(), None, "must skip {app}/{title}");
        }
        assert!(m.learn_from_screen("Zorble", "Wibble panel").unwrap().is_some());
        let before = m.len();
        // Paused stops learning entirely.
        m.set_paused(true).unwrap();
        assert_eq!(m.learn_from_screen("Editor", "notes.txt").unwrap(), None);
        m.set_paused(false).unwrap();
        assert!(m.learn_from_screen("Editor", "notes.txt").unwrap().is_some());
        assert_eq!(m.len(), before + 1);
        // A secret never reaches the store.
        assert!(!m.list().iter().any(|e| e.text.to_lowercase().contains("hunter2")));
    }

    #[test]
    fn boundary_decisions_save_recall_by_surface_and_do_not_leak() {
        let dir = folder("boundaries");
        let mut m = Memory::open(&dir).unwrap();
        let a = BoundaryDecision::new(
            "Quuxpad", "Flimflam Gate", "Zorbly.One/Consent",
            "unfamiliar interstitial", "asked a human and left it alone",
        ).with_at(1_700_000_001);
        let b = BoundaryDecision::new(
            "Blorptool", "Wibble Panel", "Narwhal.Two/Prompt",
            "different interstitial", "dismissed automatically",
        ).with_at(1_700_000_002);
        let a_id = m.remember_boundary(&a).unwrap();
        let b_id = m.remember_boundary(&b).unwrap();
        assert_ne!(a_id, b_id);

        // Retrieved by generic surface key, normalized for case/punctuation.
        let by_surface = m.recall_boundaries("", "", " zorbly.one / consent ", "", DEFAULT_BOUNDARY_CHARS);
        assert!(by_surface.contains("do not auto-act"), "{by_surface}");
        assert!(by_surface.contains("unfamiliar interstitial"), "{by_surface}");
        assert!(by_surface.contains("asked a human and left it alone"), "{by_surface}");
        assert!(!by_surface.contains("Wibble") && !by_surface.contains("dismissed automatically"), "{by_surface}");

        // Retrieved by normalized app or title tokens when no surface key is known.
        let by_app = m.recall_boundaries("QUUXPAD", "", "", "", DEFAULT_BOUNDARY_CHARS);
        assert!(by_app.contains("asked a human") && !by_app.contains("dismissed"), "{by_app}");
        let by_title = m.recall_boundaries("", "Flimflam Gate", "", "", DEFAULT_BOUNDARY_CHARS);
        assert!(by_title.contains("asked a human") && !by_title.contains("dismissed"), "{by_title}");

        // Unrelated surfaces and title-only cross-surface matches do not leak.
        assert_eq!(m.recall_boundaries("Otherapp", "Other Title", "other.example/path", "", DEFAULT_BOUNDARY_CHARS), "");
        assert_eq!(m.recall_boundaries("Otherapp", "Flimflam Gate", "other.example/path", "", DEFAULT_BOUNDARY_CHARS), "");
        // The same generic browser app on a different surface/title must not
        // pull in another site's boundary decision either.
        assert_eq!(m.recall_boundaries("Google Chrome", "Different Site", "different.site/path", "", DEFAULT_BOUNDARY_CHARS), "");
        assert_eq!(m.recall_boundaries("Google Chrome", "Flimflam Gate", "different.site/path", "", DEFAULT_BOUNDARY_CHARS), "");

        // Budget respected.
        for most in [DEFAULT_BOUNDARY_CHARS, 160, 100] {
            let block = m.recall_boundaries("Quuxpad", "Flimflam Gate", "Zorbly.One/Consent", "", most);
            assert!(block.chars().count() <= most, "{most}: {} chars", block.chars().count());
        }

        // Generic recall does not surface boundary data as a standing rule.
        assert!(!m.recall("unfamiliar interstitial Quuxpad", DEFAULT_RECALL_CHARS).contains("unfamiliar interstitial"));

        // Forgetting the memory removes its guidance.
        assert!(m.forget(a_id).unwrap());
        assert!(m.recall_boundaries("Quuxpad", "Flimflam Gate", "Zorbly.One/Consent", "", DEFAULT_BOUNDARY_CHARS).is_empty());
        assert!(m.recall_boundaries("Blorptool", "Wibble Panel", "Narwhal.Two/Prompt", "", DEFAULT_BOUNDARY_CHARS).contains("dismissed automatically"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn boundary_decision_survives_reopen_as_data() {
        let dir = folder("boundary_persist");
        let id = {
            let mut m = Memory::open(&dir).unwrap();
            m.remember_boundary(&BoundaryDecision::new(
                "Quuxpad", "Flimflam Gate", "zorbly.one/consent",
                "unfamiliar interstitial", "asked a human and left it alone",
            ).with_at(1_700_000_123)).unwrap()
        };
        let mut m = Memory::open(&dir).unwrap();
        let (kind, tags, text, created) = {
            let e = m.list().iter().find(|e| e.id == id).expect("boundary memory persisted");
            (e.kind, e.tags.clone(), e.text.clone(), e.created)
        };
        assert_eq!(kind, Kind::App);
        assert!(tags.iter().any(|t| t == BOUNDARY_TAG));
        let block = m.recall_boundaries("Quuxpad", "Flimflam Gate", "zorbly.one/consent", "unfamiliar interstitial", DEFAULT_BOUNDARY_CHARS);
        assert!(block.contains("asked a human and left it alone"), "{block}");
        let d = decode_boundary_text(&text, created).expect("encoded boundary decodes");
        assert_eq!(d.at, 1_700_000_123);
        assert_eq!(d.surface, "zorbly.one/consent");
        assert_eq!(d.choice, "asked a human and left it alone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn boundary_tamper_and_corrupt_recover_like_other_memories() {
        for (name, tamper) in [("boundary-tamper", true), ("boundary-corrupt", false)] {
            let dir = folder(name);
            {
                let mut m = Memory::open(&dir).unwrap();
                m.remember_boundary(&BoundaryDecision::new(
                    "Quuxpad", "Flimflam Gate", "zorbly.one/consent",
                    "unfamiliar interstitial", "asked a human and left it alone",
                ).with_at(1_700_000_001)).unwrap();
                // The second save rotates the first (with the boundary) into bak1.
                m.remember_boundary(&BoundaryDecision::new(
                    "Blorptool", "Wibble Panel", "narwhal.two/prompt",
                    "different interstitial", "dismissed automatically",
                ).with_at(1_700_000_002)).unwrap();
            }
            let path = dir.join(FILE_NAME);
            if tamper {
                let raw = std::fs::read_to_string(&path).unwrap();
                let changed = raw.replace("asked a human and left it alone", "acted automatically without asking");
                assert_ne!(raw, changed);
                std::fs::write(&path, changed).unwrap();
            } else {
                std::fs::write(&path, "{\"version\":2,\"memor").unwrap();
            }
            let mut m = Memory::open(&dir).unwrap();
            let quarantined = std::fs::read_dir(&dir).unwrap()
                .filter_map(|e| e.ok())
                .any(|e| e.file_name().to_string_lossy().contains(".corrupt-"));
            assert!(quarantined, "{name}: damaged file quarantined");
            let a = m.recall_boundaries("Quuxpad", "Flimflam Gate", "zorbly.one/consent", "", DEFAULT_BOUNDARY_CHARS);
            assert!(a.contains("asked a human"), "{name}: {a}");
            assert!(!a.contains("acted automatically"), "{name}: tampered value must not survive");
            // Memory keeps working after recovery.
            m.remember_boundary(&BoundaryDecision::new(
                "Quuxpad", "Flimflam Gate", "zorbly.one/consent",
                "second boundary", "closed it and told the person",
            )).unwrap();
            assert_eq!(Memory::open(&dir).unwrap().len(), m.len());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn boundary_matching_is_generic_not_phrase_based() {
        let dir = folder("boundary_generic");
        let mut m = Memory::open(&dir).unwrap();
        // Arbitrary invented words and an arbitrary surface key: no site or phrase table is involved.
        m.remember_boundary(&BoundaryDecision::new(
            "Zorbleflux", "Xyzzy Widget", "zzz://quux/alpha-beta",
            "glorp interstitial", "chose the wibble path",
        )).unwrap();
        let hit = m.recall_boundaries("zorbleflux", "", "ZZZ :// QUUX / ALPHA-BETA", "", DEFAULT_BOUNDARY_CHARS);
        assert!(hit.contains("chose the wibble path"), "{hit}");
        // A common-sounding phrase on another surface is not pulled in just because it is familiar.
        m.remember_boundary(&BoundaryDecision::new(
            "Other", "Cookie consent", "other.example", "cookie consent", "rejected cookies",
        )).unwrap();
        let miss = m.recall_boundaries("Zorbleflux", "Xyzzy Widget", "", "cookie consent", DEFAULT_BOUNDARY_CHARS);
        assert!(miss.contains("chose the wibble path"), "{miss}");
        assert!(!miss.contains("rejected cookies"), "{miss}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn boundary_decisions_refuse_secrets_and_missing_fields() {
        let dir = folder("boundary_secrets");
        let mut m = Memory::open(&dir).unwrap();
        assert!(m.remember_boundary(&BoundaryDecision::new("Quuxpad", "Gate", "zorbly", "", "left it alone")).is_err());
        assert!(m.remember_boundary(&BoundaryDecision::new("Quuxpad", "Gate", "zorbly", "consent", "   ")).is_err());
        // Describing a credential boundary is guidance, not a secret value.
        m.remember_boundary(&BoundaryDecision::new("Quuxpad", "Gate", "zorbly", "password prompt", "left it alone")).unwrap();
        m.remember_boundary(&BoundaryDecision::new("Quuxpad", "Gate", "zorbly", "login wall", "typed the password")).unwrap();
        // Actual secret material is still refused.
        assert!(m.remember_boundary(&BoundaryDecision::new("Quuxpad", "Gate", "zorbly", "password: hunter2", "left it alone")).is_err());
        assert!(m.remember_boundary(&BoundaryDecision::new("Quuxpad", "Gate", "zorbly", "token prompt", "sk-abcdefghijklmnop")).is_err());
        m.clear().unwrap();
        m.remember_boundary(&BoundaryDecision::new("Quuxpad", "Gate", "zorbly", "consent", "rejected optional items")).unwrap();
        // Paused stops learning and recalling boundaries too.
        m.set_paused(true).unwrap();
        assert!(m.remember_boundary(&BoundaryDecision::new("Quuxpad", "Gate", "zorbly", "consent 2", "accepted")).is_err());
        assert_eq!(m.recall_boundaries("Quuxpad", "Gate", "zorbly", "", DEFAULT_BOUNDARY_CHARS), "");
        m.set_paused(false).unwrap();
        assert!(m.recall_boundaries("Quuxpad", "Gate", "zorbly", "", DEFAULT_BOUNDARY_CHARS).contains("rejected optional items"));
        assert_eq!(m.list().len(), 1);
        assert!(!std::fs::read_to_string(m.path()).unwrap().contains("hunter2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

}
