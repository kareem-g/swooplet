//! Shared installed-application registry contract and matching.
//! Platform hosts fill [`AppEntry`] from system metadata; the shared layer
//! ranks candidates, applies frecency, and builds typed decision questions.
//!
//! Everything here is metadata-driven: no application names, aliases,
//! command verbs, or role tables live in production code. Callers pass the
//! installed entries and any system default ids for the role in question.
use crate::decide::{self, Answer, Decision, Decider, Question};
use crate::net::Stopper;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppEntry {
    /// Stable platform identity: Linux desktop ID, mac bundle identifier.
    pub id: String,
    /// All display/localized names, primary first.
    pub names: Vec<String>,
    pub description: String,
    pub keywords: Vec<String>,
    pub categories: Vec<String>,
    /// URL schemes / MIME content types handled by the app.
    pub handles: Vec<String>,
    /// Opaque platform launch handle (desktop file path / bundle path).
    pub launch: String,
    /// Source origin for duplicate installs (e.g. system/local/flatpak/snap).
    pub source: String,
    pub running: bool,
    pub windows: usize,
}

/// Stable identity and provenance used to keep duplicate/near-identical
/// installations as separate deterministic candidates.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppMetadata {
    pub id: String,
    pub source: String,
    pub launch: String,
}

impl AppEntry {
    /// Primary display name, falling back to the stable id.
    pub fn display_name(&self) -> &str {
        self.names
            .iter()
            .map(|n| n.trim())
            .find(|n| !n.is_empty())
            .unwrap_or_else(|| {
                let id = self.id.trim();
                if id.is_empty() { self.launch.trim() } else { id }
            })
    }

    /// All non-empty display names in primary-first order. When no name is
    /// supplied the display fallback is returned so callers always have one.
    pub fn all_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for name in &self.names {
            let trimmed = name.trim();
            if !trimmed.is_empty() && !out.iter().any(|n: &String| n == trimmed) {
                out.push(trimmed.to_string());
            }
        }
        if out.is_empty() {
            let fallback = self.display_name().trim();
            if !fallback.is_empty() {
                out.push(fallback.to_string());
            }
        }
        out
    }

    /// Stable platform identity. Empty ids fall back to the launch handle so
    /// hosts with partial metadata still get a deterministic key.
    pub fn stable_id(&self) -> &str {
        let id = self.id.trim();
        if !id.is_empty() { id } else { self.launch.trim() }
    }

    /// Stable candidate metadata (identity, source and launch handle).
    pub fn metadata(&self) -> AppMetadata {
        AppMetadata {
            id: self.stable_id().to_string(),
            source: self.source.trim().to_string(),
            launch: self.launch.trim().to_string(),
        }
    }
}

/// Character folding used by [`normalize`]. It is script/unicode folding
/// only, never an app-name or alias dictionary.
fn fold_char(c: char) -> char {
    // Turkish dotted capital I and dotless lower i both fold to ASCII i.
    if c == '\u{0130}' || c == '\u{0131}' {
        return 'i';
    }
    // Arabic letter variants and tatweel/diacritics.
    match c {
        '\u{0640}' => return '\0',             // tatweel (ignored)
        '\u{0622}' | '\u{0623}' | '\u{0625}' | '\u{0671}' => return '\u{0627}', // alef forms
        '\u{0649}' => return '\u{064A}',       // alef maqsura -> ya
        '\u{0629}' => return '\u{0647}',       // ta marbuta -> ha
        _ => {}
    }
    // Latin diacritics precomposed in common input methods fold to base
    // letters; combining marks are stripped separately.
    match c.to_lowercase().next().unwrap_or(c) {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'æ' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' | 'đ' | 'ð' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ğ' | 'ĝ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
        'œ' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' => 's',
        'ß' => 's',
        'ţ' | 'ť' | 'ŧ' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        other => other,
    }
}

