//! Scoped approval grants and structural secret redaction.
//!
//! Approvals are keyed by a *structural* description of what happened and
//! where: normalized app + window title (the surface), an action category
//! supplied by the caller/executor, and a normalized structural target.
//! There is no natural-language keyword table, site/task name list or
//! route-by-keyword logic here.
//!
//! Grants never cross surfaces: every lookup compares the full normalized
//! surface (app and title) as well as category and target. Scopes only
//! control lifetime/reuse:
//! - `Once`: approval for that single action only; never reused.
//! - `Session`: reusable while the store's session id is unchanged.
//! - `Surface`: reusable for that exact surface/key until expiry or explicit
//!   clearing (survives a session reset).
//! - `Always`: reusable for that exact surface/key until expiry or explicit
//!   clearing (survives a session reset and serialization).
//!
//! Redaction is likewise structural: explicit sensitive values, structured
//! field metadata with a password/secret-style role, auth/header/cookie
//! values, long opaque token-like strings in URLs/text, PEM blocks, and JSON
//! fields whose key names look like secret/credential roles.

use crate::guard::Action;
use serde_json::{Map, Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

/// Placeholder substituted for redacted material.
pub const REDACTED: &str = "[redacted]";
/// Default maximum number of grants kept in a store.
pub const DEFAULT_CAPACITY: usize = 128;
/// Schema version written by [`PermissionStore::to_json`].
pub const GRANTS_VERSION: u64 = 1;

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// How long an approval grant may be reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApprovalScope {
    /// The action being approved only; not stored as reusable.
    Once,
    /// Reusable for the current session only.
    Session,
    /// Reusable on the exact same surface until expiry/clearing.
    Surface,
    /// Reusable on the exact same surface across sessions until expiry/clearing.
    Always,
}

impl ApprovalScope {
    pub fn as_str(self) -> &'static str {
        match self {
            ApprovalScope::Once => "once",
            ApprovalScope::Session => "session",
            ApprovalScope::Surface => "surface",
            ApprovalScope::Always => "always",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "once" => Some(ApprovalScope::Once),
            "session" => Some(ApprovalScope::Session),
            "surface" => Some(ApprovalScope::Surface),
            "always" => Some(ApprovalScope::Always),
            _ => None,
        }
    }

    /// `Once` is consumed by the action it approved and never reused.
    pub fn is_reusable(self) -> bool {
        !matches!(self, ApprovalScope::Once)
    }
}

/// Normalize one structural key component: Unicode lowercase, alphanumeric
/// runs separated by a single space, bounded length. Deterministic and
/// independent of any language word list.
pub fn normalize_part(s: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for ch in s.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            if out.chars().count() < 240 {
                out.push(ch);
            }
        } else {
            pending_space = true;
        }
    }
    out
}

/// Normalized app + window/page title. Strictly separates surfaces.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SurfaceKey {
    pub app: String,
    pub title: String,
}

impl SurfaceKey {
    pub fn new(app: &str, title: &str) -> Self {
        SurfaceKey { app: normalize_part(app), title: normalize_part(title) }
    }

    pub fn id(&self) -> String {
        format!("{}|{}", self.app, self.title)
    }
}

/// Structural key for a reusable approval: surface + action category +
/// normalized structural target.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PermissionKey {
    pub surface: SurfaceKey,
    pub category: String,
    pub target: String,
}

impl PermissionKey {
    pub fn new(app: &str, title: &str, category: &str, target: &str) -> Self {
        PermissionKey {
            surface: SurfaceKey::new(app, title),
            category: normalize_part(category),
            target: normalize_part(target),
        }
    }

    pub fn app(&self) -> &str {
        &self.surface.app
    }

    pub fn title(&self) -> &str {
        &self.surface.title
    }

    pub fn same_surface(&self, other: &Self) -> bool {
        self.surface == other.surface
    }

    /// Canonical id for logs/tests; components contain no `|`.
    pub fn id(&self) -> String {
        format!("{}|{}|{}|{}", self.surface.app, self.surface.title, self.category, self.target)
    }

    /// Structural key derived from a guard action at the given surface.
    /// Only roles/names/structural arguments are used, never row values.
    pub fn from_action(app: &str, title: &str, action: &Action<'_>) -> Self {
        let (category, target) = match action {
            Action::Click(row) => ("click", format!("{} {}", row.role, row.name)),
            Action::Menu(menu) => ("menu", (*menu).to_string()),
            Action::Key(key) => ("key", (*key).to_string()),
            Action::Type { into: Some(row) } => ("type", format!("{} {}", row.role, row.name)),
            Action::Type { into: None } => ("type", String::new()),
            Action::Set(row) => ("set", format!("{} {}", row.role, row.name)),
            Action::Drag { from, to } => {
                ("drag", format!("{} {} -> {} {}", from.role, from.name, to.role, to.name))
            }
            Action::Window(what) => ("window", (*what).to_string()),
            Action::Open(what) => ("open", (*what).to_string()),
            Action::Point => ("point", String::new()),
        };
        PermissionKey::new(app, title, category, &target)
    }

    /// Structural key derived from a typed planner risk intent.
    pub fn from_intent(app: &str, title: &str, intent: &crate::guard::Intent) -> Self {
        let mut target = String::new();
        if let Some(t) = intent.target.as_deref() {
            target.push_str(t);
        }
        if let Some(to) = intent.to.as_deref() {
            if !target.is_empty() {
                target.push(' ');
            }
            target.push_str("to ");
            target.push_str(to);
        }
        if let Some(amount) = intent.amount.as_deref() {
            if !target.is_empty() {
                target.push(' ');
            }
            target.push_str("amount ");
            target.push_str(amount);
        }
        PermissionKey::new(app, title, intent.risk.name(), &target)
    }
}

/// One stored approval grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub key: PermissionKey,
    pub scope: ApprovalScope,
    pub created_at: u64,
    pub expires_at: Option<u64>,
    pub session: Option<u64>,
    pub last_used: u64,
}

impl Grant {
    pub fn is_expired(&self, now: u64) -> bool {
        self.expires_at.is_some_and(|at| now >= at)
    }

    pub fn covers(&self, key: &PermissionKey, session: u64, now: u64) -> bool {
        self.key == *key
            && self.scope.is_reusable()
            && !self.is_expired(now)
            && (self.scope != ApprovalScope::Session || self.session == Some(session))
    }
}

/// Bounded in-memory grant store with JSON persistence support.
#[derive(Clone, Debug)]
pub struct PermissionStore {
    grants: Vec<Grant>,
    capacity: usize,
    session: u64,
}

impl Default for PermissionStore {
    fn default() -> Self {
        Self::new()
    }
}