fn is_combining_or_diacritic(c: char) -> bool {
    let u = c as u32;
    matches!(
        u,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0x0711
            | 0x0730..=0x074A
            | 0x07A6..=0x07B0
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

/// Lowercase, strip combining marks/Arabic diacritics/tatweel, fold Turkish
/// dotted/dotless i, and collapse punctuation and whitespace to single spaces.
pub fn normalize(input: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for raw in input.chars() {
        let folded = fold_char(raw);
        if folded == '\0' || is_combining_or_diacritic(folded) {
            continue;
        }
        for lower in folded.to_lowercase() {
            if is_combining_or_diacritic(lower) {
                continue;
            }
            let mapped = fold_char(lower);
            if mapped == '\0' || is_combining_or_diacritic(mapped) {
                continue;
            }
            if mapped.is_alphanumeric() {
                if pending_space && !out.is_empty() {
                    out.push(' ');
                }
                out.push(mapped);
                pending_space = false;
            } else {
                pending_space = true;
            }
        }
    }
    out
}

/// Normalized whitespace tokens.
pub fn tokenize(input: &str) -> Vec<String> {
    normalize(input)
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// Split generic identifiers/binary names on punctuation, case changes and
/// letter/digit transitions (for example reverse-DNS ids and camel-case names).
pub fn identifier_words(input: &str) -> Vec<String> {
    let chars: Vec<char> = input.chars().collect();
    let mut spaced = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if i > 0 {
            let prev = chars[i - 1];
            let next = chars.get(i + 1).copied();
            let boundary = (prev.is_lowercase() && c.is_uppercase())
                || (prev.is_uppercase() && c.is_uppercase() && next.is_some_and(|n| n.is_lowercase()))
                || (prev.is_alphabetic() && c.is_ascii_digit())
                || (prev.is_ascii_digit() && c.is_alphabetic());
            if boundary {
                spaced.push(' ');
            }
        }
        spaced.push(c);
    }
    tokenize(&spaced)
}

fn launch_basename(launch: &str) -> String {
    let trimmed = launch.trim().trim_matches('"');
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .rsplit(|c| c == '/' || c == '\\')
        .find(|part| !part.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

/// Kind of semantic match. Declaration order is the ranking strength order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchKind {
    None,
    Description,
    Fuzzy,
    Substring,
    Acronym,
    Token,
    Prefix,
    FieldExact,
    ExactAlias,
    ExactName,
}

impl MatchKind {
    pub fn rank(self) -> u8 {
        self as u8
    }

    pub fn label(self) -> &'static str {
        match self {
            MatchKind::None => "none",
            MatchKind::Description => "description",
            MatchKind::Fuzzy => "fuzzy",
            MatchKind::Substring => "substring",
            MatchKind::Acronym => "acronym",
            MatchKind::Token => "token",
            MatchKind::Prefix => "prefix",
            MatchKind::FieldExact => "field-exact",
            MatchKind::ExactAlias => "exact-alias",
            MatchKind::ExactName => "exact-name",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldKind {
    PrimaryName,
    AliasName,
    Id,
    Launch,
    Keyword,
    Category,
    Handle,
    Description,
}

impl FieldKind {
    fn weight(self) -> f64 {
        match self {
            FieldKind::PrimaryName => 1.0,
            FieldKind::AliasName => 0.94,
            FieldKind::Id => 0.80,
            FieldKind::Launch => 0.76,
            FieldKind::Keyword => 0.70,
            FieldKind::Category => 0.64,
            FieldKind::Handle => 0.60,
            FieldKind::Description => 0.40,
        }
    }
}

struct PreparedField {
    kind: FieldKind,
    norm: String,
    tokens: Vec<String>,
    initials: Option<String>,
}

impl PreparedField {
    fn from_text(kind: FieldKind, raw: &str) -> Option<PreparedField> {
        let norm = normalize(raw);
        let tokens = identifier_words(raw);
        if norm.is_empty() || tokens.is_empty() {
            return None;
        }
        let is_name = matches!(kind, FieldKind::PrimaryName | FieldKind::AliasName);
        let initials = if is_name && tokens.len() >= 2 {
            Some(tokens.iter().filter_map(|t| t.chars().next()).collect())
        } else {
            None
        };
        Some(PreparedField { kind, norm, tokens, initials })
    }

    fn from_words(kind: FieldKind, words: Vec<String>) -> Option<PreparedField> {
        let tokens: Vec<String> = words.into_iter().filter(|w| !w.is_empty()).collect();
        if tokens.is_empty() {
            return None;
        }
        let norm = tokens.join(" ");
        Some(PreparedField { kind, norm, tokens, initials: None })
    }
}

struct PreparedEntry {
    fields: Vec<PreparedField>,
}

impl PreparedEntry {
    fn new(entry: &AppEntry) -> PreparedEntry {
        let mut fields = Vec::new();
        let mut names: Vec<String> = entry
            .names
            .iter()
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .collect();
        if names.is_empty() {
            let fallback = entry.display_name().trim();
            if !fallback.is_empty() {
                names.push(fallback.to_string());
            }
        }
        for (i, name) in names.iter().enumerate() {
            let kind = if i == 0 { FieldKind::PrimaryName } else { FieldKind::AliasName };
            if let Some(field) = PreparedField::from_text(kind, name) {
                fields.push(field);
            }
        }
        let id_words = identifier_words(&entry.id);
        if let Some(field) = PreparedField::from_words(FieldKind::Id, id_words) {
            fields.push(field);
        }
        let launch_words = identifier_words(&launch_basename(&entry.launch));
        if let Some(field) = PreparedField::from_words(FieldKind::Launch, launch_words) {
            fields.push(field);
        }
        if let Some(field) = PreparedField::from_text(FieldKind::Description, &entry.description) {
            fields.push(field);
        }
        for keyword in &entry.keywords {
            if let Some(field) = PreparedField::from_text(FieldKind::Keyword, keyword) {
                fields.push(field);
            }
        }
        for category in &entry.categories {
            if let Some(field) = PreparedField::from_text(FieldKind::Category, category) {
                fields.push(field);
            }
        }
        for handle in &entry.handles {
            if let Some(field) = PreparedField::from_text(FieldKind::Handle, handle) {
                fields.push(field);
            }
        }
        PreparedEntry { fields }
    }

    fn score(&self, query_norm: &str, query_tokens: &[String]) -> Option<EntryScore> {
        if query_norm.is_empty() {
            return None;
        }
        let mut best: Option<(MatchKind, f64)> = None;
        let mut matched_scores: Vec<f64> = Vec::new();
        for field in &self.fields {
            if let Some(m) = match_field(field, query_norm, query_tokens) {
                let weighted = (m.quality * field.kind.weight()).max(0.0);
                matched_scores.push(weighted);
                let replace = match best {
                    None => true,
                    Some((kind, score)) => {
                        m.kind.rank() > kind.rank() || (m.kind == kind && weighted > score)
                    }
                };
                if replace {
                    best = Some((m.kind, weighted));
                }
            }
        }
        let (kind, score) = best?;
        let extra: f64 = matched_scores.iter().sum::<f64>() - score;
        let score = score + (extra.max(0.0) * 0.02).min(0.05);
        Some(EntryScore {
            kind,
            score,
            exact_match: matches!(kind, MatchKind::ExactName | MatchKind::ExactAlias),
        })
    }
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

fn char_ratio(a: &str, b: &str) -> f64 {
    let (x, y) = (char_len(a), char_len(b));
    if x == 0 || y == 0 {
        return 0.0;
    }
    x.min(y) as f64 / x.max(y) as f64
}

fn token_eq_or_prefix(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let shorter = a.min(b);
    if char_len(shorter) < 2 {
        return false;
    }
    a.starts_with(b) || b.starts_with(a)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// The words with `name` spelled the way the app spells it, where they have it
/// in another form: "open text edit", or misheard, "open text at it", for
/// TextEdit. None when it is not in there, or is spelled that way already.
pub fn spelled_as(words: &str, name: &str) -> Option<String> {
    let bare = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let want = bare(name);
    let long = want.chars().count();
    if long < 5 || words.contains(name) {
        return None;
    }
    let all: Vec<&str> = words.split_whitespace().collect();
    let most = name.split_whitespace().count() + 2;
    let (off, from, to) = (0..all.len())
        .flat_map(|i| (i + 1..=(i + most).min(all.len())).map(move |j| (i, j)))
        .map(|(i, j)| {
            let part = bare(&all[i..j].concat());
            (levenshtein(&part, &want), i, j)
        })
        .min()?;
    // at most one letter in four is another one
    if off * 4 > long {
        return None;
    }
    let end: String = all[to - 1].chars().rev().take_while(|c| !c.is_alphanumeric()).collect::<Vec<_>>().into_iter().rev().collect();
    let mut out: Vec<String> = all[..from].iter().map(|w| w.to_string()).collect();
    out.push(format!("{name}{end}"));
    out.extend(all[to..].iter().map(|w| w.to_string()));
    Some(out.join(" "))
}

fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn string_similarity(a: &str, b: &str) -> f64 {
    let a = compact(a);
    let b = compact(b);
    let max = char_len(&a).max(char_len(&b));
    if max == 0 {
        return 0.0;
    }
    let d = levenshtein(&a, &b);
    1.0 - d as f64 / max as f64
}

fn token_similarity(a: &str, b: &str) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    if token_eq_or_prefix(a, b) {
        let short = char_len(a).min(char_len(b)) as f64;
        let long = char_len(a).max(char_len(b)) as f64;
        return (0.65 + 0.30 * short / long).min(0.95);
    }
    if char_len(a).max(char_len(b)) < 3 {
        return 0.0;
    }
    let sim = string_similarity(a, b);
    if sim >= 0.62 { sim } else { 0.0 }
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut it = haystack.chars();
    for c in needle.chars() {
        if !it.any(|h| h == c) {
            return false;
        }
    }
    true
}

struct FieldMatch {
    kind: MatchKind,
    quality: f64,
}

fn fuzzy_quality(
    q_norm: &str,
    q_tokens: &[String],
    f_norm: &str,
    f_tokens: &[String],
) -> Option<f64> {
    let mut best: Option<f64> = None;
    let mut bump = |v: f64| {
        if v > 0.0 {
            best = Some(best.map_or(v, |b| b.max(v)));
        }
    };
    if char_len(q_norm) >= 2 && char_len(f_norm) >= 2 {
        let sim = string_similarity(q_norm, f_norm);
        if sim >= 0.65 {
            bump(0.18 + 0.32 * sim);
        }
        let qs = compact(q_norm);
        let fs = compact(f_norm);
        if char_len(&qs) >= 3 {
            let ratio = char_ratio(&qs, &fs);
            if ratio >= 0.45 && (is_subsequence(&qs, &fs) || is_subsequence(&fs, &qs)) {
                bump(0.22 + 0.24 * ratio);
            }
        }
    }
    if !q_tokens.is_empty() && !f_tokens.is_empty() {
        let mut sims = Vec::with_capacity(f_tokens.len());
        let mut all = true;
        for ft in f_tokens {
            let sim = q_tokens
                .iter()
                .map(|qt| token_similarity(qt, ft))
                .fold(0.0_f64, f64::max);
            if sim < 0.62 {
                all = false;
                break;
            }
            sims.push(sim);
        }
        if all && !sims.is_empty() {
            let avg = sims.iter().sum::<f64>() / sims.len() as f64;
            let q_cov = q_tokens
                .iter()
                .filter(|qt| f_tokens.iter().any(|ft| token_similarity(qt, ft) >= 0.62))
                .count() as f64
                / q_tokens.len() as f64;
            let quality = (0.20 + 0.30 * avg) * (0.75 + 0.25 * q_cov);
            bump(quality.min(0.50));
        }
    }
    best
}

fn description_quality(field: &PreparedField, q_norm: &str, q_tokens: &[String]) -> Option<f64> {
    if q_norm.is_empty() {
        return None;
    }
    if q_norm == field.norm {
        return Some(0.40);
    }
    if char_len(q_norm) >= 2 && field.norm.contains(q_norm) {
        return Some((0.26 + 0.10 * char_ratio(&field.norm, q_norm)).min(0.40));
    }
    if q_tokens.is_empty() || field.tokens.is_empty() {
        return None;
    }
    let matched = q_tokens
        .iter()
        .filter(|qt| {
            field
                .tokens
                .iter()
                .any(|ft| token_eq_or_prefix(qt, ft) || token_similarity(qt, ft) >= 0.70)
        })
        .count();
    if matched == 0 {
        return None;
    }
    let coverage = matched as f64 / q_tokens.len() as f64;
    if coverage < 0.34 {
        return None;
    }
    Some((0.08 + 0.28 * coverage).min(0.40))
}

fn match_field(field: &PreparedField, q_norm: &str, q_tokens: &[String]) -> Option<FieldMatch> {
    if field.norm.is_empty() || q_norm.is_empty() {
        return None;
    }
    if field.kind == FieldKind::Description {
        return description_quality(field, q_norm, q_tokens).map(|q| FieldMatch {
            kind: MatchKind::Description,
            quality: q,
        });
    }

    let mut best: Option<FieldMatch> = None;
    let mut consider = |m: FieldMatch| {
        if m.quality <= 0.0 {
            return;
        }
        let replace = match &best {
            None => true,
            Some(b) => {
                m.kind.rank() > b.kind.rank()
                    || (m.kind == b.kind && m.quality > b.quality)
            }
        };
        if replace {
            best = Some(m);
        }
    };

    if q_norm == field.norm {
        let kind = match field.kind {
            FieldKind::PrimaryName => MatchKind::ExactName,
            FieldKind::AliasName => MatchKind::ExactAlias,
            _ => MatchKind::FieldExact,
        };
        consider(FieldMatch { kind, quality: 1.0 });
    }

    if field.norm.starts_with(q_norm) && char_len(&field.norm) > char_len(q_norm) {
        let quality = 0.80 + 0.15 * char_ratio(q_norm, &field.norm);
        consider(FieldMatch { kind: MatchKind::Prefix, quality });
    }

    if !q_tokens.is_empty() && !field.tokens.is_empty() {
        let f_match = field
            .tokens
            .iter()
            .filter(|ft| q_tokens.iter().any(|qt| token_eq_or_prefix(qt, ft)))
            .count();
        let q_match = q_tokens
            .iter()
            .filter(|qt| field.tokens.iter().any(|ft| token_eq_or_prefix(qt, ft)))
            .count();
        let f_cov = f_match as f64 / field.tokens.len() as f64;
        let q_cov = q_match as f64 / q_tokens.len() as f64;
        if f_match == field.tokens.len() && q_match == q_tokens.len() {
            consider(FieldMatch { kind: MatchKind::Token, quality: 0.86 });
        } else if f_match == field.tokens.len() {
            consider(FieldMatch {
                kind: MatchKind::Token,
                quality: (0.72 + 0.12 * q_cov).min(0.84),
            });
        } else if q_match == q_tokens.len() {
            consider(FieldMatch {
                kind: MatchKind::Token,
                quality: (0.64 + 0.12 * f_cov).min(0.76),
            });
        }
    }

    if let Some(initials) = &field.initials {
        if char_len(q_norm) >= 2 {
            let query_initials: String = if q_tokens.len() >= 2 {
                q_tokens.iter().filter_map(|t| t.chars().next()).collect()
            } else {
                q_tokens.first().cloned().unwrap_or_default()
            };
            let query_is_initials = q_tokens.len() >= 2
                && q_tokens.iter().all(|t| char_len(t) == 1)
                && query_initials == *initials;
            if q_norm == *initials || query_is_initials {
                consider(FieldMatch { kind: MatchKind::Acronym, quality: 0.82 });
            }
        }
    }

    if field.norm.contains(q_norm)
        || (char_len(&field.norm) >= 2 && q_norm.contains(&field.norm))
    {
        let quality = 0.52 + 0.13 * char_ratio(&field.norm, q_norm);
        consider(FieldMatch { kind: MatchKind::Substring, quality });
    }

    if let Some(quality) = fuzzy_quality(q_norm, q_tokens, &field.norm, &field.tokens) {
        consider(FieldMatch { kind: MatchKind::Fuzzy, quality });
    }

    best
}

/// Result of matching one query against one entry's metadata.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntryScore {
    pub kind: MatchKind,
    pub score: f64,
    pub exact_match: bool,
}

/// Match one query against every metadata field of an entry.
pub fn score_entry(query: &str, entry: &AppEntry) -> Option<EntryScore> {
    let q_norm = normalize(query);
    if q_norm.is_empty() {
        return None;
    }
    let q_tokens = normalize(query)
        .split_whitespace()
        .map(str::to_string)
        .collect::<Vec<_>>();
    PreparedEntry::new(entry).score(&q_norm, &q_tokens)
}

/// Local, decaying per-app usage. Persisted beside the rolling context.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppUsage {
    pub opens_count: u64,
    pub last_used: u64,
}

/// Frecency halves every seven days without use.
pub const FREQUENCY_HALF_LIFE_SECS: f64 = 7.0 * 24.0 * 3600.0;

impl AppUsage {
    pub fn record_open(&mut self, now: u64) {
        self.opens_count = self.opens_count.saturating_add(1);
        self.last_used = self.last_used.max(now);
    }

    /// Decayed open count at `now`, halving each half-life.
    pub fn frecency(&self, now: u64) -> f64 {
        if self.opens_count == 0 {
            return 0.0;
        }
        let age = now.saturating_sub(self.last_used) as f64;
        let decay = 0.5_f64.powf(age / FREQUENCY_HALF_LIFE_SECS);
        self.opens_count as f64 * decay
    }
}

/// Caller-supplied role/default information. `role` is matched generically
/// against entry metadata; `ids` are stable ids of system defaults for it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppDefaults {
    pub role: String,
    pub ids: Vec<String>,
}

impl AppDefaults {
    pub fn new(role: &str, ids: &[String]) -> AppDefaults {
        AppDefaults { role: role.to_string(), ids: ids.to_vec() }
    }
}

/// One ranked installed-app candidate.
#[derive(Clone, Debug, PartialEq)]
pub struct AppCandidate {
    pub id: String,
    pub display_name: String,
    pub metadata: AppMetadata,
    pub running: bool,
    pub windows: usize,
    pub exact_match: bool,
    pub match_kind: MatchKind,
    pub match_score: f64,
    pub frecency: f64,
    pub is_default: bool,
    pub rank_score: f64,
    pub entry_index: usize,
}

impl AppCandidate {
    pub fn stable_id(&self) -> &str {
        self.id.trim()
    }
}

/// Result of ranking entries, with helpers for callers/decision models.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RankedApps {
    pub candidates: Vec<AppCandidate>,
    /// True when the best candidate matched a full name exactly.
    pub exact_match: bool,
    /// True when ranking used role/default, empty-query, or no-match fallback.
    pub fallback_used: bool,
}

impl RankedApps {
    pub fn new(candidates: Vec<AppCandidate>, fallback_used: bool) -> RankedApps {
        let exact_match = candidates.first().is_some_and(|c| c.exact_match);
        RankedApps { candidates, exact_match, fallback_used }
    }

    pub fn top(&self) -> Option<&AppCandidate> {
        self.candidates.first()
    }

    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }

    pub fn len(&self) -> usize {
        self.candidates.len()
    }

    pub fn ids(&self) -> Vec<String> {
        self.candidates.iter().map(|c| c.id.clone()).collect()
    }
}

#[derive(Clone, Copy)]
struct ChosenMatch {
    kind: MatchKind,
    score: f64,
    exact_match: bool,
}

impl ChosenMatch {
    fn from_score(score: EntryScore) -> ChosenMatch {
        ChosenMatch { kind: score.kind, score: score.score, exact_match: score.exact_match }
    }

    fn none() -> ChosenMatch {
        ChosenMatch { kind: MatchKind::None, score: 0.0, exact_match: false }
    }
}

fn rank_candidates_at(
    query: &str,
    entries: &[AppEntry],
    usage: &BTreeMap<String, AppUsage>,
    defaults: &AppDefaults,
    now: u64,
    limit: usize,
) -> (Vec<AppCandidate>, bool) {
    if limit == 0 || entries.is_empty() {
        return (Vec::new(), query.trim().is_empty());
    }
    let query_norm = normalize(query);
    let has_query = !query_norm.is_empty();
    let query_tokens: Vec<String> = if has_query {
        query_norm.split_whitespace().map(str::to_string).collect()
    } else {
        Vec::new()
    };
    let role_norm = normalize(&defaults.role);
    let has_role = !role_norm.is_empty();
    let role_tokens: Vec<String> = if has_role {
        role_norm.split_whitespace().map(str::to_string).collect()
    } else {
        Vec::new()
    };

    let mut default_rank: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, id) in defaults.ids.iter().enumerate() {
        let id = id.trim();
        if !id.is_empty() {
            default_rank.entry(id).or_insert(i);
        }
    }

    let mut chosen: Vec<Option<ChosenMatch>> = Vec::with_capacity(entries.len());
    let mut used_role_fallback = false;
    for entry in entries {
        let prepared = PreparedEntry::new(entry);
        let qm = if has_query {
            prepared.score(&query_norm, &query_tokens)
        } else {
            None
        };
        let rm = if has_role {
            prepared.score(&role_norm, &role_tokens)
        } else {
            None
        };
        let is_default = default_rank.contains_key(entry.stable_id());
        let choice = if has_query {
            match (qm, rm) {
                (Some(q), Some(r))
                    if q.kind == MatchKind::Description
                        && (r.kind.rank() > q.kind.rank()
                            || (r.kind == q.kind && r.score > q.score)) =>
                {
                    used_role_fallback = true;
                    Some(ChosenMatch::from_score(r))
                }
                (Some(q), _) => Some(ChosenMatch::from_score(q)),
                (None, Some(r)) => {
                    used_role_fallback = true;
                    Some(ChosenMatch::from_score(r))
                }
                (None, None) => None,
            }
        } else if has_role {
            rm.map(ChosenMatch::from_score).or_else(|| {
                if is_default {
                    used_role_fallback = true;
                    Some(ChosenMatch::none())
                } else {
                    None
                }
            })
        } else {
            Some(ChosenMatch::none())
        };
        chosen.push(choice);
    }

    let any_semantic = chosen
        .iter()
        .flatten()
        .any(|c| c.kind != MatchKind::None);
    if has_query && !any_semantic {
        for (i, entry) in entries.iter().enumerate() {
            if chosen[i].is_none() && default_rank.contains_key(entry.stable_id()) {
                chosen[i] = Some(ChosenMatch::none());
                used_role_fallback = true;
            }
        }
    }

    let mut candidates: Vec<AppCandidate> = Vec::new();
    for (index, (entry, choice)) in entries.iter().zip(chosen.into_iter()).enumerate() {
        let Some(chosen) = choice else { continue };
        let id = entry.stable_id().to_string();
        let frecency = usage
            .get(entry.stable_id())
            .map(|u| u.frecency(now))
            .filter(|f| f.is_finite())
            .unwrap_or(0.0);
        let freq_boost = 0.30 * (frecency / (frecency + 4.0));
        let running = entry.running || entry.windows > 0;
        let running_bonus = if running { 0.06 } else { 0.0 };
        let is_default = default_rank.contains_key(entry.stable_id());
        let default_bonus = default_rank
            .get(entry.stable_id())
            .map(|&p| 0.22 - 0.01 * p.min(10) as f64)
            .unwrap_or(0.0);
        let rank_score = chosen.score + freq_boost + running_bonus + default_bonus;
        candidates.push(AppCandidate {
            id,
            display_name: entry.display_name().to_string(),
            metadata: entry.metadata(),
            running,
            windows: entry.windows,
            exact_match: chosen.exact_match,
            match_kind: chosen.kind,
            match_score: chosen.score,
            frecency,
            is_default,
            rank_score,
            entry_index: index,
        });
    }

    candidates.sort_by(|a, b| {
        b.match_kind
            .rank()
            .cmp(&a.match_kind.rank())
            .then_with(|| b.rank_score.total_cmp(&a.rank_score))
            .then_with(|| b.exact_match.cmp(&a.exact_match))
            .then_with(|| b.running.cmp(&a.running))
            .then_with(|| b.windows.cmp(&a.windows))
            .then_with(|| a.id.cmp(&b.id))
            .then_with(|| a.metadata.source.cmp(&b.metadata.source))
            .then_with(|| a.metadata.launch.cmp(&b.metadata.launch))
            .then_with(|| a.display_name.cmp(&b.display_name))
            .then_with(|| a.entry_index.cmp(&b.entry_index))
    });
    candidates.truncate(limit);
    let fallback_used = !has_query || used_role_fallback;
    (candidates, fallback_used)
}