impl PermissionStore {
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_CAPACITY)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        PermissionStore { grants: Vec::new(), capacity: capacity.max(1), session: 1 }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.grants.len()
    }

    pub fn is_empty(&self) -> bool {
        self.grants.is_empty()
    }

    pub fn grants(&self) -> &[Grant] {
        &self.grants
    }

    pub fn session(&self) -> u64 {
        self.session
    }

    /// Start a new session: session-scoped grants are dropped, surface and
    /// always grants remain (still bound to their exact surface/key).
    pub fn reset_session(&mut self) {
        self.session = self.session.saturating_add(1);
        self.grants.retain(|g| g.scope != ApprovalScope::Session);
    }

    /// Switch to an explicit session id; a changed id drops session grants.
    pub fn set_session(&mut self, session: u64) {
        if session != self.session {
            self.session = session;
            self.grants.retain(|g| g.scope != ApprovalScope::Session);
        }
    }

    /// Record an approval from an approved action using the current time.
    pub fn grant(&mut self, key: PermissionKey, scope: ApprovalScope) -> bool {
        self.grant_at(key, scope, now_secs())
    }

    /// Record an approval from an approved action at a given time, with no
    /// explicit expiry. `Once` is accepted as a valid approval but returns
    /// false because it is never reusable and therefore not stored.
    pub fn grant_at(&mut self, key: PermissionKey, scope: ApprovalScope, now: u64) -> bool {
        self.grant_until(key, scope, now, None)
    }

    /// Record an approval that expires at `expires_at` (Unix seconds,
    /// exclusive). Returns false for `Once`, already-expired grants, or an
    /// expiry that is not after `now`.
    pub fn grant_until(
        &mut self,
        key: PermissionKey,
        scope: ApprovalScope,
        now: u64,
        expires_at: Option<u64>,
    ) -> bool {
        if !scope.is_reusable() {
            return false;
        }
        if let Some(at) = expires_at {
            if at <= now {
                return false;
            }
        }
        self.prune(now);
        if let Some(pos) = self.grants.iter().position(|g| g.key == key) {
            self.grants.remove(pos);
        }
        self.grants.push(Grant {
            key,
            scope,
            created_at: now,
            expires_at,
            session: (scope == ApprovalScope::Session).then_some(self.session),
            last_used: now,
        });
        while self.grants.len() > self.capacity {
            self.evict_oldest();
        }
        true
    }

    /// Record a grant valid for `ttl_secs` seconds from `now`.
    pub fn grant_for(
        &mut self,
        key: PermissionKey,
        scope: ApprovalScope,
        now: u64,
        ttl_secs: u64,
    ) -> bool {
        if ttl_secs == 0 {
            return false;
        }
        self.grant_until(key, scope, now, Some(now.saturating_add(ttl_secs)))
    }

    /// Pure lookup: does a non-expired, reusable, surface-matching grant
    /// cover this key at `now`?
    pub fn allows(&self, key: &PermissionKey, now: u64) -> bool {
        self.grants.iter().any(|g| g.covers(key, self.session, now))
    }

    /// Lookup that also touches the matching grant's recency and prunes
    /// expired grants.
    pub fn check(&mut self, key: &PermissionKey, now: u64) -> bool {
        self.prune(now);
        let session = self.session;
        if let Some(g) = self.grants.iter_mut().find(|g| g.covers(key, session, now)) {
            g.last_used = g.last_used.max(now);
            true
        } else {
            false
        }
    }

    /// Remove expired, non-reusable and stale-session grants. Returns the
    /// number removed.
    pub fn prune(&mut self, now: u64) -> usize {
        let before = self.grants.len();
        let session = self.session;
        self.grants.retain(|g| {
            g.scope.is_reusable()
                && !g.is_expired(now)
                && (g.scope != ApprovalScope::Session || g.session == Some(session))
        });
        before - self.grants.len()
    }

    /// Alias for [`PermissionStore::prune`].
    pub fn clear_expired(&mut self, now: u64) -> usize {
        self.prune(now)
    }

    /// Remove every grant attached to this exact surface.
    pub fn clear_surface(&mut self, surface: &SurfaceKey) -> usize {
        let before = self.grants.len();
        self.grants.retain(|g| g.key.surface != *surface);
        before - self.grants.len()
    }

    /// Remove a grant for one exact key.
    pub fn forget(&mut self, key: &PermissionKey) -> bool {
        let before = self.grants.len();
        self.grants.retain(|g| g.key != *key);
        before != self.grants.len()
    }

    pub fn clear(&mut self) {
        self.grants.clear();
    }

    fn evict_oldest(&mut self) {
        let oldest = self
            .grants
            .iter()
            .enumerate()
            .min_by_key(|(i, g)| (g.last_used, g.created_at, *i))
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.grants.remove(oldest);
    }

    /// Round-trippable JSON snapshot (session, capacity, reusable grants).
    pub fn to_json(&self) -> Value {
        json!({
            "version": GRANTS_VERSION,
            "session": self.session,
            "capacity": self.capacity,
            "grants": self.grants.iter().map(|g| json!({
                "key": {
                    "app": g.key.surface.app,
                    "title": g.key.surface.title,
                    "category": g.key.category,
                    "target": g.key.target,
                },
                "scope": g.scope.as_str(),
                "created_at": g.created_at,
                "expires_at": g.expires_at,
                "session": g.session,
                "last_used": g.last_used,
            })).collect::<Vec<_>>(),
        })
    }

    pub fn to_json_string(&self) -> String {
        serde_json::to_string(&self.to_json()).unwrap_or_else(|_| "{}".to_string())
    }

    /// JSON snapshot with only the grants that may survive a restart:
    /// `Surface` and `Always`. `Session` and `Once` are never persisted.
    pub fn to_persistent_json(&self) -> Value {
        let mut value = self.to_json();
        if let Some(grants) = value["grants"].as_array_mut() {
            grants.retain(|g| matches!(g["scope"].as_str(), Some("surface" | "always")));
        }
        value
    }

    /// Drop grants that cannot outlive the current session (`Session` and
    /// any non-reusable entries). Returns how many were removed.
    pub fn retain_persistent(&mut self) -> usize {
        let before = self.grants.len();
        self.grants.retain(|g| matches!(g.scope, ApprovalScope::Surface | ApprovalScope::Always));
        before - self.grants.len()
    }

    /// Parse a snapshot tolerantly: malformed entries are skipped, `Once`
    /// entries are never loaded as reusable, and capacity is bounded.
    pub fn from_json(value: &Value) -> Self {
        let capacity = value["capacity"]
            .as_u64()
            .map(|n| (n as usize).clamp(1, 4096))
            .unwrap_or(DEFAULT_CAPACITY);
        let session = value["session"].as_u64().unwrap_or(1);
        let mut store = Self::with_capacity(capacity);
        store.session = session;
        if let Some(list) = value["grants"].as_array() {
            for item in list {
                let key_v = &item["key"];
                let (Some(app), Some(title), Some(category), Some(target)) = (
                    key_v["app"].as_str(),
                    key_v["title"].as_str(),
                    key_v["category"].as_str(),
                    key_v["target"].as_str(),
                ) else {
                    continue;
                };
                let scope = item["scope"]
                    .as_str()
                    .and_then(ApprovalScope::parse)
                    .unwrap_or(ApprovalScope::Once);
                if !scope.is_reusable() {
                    continue;
                }
                let expires_at = item["expires_at"].as_u64();
                let grant = Grant {
                    key: PermissionKey::new(app, title, category, target),
                    scope,
                    created_at: item["created_at"].as_u64().unwrap_or(0),
                    expires_at,
                    session: (scope == ApprovalScope::Session)
                        .then(|| item["session"].as_u64().unwrap_or(session)),
                    last_used: item["last_used"].as_u64().unwrap_or(0),
                };
                if let Some(pos) = store.grants.iter().position(|g| g.key == grant.key) {
                    store.grants.remove(pos);
                }
                store.grants.push(grant);
            }
            while store.grants.len() > store.capacity {
                store.evict_oldest();
            }
        }
        store
    }

    pub fn from_json_str(s: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(s).map_err(|e| e.to_string())?;
        Ok(Self::from_json(&value))
    }
}