/// Rank installed entries against a free-form query with an explicit time
/// (for deterministic tests/replay). Exact full names always outrank every
/// other match kind; frecency/running/defaults order within a match kind.
pub fn rank_entries_at(
    query: &str,
    entries: &[AppEntry],
    usage: &BTreeMap<String, AppUsage>,
    defaults: &AppDefaults,
    now: u64,
    limit: usize,
) -> Vec<AppCandidate> {
    rank_candidates_at(query, entries, usage, defaults, now, limit).0
}

/// Rank installed entries at the current wall clock.
pub fn rank_entries(
    query: &str,
    entries: &[AppEntry],
    usage: &BTreeMap<String, AppUsage>,
    defaults: &AppDefaults,
    limit: usize,
) -> Vec<AppCandidate> {
    rank_entries_at(query, entries, usage, defaults, crate::context::now_secs(), limit)
}

/// Like [`rank_entries_at`], returning [`RankedApps`] with exact/fallback flags.
pub fn rank_apps_at(
    query: &str,
    entries: &[AppEntry],
    usage: &BTreeMap<String, AppUsage>,
    defaults: &AppDefaults,
    now: u64,
    limit: usize,
) -> RankedApps {
    let (candidates, fallback_used) =
        rank_candidates_at(query, entries, usage, defaults, now, limit);
    RankedApps::new(candidates, fallback_used)
}