// ---------------------------------------------------------------------------
// Structural secret redaction
// ---------------------------------------------------------------------------

/// True for structural field/header/JSON-key roles that carry sensitive
/// values (for example `"password field"`, `"secret"`, `"api_key"`,
/// `"x-api-key"`, `"authorization"`, `"accessToken"`). This inspects role
/// metadata only, never screen text or natural-language content.
pub fn is_sensitive_role(role: &str) -> bool {
    let tokens = role_tokens(role);
    if tokens.is_empty() {
        return false;
    }
    const MARKERS: &[&str] = &[
        "password",
        "passwd",
        "passphrase",
        "secret",
        "sensitive",
        "credential",
        "credentials",
        "authorization",
        "auth",
        "cookie",
        "cookies",
        "token",
        "tokens",
        "jwt",
        "bearer",
    ];
    if tokens.iter().any(|t| MARKERS.contains(&t.as_str())) {
        return true;
    }
    // Compound names ending in a key segment: api_key, api-key, x-api-key,
    // apiKey, accessKey, secretKey, privateKey, ...
    tokens.len() >= 2 && tokens.last().is_some_and(|t| t == "key")
}

fn role_tokens(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut prev_lower_or_digit = false;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            if ch.is_uppercase() && prev_lower_or_digit && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            cur.extend(ch.to_lowercase());
            prev_lower_or_digit = ch.is_lowercase() || ch.is_ascii_digit();
        } else {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev_lower_or_digit = false;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Replace exact explicitly marked sensitive values with [`REDACTED`].
/// Longest values are replaced first so a shorter value cannot split a
/// longer one; empty values and the placeholder itself are ignored.
pub fn redact_marked(text: &str, sensitive_values: &[&str]) -> String {
    let mut values: Vec<&str> = sensitive_values
        .iter()
        .copied()
        .filter(|v| !v.is_empty() && !v.trim().is_empty() && *v != REDACTED)
        .collect();
    values.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    values.dedup();
    let mut out = text.to_string();
    for value in values {
        if out.contains(value) {
            out = out.replace(value, REDACTED);
        }
    }
    out
}

/// Redact values whose structured field role is sensitive according to
/// [`is_sensitive_role`]. Non-sensitive fields are left untouched.
pub fn redact_fields(text: &str, fields: &[(&str, &str)]) -> String {
    let mut values: Vec<&str> = Vec::new();
    for (role, value) in fields {
        if !is_sensitive_role(role) {
            continue;
        }
        let trimmed = value.trim();
        if !trimmed.is_empty() && trimmed != REDACTED {
            values.push(trimmed);
        }
        if *value != trimmed && !value.is_empty() && *value != REDACTED {
            values.push(*value);
        }
    }
    redact_marked(text, &values)
}

/// A long, opaque, token-like string (letters+digits or a long unbroken
/// token). Short ordinary words, numbers, dates and paths are left alone.
pub fn is_opaque_token(value: &str) -> bool {
    let token = value.trim_matches(|c: char| {
        c.is_ascii_punctuation() && !matches!(c, '-' | '_' | '.' | '+' | '=' | '%')
    });
    let len = token.len();
    if !(16..=4096).contains(&len) {
        return false;
    }
    if !token
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '=' | '%'))
    {
        return false;
    }
    let has_digit = token.chars().any(|c| c.is_ascii_digit());
    let has_alpha = token.chars().any(|c| c.is_ascii_alphabetic());
    let has_sep = token.chars().any(|c| matches!(c, '-' | '_' | '.' | '+' | '=' | '%'));
    if has_digit && has_alpha {
        // JWT-ish dotted tokens and ordinary opaque mixed tokens.
        return has_sep || len >= 16;
    }
    // Long unbroken alphabetic strings are still key-shaped rather than words.
    has_alpha && len >= 32 && token.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Generic structural redaction for trace/context strings.
///
/// Handles, deterministically and without any natural-language word list:
/// - PEM blocks (body lines replaced)
/// - sensitive header / `role: value` lines (`Authorization`, `X-Api-Key`,
///   `Cookie`, `password: ...`, ...)
/// - `Bearer`/`Basic` credentials
/// - URL query/fragment values whose parameter name is a sensitive role or
///   whose value is a long opaque token
/// - long opaque token-like runs elsewhere in text
pub fn redact_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_pem = false;
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if in_pem {
            if is_pem_end(line) {
                in_pem = false;
                out.push_str(line);
            } else if line.trim().is_empty() {
                out.push_str(line);
            } else {
                out.push_str(REDACTED);
            }
            continue;
        }
        if is_pem_begin(line) {
            if is_pem_end(line) {
                out.push_str(REDACTED);
            } else {
                out.push_str(line);
                in_pem = true;
            }
            continue;
        }
        if let Some(header) = redact_sensitive_header(line) {
            out.push_str(&header);
            continue;
        }
        let line = redact_url_params(line);
        let line = redact_auth_schemes(&line);
        out.push_str(&redact_opaque_runs(&line));
    }
    out
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    let mut chars = s.chars();
    for pc in prefix.chars() {
        match chars.next() {
            Some(c) if c.eq_ignore_ascii_case(&pc) => {}
            _ => return false,
        }
    }
    true
}