/// Like [`rank_entries`], returning [`RankedApps`].
pub fn rank_apps(
    query: &str,
    entries: &[AppEntry],
    usage: &BTreeMap<String, AppUsage>,
    defaults: &AppDefaults,
    limit: usize,
) -> RankedApps {
    rank_apps_at(query, entries, usage, defaults, crate::context::now_secs(), limit)
}

// ---------- typed decision-model questions and interpretation ----------

pub const NONE_CHOICE_ID: &str = "none";
pub const MAX_CHOICE_CANDIDATES: usize = 9;
pub const APP_CHOICE_INSTRUCTIONS: &str =
    "Which installed application does the person's request refer to? Pick the single best matching option, or none if no offered application fits.";

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect::<String>()
    }
}

fn candidate_description(candidate: &AppCandidate) -> String {
    let mut text = candidate.display_name.clone();
    let mut tags: Vec<String> = Vec::new();
    if !candidate.id.is_empty() && candidate.id != candidate.display_name {
        tags.push(format!("id: {}", candidate.id));
    }
    if !candidate.metadata.source.is_empty() {
        tags.push(format!("source: {}", candidate.metadata.source));
    }
    if candidate.running {
        tags.push("running".to_string());
    }
    if candidate.is_default {
        tags.push("system default".to_string());
    }
    if candidate.exact_match {
        tags.push("exact name match".to_string());
    }
    if !tags.is_empty() {
        text.push_str(" (");
        text.push_str(&tags.join(", "));
        text.push(')');
    }
    truncate_chars(&text, 180)
}

/// Offer up to nine ranked candidates plus a `none` option. Ids are stable
/// candidate ids; duplicate/invalid ids are never invented or duplicated.
pub fn app_choice_criteria(candidates: &[AppCandidate]) -> Vec<(String, String)> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut criteria: Vec<(String, String)> = Vec::new();
    for candidate in candidates {
        if criteria.len() >= MAX_CHOICE_CANDIDATES {
            break;
        }
        let id = candidate.stable_id();
        if id.is_empty() || id == NONE_CHOICE_ID || !seen.insert(id.to_string()) {
            continue;
        }
        criteria.push((id.to_string(), candidate_description(candidate)));
    }
    if criteria.len() < MAX_CHOICE_CANDIDATES + 1 && !seen.contains(NONE_CHOICE_ID) {
        criteria.push((
            NONE_CHOICE_ID.to_string(),
            "none of these; do not choose an application".to_string(),
        ));
    }
    criteria
}

/// Build a typed choice question over candidate IDs plus `none`.
pub fn app_choice_question(candidates: &[AppCandidate]) -> Result<Question, String> {
    let criteria = app_choice_criteria(candidates);
    if criteria.len() < 2 {
        return Err("app choice needs at least one valid candidate".into());
    }
    Ok(Question::Choice { instructions: APP_CHOICE_INSTRUCTIONS.into(), criteria })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppChoice {
    /// Decision::Auto selected this offered candidate id.
    Auto(String),
    /// Decision::Auto selected `none`.
    None,
    /// Decision::Review; optionally carries the offered id the model chose.
    Review(Option<String>),
    /// Answer was absent/unknown/not offered: fall back to ranking.
    Invalid,
}

/// Pure interpreter for a candidate choice answer. It only accepts offered
/// candidate ids or the explicit `none` option; anything else is Invalid.
pub fn interpret_app_choice(answer: &Answer, candidates: &[AppCandidate]) -> AppChoice {
    if answer.choice == NONE_CHOICE_ID {
        return match answer.decision {
            Decision::Auto => AppChoice::None,
            Decision::Review => AppChoice::Review(None),
        };
    }
    let offered = candidates.iter().find(|c| {
        let id = c.stable_id();
        !id.is_empty() && id != NONE_CHOICE_ID && id == answer.choice
    });
    let Some(candidate) = offered else {
        return AppChoice::Invalid;
    };
    let id = candidate.stable_id().to_string();
    match answer.decision {
        Decision::Auto => AppChoice::Auto(id),
        Decision::Review => AppChoice::Review(Some(id)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecisionSource {
    ExactName,
    Model,
    RankFallback,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AppDecision {
    /// Confident enough to act on this offered candidate.
    Auto { candidate: AppCandidate, source: DecisionSource },
    /// Not confident; ask the person. Carries only an offered suggestion.
    Review { suggested: Option<AppCandidate> },
    /// Model confidently selected `none`.
    None,
    /// No candidates were supplied.
    Absent,
    /// Model failed or gave an invalid choice; caller should use ranking.
    Fallback { candidate: Option<AppCandidate> },
}

/// A unique top exact full-name match overrides both frequency and the
/// decision model. Multiple distinct exact-name variants stay ambiguous.
pub fn exact_name_override(candidates: &[AppCandidate]) -> Option<&AppCandidate> {
    let top = candidates.first()?;
    if !top.exact_match || !matches!(top.match_kind, MatchKind::ExactName | MatchKind::ExactAlias)
    {
        return None;
    }
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for candidate in candidates
        .iter()
        .filter(|c| c.exact_match && c.match_kind == top.match_kind)
    {
        ids.insert(candidate.stable_id());
    }
    if ids.len() <= 1 { Some(top) } else { None }
}

/// Ask the decision model to choose among ranked candidates, with exact-name
/// override, Auto/Review interpretation, and ranking fallback on errors or
/// invalid/absent answers. Returned candidates are always cloned from input.
pub fn decide_app_choice(
    decider: &dyn Decider,
    state: &str,
    candidates: &[AppCandidate],
    stop: &Stopper,
) -> AppDecision {
    if candidates.is_empty() {
        return AppDecision::Absent;
    }
    if let Some(top) = exact_name_override(candidates) {
        return AppDecision::Auto {
            candidate: top.clone(),
            source: DecisionSource::ExactName,
        };
    }
    let criteria = app_choice_criteria(candidates);
    if criteria.len() < 2 {
        return AppDecision::Fallback { candidate: candidates.first().cloned() };
    }
    let answer = match decide::classify(
        decider,
        state,
        APP_CHOICE_INSTRUCTIONS,
        criteria,
        stop,
    ) {
        Ok(answer) => answer,
        Err(_) => return AppDecision::Fallback { candidate: candidates.first().cloned() },
    };
    match interpret_app_choice(&answer, candidates) {
        AppChoice::Auto(id) => match candidates.iter().find(|c| c.stable_id() == id) {
            Some(candidate) => AppDecision::Auto {
                candidate: candidate.clone(),
                source: DecisionSource::Model,
            },
            None => AppDecision::Fallback { candidate: candidates.first().cloned() },
        },
        AppChoice::None => AppDecision::None,
        AppChoice::Review(Some(id)) => match candidates.iter().find(|c| c.stable_id() == id) {
            Some(candidate) => AppDecision::Review { suggested: Some(candidate.clone()) },
            None => AppDecision::Fallback { candidate: candidates.first().cloned() },
        },
        AppChoice::Review(None) => AppDecision::Review { suggested: None },
        AppChoice::Invalid => AppDecision::Fallback { candidate: candidates.first().cloned() },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppIntent {
    Open,
    Reuse,
    None,
}

impl AppIntent {
    pub fn as_id(self) -> &'static str {
        match self {
            AppIntent::Open => "open",
            AppIntent::Reuse => "reuse",
            AppIntent::None => "none",
        }
    }

    fn parse(id: &str) -> Option<AppIntent> {
        match id {
            "open" => Some(AppIntent::Open),
            "reuse" => Some(AppIntent::Reuse),
            "none" => Some(AppIntent::None),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReuseIntent {
    Reuse,
    Open,
    None,
}

impl ReuseIntent {
    pub fn as_id(self) -> &'static str {
        match self {
            ReuseIntent::Reuse => "reuse",
            ReuseIntent::Open => "open",
            ReuseIntent::None => "none",
        }
    }

    fn parse(id: &str) -> Option<ReuseIntent> {
        match id {
            "reuse" => Some(ReuseIntent::Reuse),
            "open" => Some(ReuseIntent::Open),
            "none" => Some(ReuseIntent::None),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntentChoice<T> {
    Auto(T),
    Review(Option<T>),
    Invalid,
}

pub fn app_intent_question() -> Question {
    Question::Choice {
        instructions: "Which application intent does the person's request express?".into(),
        criteria: vec![
            ("open".into(), "Open or switch to an installed application.".into()),
            (
                "reuse".into(),
                "Reuse the application that is already open or most recently used.".into(),
            ),
            ("none".into(), "No application should be opened or reused.".into()),
        ],
    }
}

pub fn reuse_intent_question() -> Question {
    Question::Choice {
        instructions: "Should the request reuse an application that is already available, or open a different one?".into(),
        criteria: vec![
            ("reuse".into(), "Reuse an application that is already running or recently used.".into()),
            ("open".into(), "Open or switch to a different application.".into()),
            ("none".into(), "Neither; do not choose an application.".into()),
        ],
    }
}

fn interpret_labeled<T: Copy>(
    answer: &Answer,
    parse: fn(&str) -> Option<T>,
) -> IntentChoice<T> {
    let Some(value) = parse(answer.choice.as_str()) else {
        return IntentChoice::Invalid;
    };
    match answer.decision {
        Decision::Auto => IntentChoice::Auto(value),
        Decision::Review => IntentChoice::Review(Some(value)),
    }
}

pub fn interpret_app_intent(answer: &Answer) -> IntentChoice<AppIntent> {
    interpret_labeled(answer, AppIntent::parse)
}

pub fn interpret_reuse_intent(answer: &Answer) -> IntentChoice<ReuseIntent> {
    interpret_labeled(answer, ReuseIntent::parse)
}

fn choice_parts(question: Question) -> Result<(String, Vec<(String, String)>), String> {
    match question {
        Question::Choice { instructions, criteria } => Ok((instructions, criteria)),
        _ => Err("expected a choice question".into()),
    }
}

pub fn decide_app_intent(
    decider: &dyn Decider,
    state: &str,
    stop: &Stopper,
) -> IntentChoice<AppIntent> {
    let Ok((instructions, criteria)) = choice_parts(app_intent_question()) else {
        return IntentChoice::Invalid;
    };
    match decide::classify(decider, state, &instructions, criteria, stop) {
        Ok(answer) => interpret_app_intent(&answer),
        Err(_) => IntentChoice::Invalid,
    }
}

pub fn decide_reuse_intent(
    decider: &dyn Decider,
    state: &str,
    stop: &Stopper,
) -> IntentChoice<ReuseIntent> {
    let Ok((instructions, criteria)) = choice_parts(reuse_intent_question()) else {
        return IntentChoice::Invalid;
    };
    match decide::classify(decider, state, &instructions, criteria, stop) {
        Ok(answer) => interpret_reuse_intent(&answer),
        Err(_) => IntentChoice::Invalid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, names: &[&str]) -> AppEntry {
        AppEntry {
            id: id.into(),
            names: names.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    fn rich_entry() -> AppEntry {
        AppEntry {
            id: "org.example.ZorpStation".into(),
            names: vec!["Quuxpad".into(), "Quux Notebook".into()],
            description: "Fictional notebook for imaginary zorp notes".into(),
            keywords: vec!["flimflam".into(), "zorp notes".into()],
            categories: vec!["Blorptool".into(), "Utility".into()],
            handles: vec!["x-scheme-handler/quux".into(), "text/x-zorp".into()],
            launch: "/opt/quux/QuuxPad".into(),
            source: "fixture".into(),
            running: false,
            windows: 0,
        }
    }

    fn answer(choice: &str, decision: Decision) -> Answer {
        Answer {
            choice: choice.into(),
            probabilities: vec![(choice.into(), 1.0)],
            confidence: if decision == Decision::Auto { 0.95 } else { 0.40 },
            margin: if decision == Decision::Auto { 0.90 } else { 0.10 },
            coverage: 1.0,
            score: None,
            decision,
        }
    }

    struct MockDecider {
        choice: String,
        decision: Decision,
    }

    impl Decider for MockDecider {
        fn name(&self) -> &str {
            "mock"
        }
        fn ask(
            &self,
            _state: &str,
            questions: &[(String, Question)],
            _stop: &Stopper,
        ) -> Result<Vec<(String, Answer)>, String> {
            Ok(questions
                .iter()
                .map(|(name, q)| {
                    let options = q.options();
                    let mut probabilities: Vec<(String, f64)> = options
                        .iter()
                        .map(|(id, _)| (id.clone(), if id == &self.choice { 1.0 } else { 0.0 }))
                        .collect();
                    if probabilities.iter().all(|(_, p)| *p == 0.0) && !probabilities.is_empty() {
                        let share = 1.0 / probabilities.len() as f64;
                        for (_, p) in &mut probabilities {
                            *p = share;
                        }
                    }
                    (
                        name.clone(),
                        Answer {
                            choice: self.choice.clone(),
                            probabilities,
                            confidence: if self.decision == Decision::Auto { 0.95 } else { 0.40 },
                            margin: if self.decision == Decision::Auto { 0.90 } else { 0.10 },
                            coverage: 1.0,
                            score: None,
                            decision: self.decision,
                        },
                    )
                })
                .collect())
        }
    }

    struct ErrorDecider;

    impl Decider for ErrorDecider {
        fn name(&self) -> &str {
            "error"
        }
        fn ask(
            &self,
            _state: &str,
            _questions: &[(String, Question)],
            _stop: &Stopper,
        ) -> Result<Vec<(String, Answer)>, String> {
            Err("unavailable".into())
        }
    }

    #[test]
    fn entry_helpers_are_stable_and_generic() {
        let mut e = entry("  org.example.Quux  ", &["  ", "Quuxpad", "Quux Notebook", "Quuxpad"]);
        assert_eq!(e.display_name(), "Quuxpad");
        assert_eq!(e.all_names(), vec!["Quuxpad".to_string(), "Quux Notebook".to_string()]);
        assert_eq!(e.stable_id(), "org.example.Quux");
        let meta = e.metadata();
        assert_eq!(meta.id, "org.example.Quux");
        assert_eq!(meta.source, "");
        assert_eq!(meta.launch, "");
        e.names.clear();
        assert_eq!(e.display_name(), "org.example.Quux");
        assert_eq!(e.all_names(), vec!["org.example.Quux".to_string()]);
    }

    #[test]
    fn normalization_is_turkish_arabic_and_punctuation_aware() {
        assert_eq!(normalize("  HéLLo—World!!  "), "hello world");
        assert_eq!(normalize("İSTANBUL IŞIK ışık"), "istanbul isik isik");
        assert_eq!(normalize("كِتَــاب"), "كتاب");
        assert_eq!(normalize("أَحْمَد"), "احمد");
        assert_eq!(normalize("foo___bar / baz"), "foo bar baz");
        assert_eq!(tokenize("  Foo—Bar  "), vec!["foo".to_string(), "bar".to_string()]);
        assert_eq!(
            identifier_words("org.example.FooBar"),
            vec!["org", "example", "foo", "bar"]
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            identifier_words("HTTPServer2"),
            vec!["http", "server", "2"]
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn scorer_matches_all_entry_fields_and_tracks_exact() {
        let e = rich_entry();
        assert_eq!(score_entry("quuxpad", &e).unwrap().kind, MatchKind::ExactName);
        assert!(score_entry("quuxpad", &e).unwrap().exact_match);
        assert_eq!(score_entry("quux notebook", &e).unwrap().kind, MatchKind::ExactAlias);
        assert!(score_entry("quux notebook", &e).unwrap().exact_match);
        assert_eq!(score_entry("org example zorp station", &e).unwrap().kind, MatchKind::FieldExact);
        assert_eq!(score_entry("zorp station", &e).unwrap().kind, MatchKind::Token);
        assert_eq!(score_entry("quuxpad", &e).unwrap().kind, MatchKind::ExactName);
        assert_eq!(score_entry("flimflam", &e).unwrap().kind, MatchKind::FieldExact);
        assert_eq!(score_entry("blorptool", &e).unwrap().kind, MatchKind::FieldExact);
        assert_eq!(score_entry("x scheme handler quux", &e).unwrap().kind, MatchKind::FieldExact);
        assert_eq!(score_entry("quuxpad", &e).unwrap().kind, MatchKind::ExactName);
        assert_eq!(score_entry("imaginary", &e).unwrap().kind, MatchKind::Description);
        assert_eq!(score_entry("notebook", &e).unwrap().kind, MatchKind::Token);
        assert!(score_entry("zorp", &e).is_some());
        assert_eq!(score_entry("   ", &e), None);
        assert_eq!(score_entry("unrelatedzzz", &e), None);
        let launch_match = score_entry("quuxpad", &e).unwrap();
        assert!(launch_match.score > 0.0);
    }

    #[test]
    fn acronym_subsequence_and_typo_matches_work() {
        let e = entry("fixture.alpha", &["Fictional Widget Studio"]);
        assert_eq!(score_entry("fws", &e).unwrap().kind, MatchKind::Acronym);
        assert!(score_entry("fictional widgt studio", &e).is_some());
        assert_eq!(score_entry("fictional widgt studio", &e).unwrap().kind, MatchKind::Fuzzy);
        assert_eq!(score_entry("fictional widget", &e).unwrap().kind, MatchKind::Prefix);
        assert_eq!(score_entry("widget", &e).unwrap().kind, MatchKind::Token);
        assert_eq!(
            score_entry("fictional widget studio", &e).unwrap().kind,
            MatchKind::ExactName
        );
    }

    #[test]
    fn exact_full_name_strictly_outranks_everything_even_when_frequent_or_running() {
        let exact = entry("fixture.exact", &["Quuxpad"]);
        let prefix = AppEntry {
            running: true,
            windows: 5,
            ..entry("fixture.prefix", &["Quuxpad Pro"])
        };
        let alias = entry("fixture.alias", &["Other", "Quuxpad"]);
        let entries = vec![prefix.clone(), alias.clone(), exact.clone()];
        let mut usage = BTreeMap::new();
        usage.insert(
            prefix.stable_id().to_string(),
            AppUsage { opens_count: 500, last_used: 10_000 },
        );
        usage.insert(
            alias.stable_id().to_string(),
            AppUsage { opens_count: 400, last_used: 10_000 },
        );
        let ranked = rank_apps_at(
            "quuxpad",
            &entries,
            &usage,
            &AppDefaults::default(),
            10_000,
            10,
        );
        assert_eq!(ranked.candidates[0].id, "fixture.exact");
        assert_eq!(ranked.candidates[0].match_kind, MatchKind::ExactName);
        assert!(ranked.candidates[0].exact_match);
        assert_eq!(ranked.candidates[1].id, "fixture.alias");
        assert_eq!(ranked.candidates[1].match_kind, MatchKind::ExactAlias);
        assert_eq!(ranked.candidates[2].id, "fixture.prefix");
        assert_eq!(ranked.candidates[2].match_kind, MatchKind::Prefix);
        assert!(ranked.exact_match);
    }

    #[test]
    fn near_identical_variants_stay_separate_and_tie_breaks_are_deterministic() {
        let a = AppEntry {
            source: "local".into(),
            ..entry("fixture.a", &["Quux-Pad"])
        };
        let b = AppEntry {
            source: "system".into(),
            ..entry("fixture.b", &["Quux Pad"])
        };
        let entries = vec![a, b];
        let first = rank_entries_at(
            "quux pad",
            &entries,
            &BTreeMap::new(),
            &AppDefaults::default(),
            100,
            10,
        );
        let second = rank_entries_at(
            "quux pad",
            &entries,
            &BTreeMap::new(),
            &AppDefaults::default(),
            100,
            10,
        );
        assert_eq!(first, second);
        assert_eq!(first.len(), 2, "both variants remain candidates");
        assert_eq!(first[0].match_kind, MatchKind::ExactName);
        assert_eq!(first[1].match_kind, MatchKind::ExactName);
        assert_eq!(first[0].id, "fixture.a");
        assert_eq!(first[1].id, "fixture.b");
        assert!(exact_name_override(&first).is_none(), "distinct exact variants are ambiguous");
    }

    #[test]
    fn frecency_decay_ordering_running_tie_and_limit() {
        let old = AppEntry {
            ..entry("fixture.old", &["Zorp One"])
        };
        let recent = AppEntry {
            ..entry("fixture.recent", &["Zorp Two"])
        };
        let mut usage = BTreeMap::new();
        usage.insert(
            old.stable_id().to_string(),
            AppUsage { opens_count: 100, last_used: 0 },
        );
        usage.insert(
            recent.stable_id().to_string(),
            AppUsage { opens_count: 1, last_used: 100 * 24 * 3600 },
        );
        let ranked = rank_entries_at(
            "zorp",
            &[old.clone(), recent.clone()],
            &usage,
            &AppDefaults::default(),
            100 * 24 * 3600,
            10,
        );
        assert_eq!(ranked[0].id, "fixture.recent");
        assert!(ranked[0].frecency > ranked[1].frecency);

        let still = AppEntry { running: true, ..entry("fixture.still", &["Zorp Three"]) };
        let idle = entry("fixture.idle", &["Zorp Four"]);
        let mut equal_usage = BTreeMap::new();
        equal_usage.insert(
            still.stable_id().to_string(),
            AppUsage { opens_count: 2, last_used: 50 },
        );
        equal_usage.insert(
            idle.stable_id().to_string(),
            AppUsage { opens_count: 2, last_used: 50 },
        );
        let ranked = rank_entries_at(
            "zorp",
            &[idle, still],
            &equal_usage,
            &AppDefaults::default(),
            100,
            10,
        );
        assert_eq!(ranked[0].id, "fixture.still");
        assert_eq!(ranked.len(), 2);
        let limited = rank_entries_at(
            "zorp",
            &[old, recent],
            &BTreeMap::new(),
            &AppDefaults::default(),
            100,
            1,
        );
        assert_eq!(limited.len(), 1);
    }

    #[test]
    fn usage_frecency_decays_by_half_life() {
        let mut u = AppUsage::default();
        assert_eq!(u.frecency(1_000), 0.0);
        for _ in 0..8 {
            u.record_open(1_000);
        }
        assert_eq!(u.frecency(1_000), 8.0);
        assert!((u.frecency(1_000 + FREQUENCY_HALF_LIFE_SECS as u64) - 4.0).abs() < 1e-9);
        assert!(
            (u.frecency(1_000 + (2.0 * FREQUENCY_HALF_LIFE_SECS) as u64) - 2.0).abs() < 1e-9
        );
        assert!(u.frecency(1_000 + (4.0 * FREQUENCY_HALF_LIFE_SECS) as u64) < 1.0);
    }

    #[test]
    fn generic_role_default_fallback_uses_metadata_and_default_ids() {
        let default_app = AppEntry {
            description: "fictional role words for quuxing".into(),
            ..entry("fixture.default", &["Alpha Tool"])
        };
        let other_app = AppEntry {
            description: "fictional role words for quuxing".into(),
            ..entry("fixture.other", &["Beta Tool"])
        };
        let defaults = AppDefaults::new("quuxing", &["fixture.default".to_string()]);
        let ranked = rank_entries_at(
            "zzzzunmatched",
            &[other_app.clone(), default_app.clone()],
            &BTreeMap::new(),
            &defaults,
            100,
            10,
        );
        assert_eq!(ranked[0].id, "fixture.default");
        assert!(ranked[0].is_default);
        assert_eq!(ranked[0].match_kind, MatchKind::Description);

        // Role words only in descriptions still provide a generic fallback.
        let role_query = AppEntry {
            description: "generic role: quuxing".into(),
            ..entry("fixture.role", &["Gamma Tool"])
        };
        let ranked_role = rank_apps_at(
            "zzzzunmatched",
            &[role_query, default_app.clone()],
            &BTreeMap::new(),
            &defaults,
            100,
            10,
        );
        assert!(ranked_role.fallback_used);
        assert_eq!(ranked_role.candidates[0].id, "fixture.default");

        // An explicit exact name still beats a system default for a role.
        let ranked_exact = rank_entries_at(
            "alpha tool",
            &[default_app, other_app],
            &BTreeMap::new(),
            &defaults,
            100,
            10,
        );
        assert_eq!(ranked_exact[0].id, "fixture.default");
        let ranked_exact_other = rank_entries_at(
            "beta tool",
            &[
                AppEntry { description: "fictional role words for quuxing".into(), ..entry("fixture.default", &["Alpha Tool"]) },
                AppEntry { description: "fictional role words for quuxing".into(), ..entry("fixture.other", &["Beta Tool"]) },
            ],
            &BTreeMap::new(),
            &defaults,
            100,
            10,
        );
        assert_eq!(ranked_exact_other[0].id, "fixture.other");
        assert_eq!(ranked_exact_other[0].match_kind, MatchKind::ExactName);
    }

    #[test]
    fn empty_query_returns_ranked_entries_without_matches() {
        let entries = vec![
            entry("fixture.a", &["Alpha"]),
            entry("fixture.b", &["Beta"]),
            entry("fixture.c", &["Gamma"]),
        ];
        let mut usage = BTreeMap::new();
        usage.insert(
            "fixture.b".to_string(),
            AppUsage { opens_count: 5, last_used: 100 },
        );
        let ranked = rank_apps_at("", &entries, &usage, &AppDefaults::default(), 100, 10);
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked.top().unwrap().id, "fixture.b");
        assert!(ranked.fallback_used);
        let empty = rank_entries("anything", &[], &BTreeMap::new(), &AppDefaults::default(), 10);
        assert!(empty.is_empty());
    }

    #[test]
    fn choice_question_offers_candidate_ids_and_none_without_inventing() {
        let entries = vec![
            entry("fixture.a", &["Alpha"]),
            entry("fixture.b", &["Beta"]),
        ];
        let candidates = rank_entries_at(
            "alpha",
            &entries,
            &BTreeMap::new(),
            &AppDefaults::default(),
            100,
            10,
        );
        let q = app_choice_question(&candidates).unwrap();
        let Question::Choice { criteria, .. } = q else { panic!("choice") };
        assert_eq!(criteria[0].0, "fixture.a");
        assert_eq!(criteria.last().unwrap().0, NONE_CHOICE_ID);
        assert!(criteria.len() <= 10);
        // Duplicate ids are not repeated in the offered choice.
        let duplicate = vec![candidates[0].clone(), candidates[0].clone()];
        let criteria = app_choice_criteria(&duplicate);
        assert_eq!(criteria.len(), 2);
        assert!(app_choice_question(&[]).is_err());
        // A candidate id that collides with the reserved none id is skipped.
        let colliding = vec![AppCandidate {
            id: NONE_CHOICE_ID.into(),
            ..candidates[0].clone()
        }];
        assert!(app_choice_question(&colliding).is_err());
    }

    #[test]
    fn choice_interpretation_respects_auto_review_none_and_invalid() {
        let entries = vec![
            entry("fixture.a", &["Alpha"]),
            entry("fixture.b", &["Beta"]),
        ];
        let candidates = rank_entries_at(
            "alpha",
            &entries,
            &BTreeMap::new(),
            &AppDefaults::default(),
            100,
            10,
        );
        assert_eq!(
            interpret_app_choice(&answer("fixture.a", Decision::Auto), &candidates),
            AppChoice::Auto("fixture.a".into())
        );
        assert_eq!(
            interpret_app_choice(&answer("fixture.a", Decision::Review), &candidates),
            AppChoice::Review(Some("fixture.a".into()))
        );
        assert_eq!(
            interpret_app_choice(&answer(NONE_CHOICE_ID, Decision::Auto), &candidates),
            AppChoice::None
        );
        assert_eq!(
            interpret_app_choice(&answer(NONE_CHOICE_ID, Decision::Review), &candidates),
            AppChoice::Review(None)
        );
        assert_eq!(
            interpret_app_choice(&answer("invented.id", Decision::Auto), &candidates),
            AppChoice::Invalid
        );
    }

    #[test]
    fn decide_app_choice_exact_override_auto_review_none_and_fallbacks() {
        let exact = entry("fixture.exact", &["Quuxpad"]);
        let frequent = AppEntry {
            running: true,
            ..entry("fixture.frequent", &["Quuxpad Pro"])
        };
        let mut usage = BTreeMap::new();
        usage.insert(
            "fixture.frequent".to_string(),
            AppUsage { opens_count: 999, last_used: 100 },
        );
        let candidates = rank_entries_at(
            "quuxpad",
            &[frequent, exact],
            &usage,
            &AppDefaults::default(),
            100,
            10,
        );
        let stop = Stopper::default();
        // Exact full name wins even when the model errors or would choose another.
        let wrong = MockDecider { choice: "fixture.frequent".into(), decision: Decision::Auto };
        match decide_app_choice(&wrong, "state", &candidates, &stop) {
            AppDecision::Auto { candidate, source } => {
                assert_eq!(candidate.id, "fixture.exact");
                assert_eq!(source, DecisionSource::ExactName);
            }
            other => panic!("expected exact override, got {other:?}"),
        }
        assert!(matches!(
            decide_app_choice(&ErrorDecider, "state", &candidates, &stop),
            AppDecision::Auto { candidate, source: DecisionSource::ExactName } if candidate.id == "fixture.exact"
        ));

        // Without an exact name, a confident model choice is used.
        let prefix_entries = vec![
            entry("fixture.a", &["Zorp One"]),
            entry("fixture.b", &["Zorp Two"]),
        ];
        let prefix_candidates = rank_entries_at(
            "zorp",
            &prefix_entries,
            &BTreeMap::new(),
            &AppDefaults::default(),
            100,
            10,
        );
        let choose_b = MockDecider { choice: "fixture.b".into(), decision: Decision::Auto };
        match decide_app_choice(&choose_b, "state", &prefix_candidates, &stop) {
            AppDecision::Auto { candidate, source } => {
                assert_eq!(candidate.id, "fixture.b");
                assert_eq!(source, DecisionSource::Model);
            }
            other => panic!("expected model auto, got {other:?}"),
        }
        let review = MockDecider { choice: "fixture.b".into(), decision: Decision::Review };
        assert_eq!(
            decide_app_choice(&review, "state", &prefix_candidates, &stop),
            AppDecision::Review { suggested: Some(prefix_candidates.iter().find(|c| c.id == "fixture.b").unwrap().clone()) }
        );
        let none = MockDecider { choice: NONE_CHOICE_ID.into(), decision: Decision::Auto };
        assert_eq!(
            decide_app_choice(&none, "state", &prefix_candidates, &stop),
            AppDecision::None
        );
        // Error and invented/absent choice fall back to the ranked top candidate.
        assert_eq!(
            decide_app_choice(&ErrorDecider, "state", &prefix_candidates, &stop),
            AppDecision::Fallback { candidate: Some(prefix_candidates[0].clone()) }
        );
        let invalid = MockDecider { choice: "not.offered".into(), decision: Decision::Auto };
        assert_eq!(
            decide_app_choice(&invalid, "state", &prefix_candidates, &stop),
            AppDecision::Fallback { candidate: Some(prefix_candidates[0].clone()) }
        );
        assert_eq!(
            decide_app_choice(&invalid, "state", &[], &stop),
            AppDecision::Absent
        );
    }

    #[test]
    fn intent_and_reuse_questions_are_typed_and_never_invent_values() {
        let stop = Stopper::default();
        let q = app_intent_question();
        let ids: Vec<String> = q.options().into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, vec!["open", "reuse", "none"]);
        let rq = reuse_intent_question();
        let rids: Vec<String> = rq.options().into_iter().map(|(id, _)| id).collect();
        assert_eq!(rids, vec!["reuse", "open", "none"]);

        assert_eq!(
            interpret_app_intent(&answer("reuse", Decision::Auto)),
            IntentChoice::Auto(AppIntent::Reuse)
        );
        assert_eq!(
            interpret_app_intent(&answer("open", Decision::Review)),
            IntentChoice::Review(Some(AppIntent::Open))
        );
        assert_eq!(interpret_app_intent(&answer("bogus", Decision::Auto)), IntentChoice::Invalid);
        assert_eq!(
            interpret_reuse_intent(&answer("none", Decision::Auto)),
            IntentChoice::Auto(ReuseIntent::None)
        );
        assert_eq!(
            interpret_reuse_intent(&answer("bogus", Decision::Review)),
            IntentChoice::Invalid
        );
        let d = MockDecider { choice: "reuse".into(), decision: Decision::Auto };
        assert_eq!(
            decide_app_intent(&d, "state", &stop),
            IntentChoice::Auto(AppIntent::Reuse)
        );
        assert_eq!(
            decide_reuse_intent(&d, "state", &stop),
            IntentChoice::Auto(ReuseIntent::Reuse)
        );
        assert_eq!(
            decide_app_intent(&ErrorDecider, "state", &stop),
            IntentChoice::Invalid
        );
        assert_eq!(
            decide_reuse_intent(&ErrorDecider, "state", &stop),
            IntentChoice::Invalid
        );
    }
}