fn is_pem_begin(line: &str) -> bool {
    let t = line.trim_start();
    starts_with_ignore_ascii_case(t, "-----begin ")
}

fn is_pem_end(line: &str) -> bool {
    let t = line.trim_start();
    starts_with_ignore_ascii_case(t, "-----end ")
}

fn redact_sensitive_header(line: &str) -> Option<String> {
    let colon = line.find(':')?;
    let name = line[..colon].trim();
    if name.is_empty() || name.len() > 64 {
        return None;
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
        return None;
    }
    if !is_sensitive_role(name) {
        return None;
    }
    let value = line[colon + 1..].trim();
    if value.is_empty() {
        return None;
    }
    Some(format!("{}: {}", &line[..colon], REDACTED))
}

fn is_param_delimiter(c: char) -> bool {
    matches!(
        c,
        '&' | '#' | ' ' | '\t' | '\n' | '\r' | '"' | '\'' | ')' | ']' | '}' | ',' | ';'
    )
}

fn redact_url_params(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while i < line.len() {
        let ch = line[i..].chars().next().unwrap();
        if matches!(ch, '?' | '&' | '#') {
            out.push(ch);
            i += ch.len_utf8();
            let key_start = i;
            while i < line.len() {
                let c = line[i..].chars().next().unwrap();
                if c == '=' || is_param_delimiter(c) {
                    break;
                }
                i += c.len_utf8();
            }
            let key = &line[key_start..i];
            out.push_str(key);
            if i < line.len() && line[i..].starts_with('=') {
                out.push('=');
                i += 1;
                let value_start = i;
                if line[value_start..].starts_with(REDACTED) {
                    out.push_str(REDACTED);
                    i += REDACTED.len();
                } else {
                    while i < line.len() {
                        let c = line[i..].chars().next().unwrap();
                        if is_param_delimiter(c) {
                            break;
                        }
                        i += c.len_utf8();
                    }
                    let value = &line[value_start..i];
                    if !value.is_empty() && (is_sensitive_role(key) || is_opaque_token(value)) {
                        out.push_str(REDACTED);
                    } else {
                        out.push_str(value);
                    }
                }
            }
        } else {
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn redact_auth_schemes(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while i < line.len() {
        let rest = &line[i..];
        let ch = rest.chars().next().unwrap();
        let prev = line[..i].chars().next_back();
        let boundary = !prev.is_some_and(|p| p.is_ascii_alphanumeric());
        if boundary {
            if let Some(scheme) = ["bearer", "basic"].into_iter().find(|s| {
                starts_with_ignore_ascii_case(rest, s)
                    && rest[s.len()..].chars().next().is_some_and(|c| c.is_whitespace())
            }) {
                let slen = scheme.len();
                out.push_str(&rest[..slen]);
                let after = &rest[slen..];
                let ws_len: usize = after
                    .chars()
                    .take_while(|c| c.is_whitespace())
                    .map(char::len_utf8)
                    .sum();
                out.push_str(&after[..ws_len]);
                let cred = &after[ws_len..];
                let cred_len: usize = cred
                    .chars()
                    .take_while(|c| {
                        !c.is_whitespace()
                            && !matches!(c, '"' | '\'' | ')' | ']' | '}' | ',' | ';' | '[' | '>')
                    })
                    .map(char::len_utf8)
                    .sum();
                if cred_len > 0 {
                    let token = &cred[..cred_len];
                    if token == REDACTED {
                        out.push_str(token);
                    } else {
                        out.push_str(REDACTED);
                    }
                    i += slen + ws_len + cred_len;
                } else {
                    i += slen + ws_len;
                }
                continue;
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_opaque_runs(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut run = String::new();
    let flush = |out: &mut String, run: &mut String| {
        if is_opaque_token(run) {
            out.push_str(REDACTED);
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for ch in line.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '+' | '=' | '%') {
            run.push(ch);
        } else {
            flush(&mut out, &mut run);
            out.push(ch);
        }
    }
    flush(&mut out, &mut run);
    out
}

/// Recursively redact JSON values for trace/context output. Object keys
/// that are sensitive roles have their non-null values replaced; strings
/// everywhere else get [`redact_text`].
pub fn redact_json(value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(redact_text(s)),
        Value::Array(items) => Value::Array(items.iter().map(redact_json).collect()),
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, val) in map {
                let redacted = if !val.is_null() && is_sensitive_role(key) {
                    Value::String(REDACTED.to_string())
                } else {
                    redact_json(val)
                };
                out.insert(key.clone(), redacted);
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::{Action, Intent, Risk, Source};
    use crate::words::Row;

    fn key(app: &str, title: &str, category: &str, target: &str) -> PermissionKey {
        PermissionKey::new(app, title, category, target)
    }

    #[test]
    fn scopes_parse_and_report_reusability() {
        for scope in [
            ApprovalScope::Once,
            ApprovalScope::Session,
            ApprovalScope::Surface,
            ApprovalScope::Always,
        ] {
            assert_eq!(ApprovalScope::parse(scope.as_str()), Some(scope));
        }
        assert_eq!(ApprovalScope::parse(" SURFACE "), Some(ApprovalScope::Surface));
        assert_eq!(ApprovalScope::parse("nope"), None);
        assert!(!ApprovalScope::Once.is_reusable());
        assert!(ApprovalScope::Session.is_reusable());
        assert!(ApprovalScope::Surface.is_reusable());
        assert!(ApprovalScope::Always.is_reusable());
    }

    #[test]
    fn keys_are_structural_normalized_and_surface_bound() {
        let a = key("  Google   Chrome ", "Inbox (3) — Mail", "Click", "Save");
        let b = key("google chrome", "inbox 3 mail", "click", "save");
        assert_eq!(a, b);
        assert_eq!(a.id(), b.id());
        assert!(a.same_surface(&b));
        assert_ne!(a, key("Google Chrome", "Drafts", "click", "save"));
        assert_ne!(a, key("Firefox", "Inbox 3 Mail", "click", "save"));
        assert_ne!(a, key("Google Chrome", "Inbox 3 Mail", "set", "save"));
        assert_ne!(a, key("Google Chrome", "Inbox 3 Mail", "click", "delete"));

        // Action keys use role/name/structural arguments, never field value.
        let row = Row {
            id: 1,
            role: "button",
            name: "Save".into(),
            value: "secret value".into(),
            same: 0,
        };
        let click = PermissionKey::from_action("Notes", "Draft", &Action::Click(&row));
        assert_eq!(click.category, "click");
        assert!(click.target.contains("button save"));
        assert!(!click.target.contains("secret value"));
        let set = PermissionKey::from_action("Notes", "Draft", &Action::Set(&row));
        assert_ne!(click, set);
        let intent = Intent {
            risk: Risk::Send,
            target: Some("Message".into()),
            to: Some("a@b.co".into()),
            amount: None,
            source: Source::Planner,
        };
        let ik = PermissionKey::from_intent("Mail", "Compose", &intent);
        assert_eq!(ik.category, "send");
        assert!(ik.target.contains("message") && ik.target.contains("to a b co"));
    }

    #[test]
    fn once_session_surface_always_lifetimes() {
        let k = key("App", "Window", "click", "Button");

        let mut store = PermissionStore::new();
        assert!(!store.grant_at(k.clone(), ApprovalScope::Once, 10));
        assert!(!store.allows(&k, 10));

        assert!(store.grant_at(k.clone(), ApprovalScope::Session, 10));
        assert!(store.allows(&k, 11));
        assert!(!store.allows(&key("App", "Other Window", "click", "Button"), 11));
        store.reset_session();
        assert!(!store.allows(&k, 12), "session grant ends with session reset");

        assert!(store.grant_at(k.clone(), ApprovalScope::Surface, 20));
        store.reset_session();
        assert!(store.allows(&k, 21), "surface grant survives session reset");
        assert!(!store.allows(&key("App", "Other Window", "click", "Button"), 21));
        assert_eq!(store.clear_surface(&SurfaceKey::new("App", "Window")), 1);
        assert!(!store.allows(&k, 21));

        assert!(store.grant_at(k.clone(), ApprovalScope::Always, 30));
        store.set_session(99);
        assert!(store.allows(&k, 31), "always grant survives session change");
        // Still never crosses surfaces, even with Always.
        assert!(!store.allows(&key("App", "Different", "click", "Button"), 31));
        assert!(!store.allows(&key("Other", "Window", "click", "Button"), 31));
        assert!(!store.allows(&key("App", "Window", "click", "Other"), 31));
        assert!(store.forget(&k));
        assert!(!store.allows(&k, 31));
    }

    #[test]
    fn expiry_and_pruning_are_exact_and_bounded() {
        let k = key("App", "Window", "click", "Button");
        let mut store = PermissionStore::new();
        assert!(!store.grant_until(k.clone(), ApprovalScope::Always, 100, Some(100)));
        assert!(store.grant_until(k.clone(), ApprovalScope::Always, 100, Some(160)));
        assert!(store.allows(&k, 159));
        assert!(!store.allows(&k, 160), "expiry is exclusive");
        assert!(!store.check(&k, 160));
        assert!(store.is_empty());

        assert!(store.grant_for(k.clone(), ApprovalScope::Session, 200, 30));
        assert!(store.check(&k, 210));
        assert!(!store.allows(&k, 230));
        assert_eq!(store.prune(230), 1);

        // Re-granting updates without duplicating; expired grants don't linger.
        assert!(store.grant_at(k.clone(), ApprovalScope::Session, 300));
        assert!(store.grant_until(k.clone(), ApprovalScope::Always, 301, Some(500)));
        assert_eq!(store.len(), 1);
        assert!(store.allows(&k, 400));
        assert_eq!(store.grants()[0].scope, ApprovalScope::Always);
    }

    #[test]
    fn capacity_is_bounded_and_evicts_oldest_use() {
        let mut store = PermissionStore::with_capacity(3);
        for i in 0..5u64 {
            let k = key("App", &format!("Window {i}"), "click", "Button");
            assert!(store.grant_at(k, ApprovalScope::Always, 100 + i));
        }
        assert_eq!(store.len(), 3);
        assert!(store.capacity() == 3);
        assert!(!store.allows(&key("App", "Window 0", "click", "Button"), 200));
        assert!(!store.allows(&key("App", "Window 1", "click", "Button"), 200));
        for i in 2..5u64 {
            assert!(store.allows(&key("App", &format!("Window {i}"), "click", "Button"), 200));
        }
        // Recency touch keeps a used grant when another is added.
        let k2 = key("App", "Window 2", "click", "Button");
        assert!(store.check(&k2, 300));
        assert!(store.grant_at(key("App", "Window 5", "click", "Button"), ApprovalScope::Always, 301));
        assert!(store.allows(&k2, 302), "recently used grant survives eviction");
        assert!(!store.allows(&key("App", "Window 3", "click", "Button"), 302));
    }

    #[test]
    fn json_roundtrip_respects_scope_surface_expiry_and_capacity() {
        let mut store = PermissionStore::with_capacity(4);
        let session_key = key("App", "Window", "click", "Session");
        let surface_key = key("App", "Window", "click", "Surface");
        let always_key = key("App", "Window", "click", "Always");
        store.grant_at(session_key.clone(), ApprovalScope::Session, 50);
        store.grant_until(surface_key.clone(), ApprovalScope::Surface, 51, Some(500));
        store.grant_at(always_key.clone(), ApprovalScope::Always, 52);
        store.grant_at(key("App", "Ignore", "click", "Once"), ApprovalScope::Once, 53);

        let json = store.to_json();
        let restored = PermissionStore::from_json(&json);
        assert_eq!(restored.session(), store.session());
        assert_eq!(restored.capacity(), 4);
        assert_eq!(restored.len(), 3);
        assert!(restored.allows(&session_key, 60));
        assert!(restored.allows(&surface_key, 60));
        assert!(restored.allows(&always_key, 60));
        assert!(!restored.allows(&surface_key, 500));
        assert!(!restored.allows(&key("Other", "Window", "click", "Always"), 60));

        let text = store.to_json_string();
        let restored2 = PermissionStore::from_json_str(&text).unwrap();
        assert!(restored2.allows(&always_key, 60));

        // Malformed entries are skipped; Once is never loaded as reusable.
        let junk = json!({
            "version": 1,
            "capacity": 2,
            "session": 7,
            "grants": [
                {"key": {"app": "A", "title": "T", "category": "c", "target": "x"}, "scope": "once"},
                {"key": {"app": "A", "title": "T", "category": "c", "target": "y"}, "scope": "always"},
                {"key": {"app": "A"}, "scope": "always"},
                {"key": {"app": "A", "title": "T", "category": "c", "target": "z"}, "scope": "always", "last_used": 9},
            ],
        });
        let parsed = PermissionStore::from_json(&junk);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed.session(), 7);
        assert!(!parsed.allows(&key("A", "T", "c", "x"), 10));
        assert!(parsed.allows(&key("A", "T", "c", "y"), 10));
        assert!(PermissionStore::from_json_str("not json").is_err());
    }

    #[test]
    fn sensitive_roles_are_structural_metadata_only() {
        for role in [
            "password field",
            "password",
            "secret",
            "secret field",
            "api_key",
            "api-key",
            "apiKey",
            "X-Api-Key",
            "access_token",
            "accessToken",
            "authorization",
            "Authorization",
            "Cookie",
            "set-cookie",
            "credential",
            "privateKey",
            "sensitive",
        ] {
            assert!(is_sensitive_role(role), "role {role:?}");
        }
        for role in ["field", "text", "button", "search field", "monkey", "primary", "keyboard", "object"] {
            assert!(!is_sensitive_role(role), "role {role:?}");
        }
    }

    #[test]
    fn marked_and_field_redaction_is_exact_and_deterministic() {
        let text = "alpha SECRETVALUE beta SETOKEN";
        let out = redact_marked(text, &["SETOKEN", "SECRETVALUE", "", REDACTED, "SECRET"]);
        assert_eq!(out, "alpha [redacted] beta [redacted]");
        assert!(!out.contains("SECRET"));
        assert!(!out.contains("SETOKEN"));
        assert_eq!(redact_marked(text, &[]), text);
        assert_eq!(redact_marked(text, &["", "  "]), text);

        let fields = [
            ("field", "Visible Label"),
            ("password field", "hunter2"),
            ("secret", "shorter"),
            ("blank field", "kept"),
        ];
        let line = "password field hunter2 secret shorter field Visible Label blank field kept text hunter2";
        let redacted = redact_fields(line, &fields);
        assert!(!redacted.contains("hunter2") && !redacted.contains("shorter"));
        assert!(redacted.contains("Visible Label") && redacted.contains("kept"));
        assert_eq!(redact_fields(&redacted, &fields), redacted, "idempotent");

        // Trimmed metadata values match text even if metadata has surrounding whitespace.
        assert_eq!(redact_fields("value abc123 here", &[("password", "  abc123  ")]), "value [redacted] here");
        assert_eq!(redact_fields("abc123", &[("field", "abc123")]), "abc123");
        assert_eq!(redact_fields("abc123", &[("password field", "")]), "abc123");
    }

    #[test]
    fn structural_redaction_handles_headers_bearer_urls_pem_and_plain_text() {
        let header = "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig";
        let out = redact_text(header);
        assert_eq!(out, "Authorization: [redacted]");
        assert!(!out.contains("eyJ"));

        let api = redact_text("X-Api-Key: sk-live-1234567890abcdef");
        assert!(!api.contains("sk-live") && api.contains(REDACTED));
        let cookie = redact_text("Cookie: sid=abcdef1234567890");
        assert!(!cookie.contains("abcdef1234567890"));
        let pw_line = redact_text("password: hunter2");
        assert_eq!(pw_line, "password: [redacted]");

        let inline = redact_text("request failed with Bearer abcDEF1234567890 and Basic dXNlcjpwYXNz");
        assert!(!inline.contains("abcDEF1234567890") && !inline.contains("dXNlcjpwYXNz"));
        assert!(inline.contains("Bearer [redacted]") && inline.contains("Basic [redacted]"));

        let url = redact_text(
            "GET https://example.test/cb?api_key=TOPSECRET42&q=hello&id=AbCdEf1234567890XYZ",
        );
        assert!(!url.contains("TOPSECRET42") && !url.contains("AbCdEf1234567890XYZ"), "{url}");
        assert!(url.contains("q=hello"), "{url}");
        assert!(url.contains("api_key=[redacted]"), "{url}");

        let short_url = redact_text("see https://example.test/docs/page?q=hello#intro");
        assert_eq!(short_url, "see https://example.test/docs/page?q=hello#intro");

        let pem = "before\n-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC\nBKcwggSjAgEAAoIBAQC\n-----END PRIVATE KEY-----\nafter";
        let pem_out = redact_text(pem);
        assert!(!pem_out.contains("MIIEvQIBADANBgkqhkiG9w0BAQEFAASC"));
        assert!(!pem_out.contains("BKcwggSjAgEAAoIBAQC"));
        assert!(pem_out.contains("before") && pem_out.contains("after"));
        assert!(pem_out.contains("-----BEGIN PRIVATE KEY-----"));

        let prose = "Total: 49,99 at 12:45 on https://example.test/page";
        assert_eq!(redact_text(prose), prose);
        let short_secret = "value hunter2";
        assert_eq!(redact_text(short_secret), short_secret, "generic redaction is structural, not a word list");

        let sample = "Authorization: Bearer abc123\nurl https://x.test/?token=abc&long=AbCdEf1234567890XYZ";
        let once = redact_text(sample);
        assert_eq!(redact_text(&once), once, "idempotent");
    }

    #[test]
    fn json_redaction_is_recursive_and_key_role_aware() {
        let value = json!({
            "event": "submit",
            "text": "GET https://x.test/?token=SECRET123",
            "password": "hunter2",
            "apiKey": "key-material",
            "authorization": "Bearer abc",
            "nested": {"secret_field": {"any": "value"}, "ok": "visible", "note": null},
            "list": ["Bearer tok1234567890abcd", {"accessToken": "abc"}],
        });
        let out = redact_json(&value);
        assert_eq!(out["password"], REDACTED);
        assert_eq!(out["apiKey"], REDACTED);
        assert_eq!(out["authorization"], REDACTED);
        assert_eq!(out["nested"]["secret_field"], REDACTED);
        assert_eq!(out["nested"]["ok"], "visible");
        assert!(out["nested"]["note"].is_null());
        assert_eq!(out["list"][1]["accessToken"], REDACTED);
        let text = out.to_string();
        for secret in ["hunter2", "key-material", "SECRET123", "tok1234567890abcd", "value"] {
            assert!(!text.contains(secret), "{text}");
        }
        assert!(text.contains("visible"));
    }
}
