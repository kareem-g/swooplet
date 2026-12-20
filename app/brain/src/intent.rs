//! Utterance intent, typing provenance, focus identity, and search-submit contracts.
//!
//! Every semantic choice is delegated to the decision layer in
//! [`crate::decide`]. There is no lexical routing table, app or service name,
//! alias, or per-task template in this module. Missing, failed, or uncertain
//! judgments stay on the review path: they never authorize automatic typing
//! or submission.
//!
//! The helpers are pure contracts intended to be called from `run.rs` before
//! acting on a model plan:
//!
//! - [`judge_intent`] / [`classify_intent`] separate instruction-only speech,
//!   dictated content, and mixed utterances through a generic typed Choice
//!   question.
//! - [`typing_allowed`] verifies that text to enter is content from the
//!   current goal, not instruction text, and applies conservative field rules.
//! - [`judge_field_kind`] / [`classify_field_kind`] identify the focused
//!   field through another generic Choice question.
//! - [`SearchContract`] and [`SubmitState`] validate model-generated search
//!   steps, enforce query fidelity, route submit actions through a gate, and
//!   require fresh post-submit evidence before marking success.
//! - [`evaluate_focused_plan`] blocks typing actions when the utterance is
//!   instruction-only and routes the plan back to normal action handling.

use crate::decide::{self, Decision, Decider, Question};
use crate::net::Stopper;
use std::fmt;

// ---------- shared text normalization ----------

fn normalized_text(s: &str) -> String {
    let canonical: String = s
        .chars()
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            '\u{2013}' | '\u{2014}' | '\u{2212}' => '-',
            '\u{00a0}' => ' ',
            other => other,
        })
        .collect();
    let lower = canonical.to_lowercase();
    lower.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Split normalized text into word tokens for provenance comparisons.
/// Token boundaries avoid treating a substring inside another word as a match.
fn match_tokens(s: &str) -> Vec<String> {
    normalized_text(s)
        .split_whitespace()
        .map(|word| {
            word.trim_matches(|c: char| !c.is_alphanumeric())
                .to_string()
        })
        .filter(|word| !word.is_empty())
        .collect()
}

fn find_token_window(haystack: &[String], needle: &[String]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn normalized_contains(haystack: &str, needle: &str) -> bool {
    let hay = match_tokens(haystack);
    let needle = match_tokens(needle);
    find_token_window(&hay, &needle).is_some()
}

fn normalized_equals(a: &str, b: &str) -> bool {
    let a = match_tokens(a);
    let b = match_tokens(b);
    !a.is_empty() && a == b
}

/// Trim, lowercase, normalize quote/dash variants, and collapse whitespace
/// for search-query fidelity checks. Punctuation inside the query is kept.
pub fn normalize_query(query: &str) -> String {
    normalized_text(query)
}

/// True when the typed text matches the query exactly after normalization.
pub fn typed_matches_query(query: &str, typed: &str) -> bool {
    let query = normalize_query(query);
    let typed = normalize_query(typed);
    !query.is_empty() && query == typed
}

// ---------- 1. utterance intent separation ----------

/// How the person's words are meant to be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UtteranceIntent {
    /// The words ask for an action or change; they are not content to enter.
    Instruction,
    /// The words are text to write or dictate as content.
    Content,
    /// The words contain both an action request and content.
    Both,
    /// Uncertain, unavailable, or not safely auto-classified.
    Review,
}

impl UtteranceIntent {
    pub fn id(self) -> &'static str {
        match self {
            UtteranceIntent::Instruction => "instruction",
            UtteranceIntent::Content => "content",
            UtteranceIntent::Both => "both",
            UtteranceIntent::Review => "review",
        }
    }

    pub fn is_instruction_only(self) -> bool {
        matches!(self, UtteranceIntent::Instruction)
    }
}

fn parse_intent_id(id: &str) -> Option<UtteranceIntent> {
    match id {
        "instruction" => Some(UtteranceIntent::Instruction),
        "content" => Some(UtteranceIntent::Content),
        "both" => Some(UtteranceIntent::Both),
        _ => None,
    }
}

/// Generic instruction for the intent question. It describes meaning, never
/// a word list or a per-task pattern.
pub const INTENT_INSTRUCTIONS: &str = "Decide how the person's words are meant to be used. Judge the meaning of the whole message and the current context, not individual words. Choose instruction when the words only ask for an action or change. Choose content when the words are text to write or enter as content. Choose both when the message contains an action request and also text to write or enter.";

/// Closed option set for the intent Choice question.
pub fn intent_criteria() -> Vec<(String, String)> {
    vec![
        (
            "instruction".into(),
            "the words ask for an action or change, not text to enter".into(),
        ),
        (
            "content".into(),
            "the words are text to write or enter as content".into(),
        ),
        (
            "both".into(),
            "the words include an action request and text to write or enter".into(),
        ),
    ]
}

/// Typed Choice question for utterance intent.
pub fn intent_question() -> Question {
    Question::Choice {
        instructions: INTENT_INSTRUCTIONS.into(),
        criteria: intent_criteria(),
    }
}

/// Optional extracted separation of a mixed utterance. Missing parts are
/// `None`; callers must not guess them with word lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IntentParts {
    pub content: Option<String>,
    pub instruction: Option<String>,
}

/// Result of the intent decision. `intent` is [`UtteranceIntent::Review`]
/// unless the decider cleared the auto bar with a recognized label.
#[derive(Clone, Debug, PartialEq)]
pub struct IntentJudgment {
    pub intent: UtteranceIntent,
    /// The label proposed by the decider, kept for diagnostics even on review.
    pub proposed: Option<UtteranceIntent>,
    pub decision: Decision,
    pub confidence: f64,
    pub coverage: f64,
    /// Extracted content part, when a caller supplies it.
    pub content: Option<String>,
    /// Extracted instruction part, when a caller supplies it.
    pub instruction: Option<String>,
}

impl IntentJudgment {
    pub fn review(proposed: Option<UtteranceIntent>) -> Self {
        IntentJudgment {
            intent: UtteranceIntent::Review,
            proposed,
            decision: Decision::Review,
            confidence: 0.0,
            coverage: 0.0,
            content: None,
            instruction: None,
        }
    }

    /// Attach extracted parts for mixed utterances.
    pub fn with_parts(mut self, parts: IntentParts) -> Self {
        self.content = parts.content;
        self.instruction = parts.instruction;
        self
    }

    /// Extract parts using already attached fragments or the utterance alone.
    pub fn parts(&self, utterance: &str) -> IntentParts {
        extract_intent_parts(
            self.intent,
            utterance,
            self.content.as_deref(),
            self.instruction.as_deref(),
        )
    }
}

fn intent_state(utterance: &str, context: &str, focus: Option<FieldKind>) -> String {
    let mut state = format!(
        "The person said: {}\nContext: {}",
        utterance.trim(),
        context.trim()
    );
    if let Some(field) = focus {
        state.push_str(&format!("\nFocused field kind: {}", field.id()));
    }
    state
}

/// Ask the decision layer how the utterance is meant to be used.
///
/// An absent decider, a decider error, or a non-Auto answer always yields
/// [`UtteranceIntent::Review`]; it never auto-classifies as content.
pub fn judge_intent(
    decider: Option<&dyn Decider>,
    utterance: &str,
    context: &str,
    focus: Option<FieldKind>,
    stop: &Stopper,
) -> IntentJudgment {
    let Some(decider) = decider else {
        return IntentJudgment::review(None);
    };
    let state = intent_state(utterance, context, focus);
    let result = decide::classify(
        decider,
        &state,
        INTENT_INSTRUCTIONS,
        intent_criteria(),
        stop,
    );
    match result {
        Ok(answer) => {
            let proposed = parse_intent_id(&answer.choice);
            if answer.decision == Decision::Auto {
                match proposed {
                    Some(kind) => IntentJudgment {
                        intent: kind,
                        proposed: Some(kind),
                        decision: answer.decision,
                        confidence: answer.confidence,
                        coverage: answer.coverage,
                        content: None,
                        instruction: None,
                    },
                    None => IntentJudgment::review(None),
                }
            } else {
                IntentJudgment {
                    intent: UtteranceIntent::Review,
                    proposed,
                    decision: answer.decision,
                    confidence: answer.confidence,
                    coverage: answer.coverage,
                    content: None,
                    instruction: None,
                }
            }
        }
        Err(_) => IntentJudgment::review(None),
    }
}

/// Convenience wrapper returning only the intent label.
pub fn classify_intent(
    decider: Option<&dyn Decider>,
    utterance: &str,
    context: &str,
    focus: Option<FieldKind>,
    stop: &Stopper,
) -> UtteranceIntent {
    judge_intent(decider, utterance, context, focus, stop).intent
}

fn push_word_span(out: &mut Vec<(usize, usize, String)>, s: &str, start: usize, end: usize) {
    let word = &s[start..end];
    let norm = word
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    if !norm.is_empty() {
        out.push((start, end, norm));
    }
}

fn word_spans(s: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, ch) in s.char_indices() {
        if ch.is_whitespace() {
            if let Some(st) = start.take() {
                push_word_span(&mut out, s, st, i);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(st) = start {
        push_word_span(&mut out, s, st, s.len());
    }
    out
}

fn remove_phrase(utterance: &str, phrase: &str) -> Option<String> {
    let words = word_spans(utterance);
    let needle = match_tokens(phrase);
    let hay: Vec<String> = words.iter().map(|(_, _, w)| w.clone()).collect();
    let pos = find_token_window(&hay, &needle)?;
    let start = words[pos].0;
    let end = words[pos + needle.len() - 1].1;
    let before = utterance[..start].trim();
    let after = utterance[end..].trim();
    let remainder = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (true, false) => after.to_string(),
        (false, true) => before.to_string(),
        (false, false) => format!("{before} {after}"),
    };
    (!remainder.is_empty()).then_some(remainder)
}

/// Optionally split a mixed utterance when the caller already knows one or
/// both explicit fragments (for example from a parsed goal). The helper only
/// validates containment and removes matched words; it never guesses content
/// with a keyword table. With no fragments, a `Both` result yields empty parts
/// so callers stay on review instead of typing the whole command.
pub fn extract_intent_parts(
    intent: UtteranceIntent,
    utterance: &str,
    explicit_content: Option<&str>,
    explicit_instruction: Option<&str>,
) -> IntentParts {
    let utterance = utterance.trim();
    if intent == UtteranceIntent::Review || utterance.is_empty() {
        return IntentParts::default();
    }
    let content_fragment = explicit_content
        .map(str::trim)
        .filter(|s| !s.is_empty() && normalized_contains(utterance, s));
    let instruction_fragment = explicit_instruction
        .map(str::trim)
        .filter(|s| !s.is_empty() && normalized_contains(utterance, s));

    match intent {
        UtteranceIntent::Review => IntentParts::default(),
        UtteranceIntent::Instruction => IntentParts {
            content: None,
            instruction: Some(
                instruction_fragment
                    .unwrap_or(utterance)
                    .to_string(),
            ),
        },
        UtteranceIntent::Content => IntentParts {
            content: Some(content_fragment.unwrap_or(utterance).to_string()),
            instruction: None,
        },
        UtteranceIntent::Both => match (content_fragment, instruction_fragment) {
            (Some(c), Some(i)) if !normalized_equals(c, i) => IntentParts {
                content: Some(c.to_string()),
                instruction: Some(i.to_string()),
            },
            (Some(c), _) => IntentParts {
                content: Some(c.to_string()),
                instruction: remove_phrase(utterance, c),
            },
            (None, Some(i)) => IntentParts {
                content: remove_phrase(utterance, i),
                instruction: Some(i.to_string()),
            },
            (None, None) => IntentParts::default(),
        },
    }
}

// ---------- 3. focus / field identity ----------

/// Structural identity of the focused input field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FieldKind {
    SearchAddress,
    Composer,
    PlainText,
    PasswordPayment,
    Unknown,
}

impl FieldKind {
    pub fn id(self) -> &'static str {
        match self {
            FieldKind::SearchAddress => "search_address",
            FieldKind::Composer => "composer",
            FieldKind::PlainText => "plain_text",
            FieldKind::PasswordPayment => "password_payment",
            FieldKind::Unknown => "unknown",
        }
    }

    /// Fields that can accept ordinary search or content text.
    pub fn is_text_entry(self) -> bool {
        matches!(
            self,
            FieldKind::SearchAddress | FieldKind::Composer | FieldKind::PlainText
        )
    }

    /// Fields where an automatic search plan may focus and type.
    pub fn is_search_entry(self) -> bool {
        self.is_text_entry()
    }

    pub fn is_sensitive(self) -> bool {
        matches!(self, FieldKind::PasswordPayment)
    }
}

fn parse_field_id(id: &str) -> Option<FieldKind> {
    match id {
        "search_address" => Some(FieldKind::SearchAddress),
        "composer" => Some(FieldKind::Composer),
        "plain_text" => Some(FieldKind::PlainText),
        "password_payment" => Some(FieldKind::PasswordPayment),
        "unknown" => Some(FieldKind::Unknown),
        _ => None,
    }
}

/// Generic instruction for the focused-field identity question.
pub const FIELD_KIND_INSTRUCTIONS: &str = "Decide what kind of input field currently has focus from its described role and surrounding context. Choose unknown whenever the description is missing, ambiguous, or does not clearly match one kind.";

/// Closed option set for the field-kind Choice question.
pub fn field_kind_criteria() -> Vec<(String, String)> {
    vec![
        (
            "search_address".into(),
            "a field for a search query or an address/location entry".into(),
        ),
        (
            "composer".into(),
            "a text composition area for writing a message or other content".into(),
        ),
        (
            "plain_text".into(),
            "an ordinary text entry field for content".into(),
        ),
        (
            "password_payment".into(),
            "a field for a password, secret credential, or payment detail".into(),
        ),
        (
            "unknown".into(),
            "unclear, unsupported, or not one of the other kinds".into(),
        ),
    ]
}

pub fn field_kind_question() -> Question {
    Question::Choice {
        instructions: FIELD_KIND_INSTRUCTIONS.into(),
        criteria: field_kind_criteria(),
    }
}

/// Result of the field identity decision. Non-auto answers fall back to
/// `Unknown`, except a proposed sensitive field remains `PasswordPayment` so
/// safety fails closed.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldJudgment {
    pub kind: FieldKind,
    pub proposed: Option<FieldKind>,
    pub decision: Decision,
    pub confidence: f64,
    pub coverage: f64,
}

/// Judge the focused field kind with a generic decision-model question when a
/// decider is available. Absent/error/non-auto defaults to `Unknown` (or
/// `PasswordPayment` if the uncertain model proposed that sensitive kind).
pub fn judge_field_kind(
    decider: Option<&dyn Decider>,
    field_state: &str,
    stop: &Stopper,
) -> FieldJudgment {
    let Some(decider) = decider else {
        return FieldJudgment {
            kind: FieldKind::Unknown,
            proposed: None,
            decision: Decision::Review,
            confidence: 0.0,
            coverage: 0.0,
        };
    };
    match decide::classify(
        decider,
        field_state,
        FIELD_KIND_INSTRUCTIONS,
        field_kind_criteria(),
        stop,
    ) {
        Ok(answer) => {
            let proposed = parse_field_id(&answer.choice);
            let kind = if answer.decision == Decision::Auto {
                proposed.unwrap_or(FieldKind::Unknown)
            } else if proposed == Some(FieldKind::PasswordPayment) {
                FieldKind::PasswordPayment
            } else {
                FieldKind::Unknown
            };
            FieldJudgment {
                kind,
                proposed,
                decision: answer.decision,
                confidence: answer.confidence,
                coverage: answer.coverage,
            }
        }
        Err(_) => FieldJudgment {
            kind: FieldKind::Unknown,
            proposed: None,
            decision: Decision::Review,
            confidence: 0.0,
            coverage: 0.0,
        },
    }
}

/// Convenience wrapper returning only the conservative field kind.
pub fn classify_field_kind(
    decider: Option<&dyn Decider>,
    field_state: &str,
    stop: &Stopper,
) -> FieldKind {
    judge_field_kind(decider, field_state, stop).kind
}

// ---------- 2. typing provenance check ----------

/// What to do before typing a model-proposed text into the focused field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypingDecision {
    /// Verified content from the current goal and safe field.
    Allow,
    /// Uncertain provenance or field; ask the person rather than typing.
    Review,
    /// Instruction leakage, empty text, or a sensitive field; do not type.
    Deny,
}

impl TypingDecision {
    pub fn is_allowed(self) -> bool {
        matches!(self, TypingDecision::Allow)
    }
}

/// Read-only view of an intent or judgment for typing provenance.
pub trait TypingIntentView {
    fn intent(&self) -> UtteranceIntent;
    fn explicit_content(&self) -> Option<&str> {
        None
    }
    fn explicit_instruction(&self) -> Option<&str> {
        None
    }
}

impl TypingIntentView for UtteranceIntent {
    fn intent(&self) -> UtteranceIntent {
        *self
    }
}

impl TypingIntentView for IntentJudgment {
    fn intent(&self) -> UtteranceIntent {
        self.intent
    }
    fn explicit_content(&self) -> Option<&str> {
        self.content.as_deref()
    }
    fn explicit_instruction(&self) -> Option<&str> {
        self.instruction.as_deref()
    }
}

impl<T: TypingIntentView + ?Sized> TypingIntentView for &T {
    fn intent(&self) -> UtteranceIntent {
        (**self).intent()
    }
    fn explicit_content(&self) -> Option<&str> {
        (**self).explicit_content()
    }
    fn explicit_instruction(&self) -> Option<&str> {
        (**self).explicit_instruction()
    }
}

fn typing_allowed_view(
    goal: &str,
    text_to_type: &str,
    intent: &dyn TypingIntentView,
    focused_field: FieldKind,
) -> TypingDecision {
    if focused_field.is_sensitive() {
        return TypingDecision::Deny;
    }
    let typed = match_tokens(text_to_type);
    if typed.is_empty() {
        return TypingDecision::Deny;
    }
    let kind = intent.intent();
    if kind == UtteranceIntent::Instruction {
        return TypingDecision::Deny;
    }

    let explicit_content = intent
        .explicit_content()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let explicit_instruction = intent
        .explicit_instruction()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let provenance_ok = if let Some(content) = explicit_content {
        let content_tokens = match_tokens(content);
        !content_tokens.is_empty() && typed == content_tokens
    } else {
        let goal_tokens = match_tokens(goal);
        if goal_tokens.is_empty() {
            return TypingDecision::Deny;
        }
        if let Some(instruction) = explicit_instruction {
            let instruction_tokens = match_tokens(instruction);
            if !instruction_tokens.is_empty() && typed == instruction_tokens {
                return TypingDecision::Deny;
            }
        }
        let contained = find_token_window(&goal_tokens, &typed).is_some();
        if !contained {
            return TypingDecision::Deny;
        }
        // A mixed utterance as a whole still carries instruction wording. A
        // bare fragment of it may be the content part; the whole may not.
        if kind == UtteranceIntent::Both && typed == goal_tokens {
            return TypingDecision::Deny;
        }
        true
    };
    if !provenance_ok {
        return TypingDecision::Deny;
    }

    // Uncertain wording or an unrecognised field is no reason to stop when the
    // text is only a part of the person's own words: the rest of the sentence is
    // the command around it. The whole sentence may be the command itself.
    let uncertain = kind == UtteranceIntent::Review || focused_field == FieldKind::Unknown;
    if uncertain && explicit_content.is_none() && typed.len() >= match_tokens(goal).len() {
        return TypingDecision::Review;
    }
    TypingDecision::Allow
}

/// Verify that `text_to_type` is content from the current goal, not leaked
/// instruction text, before any model-proposed typing action.
///
/// - Instruction-only intent never auto-types.
/// - A sensitive field is always denied.
/// - Explicit extracted content must match the typed text exactly after
///   normalization; otherwise the text must be a contained token sequence in
///   the goal (and not the whole mixed utterance).
/// - With uncertain intent or an unknown field, only a proper part of the
///   person's own words is typed, never the whole sentence.
pub fn typing_allowed<I: TypingIntentView>(
    goal: &str,
    text_to_type: &str,
    intent: I,
    focused_field: FieldKind,
) -> TypingDecision {
    typing_allowed_view(goal, text_to_type, &intent, focused_field)
}

// ---------- 5. focused-plan safety ----------

/// One action in a model-generated focused plan, in structural form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlannedAction {
    Type { text: String },
    Other,
}

/// Decision for a model action plan evaluated against intent and focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusedPlanDecision {
    /// No unsafe typing action; proceed with the plan.
    Allow,
    /// Typing must be blocked; route the request through ordinary action
    /// selection instead of entering model or instruction text.
    BlockTypingRoute,
    /// Uncertain intent or provenance; ask the person.
    Review,
}

/// Evaluate a focused model action plan. Instruction-only intent always
/// blocks typing and routes the action; content intent uses the provenance
/// check, and so does ambiguous intent. No keyword table is consulted.
pub fn evaluate_focused_plan<I: TypingIntentView>(
    goal: &str,
    intent: I,
    focused_field: FieldKind,
    plan: &[PlannedAction],
) -> FocusedPlanDecision {
    let has_typing = plan
        .iter()
        .any(|action| matches!(action, PlannedAction::Type { .. }));
    if !has_typing {
        return if intent.intent() == UtteranceIntent::Review {
            FocusedPlanDecision::Review
        } else {
            FocusedPlanDecision::Allow
        };
    }
    match intent.intent() {
        UtteranceIntent::Instruction => FocusedPlanDecision::BlockTypingRoute,
        UtteranceIntent::Content | UtteranceIntent::Both | UtteranceIntent::Review => {
            let mut decision = FocusedPlanDecision::Allow;
            for action in plan {
                if let PlannedAction::Type { text } = action {
                    match typing_allowed_view(goal, text, &intent, focused_field) {
                        TypingDecision::Allow => {}
                        TypingDecision::Review => decision = FocusedPlanDecision::Review,
                        TypingDecision::Deny => return FocusedPlanDecision::BlockTypingRoute,
                    }
                }
            }
            decision
        }
    }
}

// ---------- 4. semantic search intent and submit contract ----------

/// What the person wants from a search-capable field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchIntent {
    /// Run the search and show results.
    Submit,
    /// Only place or edit text in the field; never submit.
    Draft,
    /// Uncertain or unavailable; never submit.
    Review,
}

/// Generic instruction for the search-purpose Choice question.
pub const SEARCH_INTENT_INSTRUCTIONS: &str = "Decide what the person wants done with the search query. Choose submit when they want the search executed and results shown. Choose draft when they only want text placed or edited in the field without running a search. Judge the meaning of the whole request and context, not any single word.";

/// Closed option set for the search-purpose Choice question.
pub fn search_intent_criteria() -> Vec<(String, String)> {
    vec![
        (
            "submit".into(),
            "the person wants the query executed and results shown".into(),
        ),
        (
            "draft".into(),
            "the person only wants the text placed or edited without running the search".into(),
        ),
    ]
}

pub fn search_intent_question() -> Question {
    Question::Choice {
        instructions: SEARCH_INTENT_INSTRUCTIONS.into(),
        criteria: search_intent_criteria(),
    }
}

/// Ask the decision layer whether a search should be submitted or only
/// drafted. Absent/error/non-auto defaults to [`SearchIntent::Review`].
pub fn classify_search_intent(
    decider: Option<&dyn Decider>,
    utterance: &str,
    context: &str,
    stop: &Stopper,
) -> SearchIntent {
    let Some(decider) = decider else {
        return SearchIntent::Review;
    };
    let state = format!(
        "The person said: {}\nContext: {}",
        utterance.trim(),
        context.trim()
    );
    let Ok(answer) = decide::classify(
        decider,
        &state,
        SEARCH_INTENT_INSTRUCTIONS,
        search_intent_criteria(),
        stop,
    ) else {
        return SearchIntent::Review;
    };
    if answer.decision != Decision::Auto {
        return SearchIntent::Review;
    }
    match answer.choice.as_str() {
        "submit" => SearchIntent::Submit,
        "draft" => SearchIntent::Draft,
        _ => SearchIntent::Review,
    }
}

/// How a submit action would be performed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmitMethod {
    /// A keyboard submit action, identified by the plan/executor.
    Key(String),
    /// A submit control, identified by the plan/executor.
    Control(String),
}

/// Structural model-generated search plan step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchStep {
    Focus { field: FieldKind, target: String },
    Type { text: String },
    Submit { method: SubmitMethod },
}

/// Contract for one search operation: exact query plus semantic purpose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchContract {
    pub query: String,
    pub intent: SearchIntent,
}

impl SearchContract {
    pub fn new(query: &str, intent: SearchIntent) -> Self {
        SearchContract {
            query: normalize_query(query),
            intent,
        }
    }

    pub fn for_submit(query: &str) -> Self {
        Self::new(query, SearchIntent::Submit)
    }

    pub fn for_draft(query: &str) -> Self {
        Self::new(query, SearchIntent::Draft)
    }

    /// Check a model-generated plan without executing it. `gate` is consulted
    /// only for a submit action that is otherwise ready; it is never consulted
    /// for draft/review intent or before focus and exact query typing.
    pub fn validate_plan(
        &self,
        plan: &[SearchStep],
        mut gate: impl FnMut(&SubmitMethod) -> bool,
    ) -> PlanCheck {
        let mut problems = Vec::new();
        fn note(problems: &mut Vec<SearchProblem>, problem: SearchProblem) {
            if !problems.contains(&problem) {
                problems.push(problem);
            }
        }
        let normalized = normalize_query(&self.query);
        if normalized.is_empty() {
            note(&mut problems, SearchProblem::EmptyQuery);
        }
        if self.intent == SearchIntent::Review {
            note(&mut problems, SearchProblem::NeedsReviewIntent);
        }

        let mut focused = false;
        let mut typed = false;
        let mut saw_type = false;
        let mut submit_seen = false;
        let mut submit_verified = false;

        for step in plan {
            match step {
                SearchStep::Focus { field, .. } => {
                    if field.is_search_entry() {
                        focused = true;
                        typed = false;
                    } else {
                        focused = false;
                        typed = false;
                        note(&mut problems, SearchProblem::UnsafeField(*field));
                    }
                }
                SearchStep::Type { text } => {
                    saw_type = true;
                    if !focused {
                        typed = false;
                        note(&mut problems, SearchProblem::MissingFocus);
                    } else if typed_matches_query(&self.query, text) {
                        typed = true;
                    } else {
                        typed = false;
                        note(
                            &mut problems,
                            SearchProblem::QueryMismatch {
                                expected: normalized.clone(),
                                provided: normalize_query(text),
                            },
                        );
                    }
                }
                SearchStep::Submit { method } => {
                    submit_seen = true;
                    if self.intent != SearchIntent::Submit {
                        note(
                            &mut problems,
                            SearchProblem::SubmitNotAllowed(self.intent),
                        );
                        continue;
                    }
                    if !focused || !typed {
                        note(&mut problems, SearchProblem::SubmitBeforeReady);
                        continue;
                    }
                    if gate(method) {
                        submit_verified = true;
                    } else {
                        note(&mut problems, SearchProblem::SubmitGateDenied);
                    }
                }
            }
        }

        match self.intent {
            SearchIntent::Submit => {
                if !focused {
                    note(&mut problems, SearchProblem::MissingFocus);
                }
                if !saw_type {
                    note(&mut problems, SearchProblem::MissingTyping);
                }
                if !submit_seen {
                    note(&mut problems, SearchProblem::MissingSubmit);
                }
            }
            SearchIntent::Draft => {
                if !focused {
                    note(&mut problems, SearchProblem::MissingFocus);
                }
                if !saw_type {
                    note(&mut problems, SearchProblem::MissingTyping);
                }
            }
            SearchIntent::Review => {}
        }

        let valid = problems.is_empty()
            && focused
            && typed
            && match self.intent {
                SearchIntent::Submit => submit_verified,
                SearchIntent::Draft => !submit_seen,
                SearchIntent::Review => false,
            };

        PlanCheck {
            valid,
            focus_verified: focused,
            query_fidelity: typed,
            submit_verified,
            submit_seen,
            problems,
        }
    }

    /// Execute one model plan step through the pure submit state machine.
    /// Report observable screen changes with [`SubmitState::observe`].
    pub fn apply_step(
        &self,
        state: &mut SubmitState,
        step: &SearchStep,
        mut gate: impl FnMut(&SubmitMethod) -> bool,
    ) -> StepOutcome {
        if matches!(
            state.outcome,
            SearchOutcome::Complete | SearchOutcome::Review
        ) {
            return StepOutcome::Rejected(SearchProblem::AlreadyFinished);
        }
        if state.awaiting_evidence {
            return StepOutcome::Rejected(SearchProblem::EvidencePending);
        }
        match step {
            SearchStep::Focus { field, .. } => {
                if !field.is_search_entry() {
                    let problem = SearchProblem::UnsafeField(*field);
                    state.failure = Some(problem.clone());
                    return StepOutcome::Rejected(problem);
                }
                state.focused_field = Some(*field);
                state.typed = None;
                state.typed_matches_query = false;
                state.failure = None;
                StepOutcome::Applied
            }
            SearchStep::Type { text } => {
                let Some(field) = state.focused_field else {
                    let problem = SearchProblem::MissingFocus;
                    state.failure = Some(problem.clone());
                    return StepOutcome::Rejected(problem);
                };
                if !field.is_search_entry() {
                    let problem = SearchProblem::UnsafeField(field);
                    state.failure = Some(problem.clone());
                    return StepOutcome::Rejected(problem);
                }
                if !typed_matches_query(&self.query, text) {
                    let problem = SearchProblem::QueryMismatch {
                        expected: normalize_query(&self.query),
                        provided: normalize_query(text),
                    };
                    state.typed = Some(text.clone());
                    state.typed_matches_query = false;
                    state.failure = Some(problem.clone());
                    return StepOutcome::Rejected(problem);
                }
                state.typed = Some(text.clone());
                state.typed_matches_query = true;
                state.failure = None;
                StepOutcome::Applied
            }
            SearchStep::Submit { method } => {
                if self.intent != SearchIntent::Submit {
                    let problem = SearchProblem::SubmitNotAllowed(self.intent);
                    state.failure = Some(problem.clone());
                    return StepOutcome::Rejected(problem);
                }
                let focused_ok = state
                    .focused_field
                    .is_some_and(FieldKind::is_search_entry);
                if !focused_ok || !state.typed_matches_query {
                    let problem = SearchProblem::SubmitBeforeReady;
                    state.failure = Some(problem.clone());
                    return StepOutcome::Rejected(problem);
                }
                if state.tried_methods.contains(method) {
                    let problem = SearchProblem::AlternateRequired;
                    state.failure = Some(problem.clone());
                    state.outcome = SearchOutcome::Review;
                    return StepOutcome::Rejected(problem);
                }
                if state.tried_methods.len() >= 2 || state.submit_attempts >= 2 {
                    let problem = SearchProblem::RetryLimit;
                    state.failure = Some(problem.clone());
                    state.outcome = SearchOutcome::Review;
                    return StepOutcome::Rejected(problem);
                }
                if !gate(method) {
                    state.gate_denials += 1;
                    state.tried_methods.push(method.clone());
                    state.last_method = Some(method.clone());
                    let problem = SearchProblem::SubmitGateDenied;
                    state.failure = Some(problem.clone());
                    if state.tried_methods.len() >= 2 {
                        state.outcome = SearchOutcome::Review;
                    }
                    return StepOutcome::Rejected(problem);
                }
                if state.submit_attempts > 0 || state.gate_denials > 0 {
                    state.alternate_used = true;
                }
                state.submit_attempts += 1;
                state.tried_methods.push(method.clone());
                state.last_method = Some(method.clone());
                state.awaiting_evidence = true;
                state.outcome = SearchOutcome::AwaitingEvidence;
                state.failure = None;
                StepOutcome::Applied
            }
        }
    }
}

/// Result flags/problem report for a model-generated search plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanCheck {
    pub valid: bool,
    pub focus_verified: bool,
    pub query_fidelity: bool,
    pub submit_verified: bool,
    pub submit_seen: bool,
    pub problems: Vec<SearchProblem>,
}

/// True only when a valid submit-intent plan focuses an appropriate field,
/// types the exact query, and includes a submit action the gate allows.
/// Draft/review intent always returns false.
pub fn plan_has_verified_submit(
    contract: &SearchContract,
    plan: &[SearchStep],
    gate: impl FnMut(&SubmitMethod) -> bool,
) -> bool {
    let check = contract.validate_plan(plan, gate);
    check.valid && check.submit_verified
}

/// Reasons a search plan or state transition was rejected/needs review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchProblem {
    EmptyQuery,
    NeedsReviewIntent,
    MissingFocus,
    UnsafeField(FieldKind),
    MissingTyping,
    QueryMismatch { expected: String, provided: String },
    SubmitNotAllowed(SearchIntent),
    SubmitBeforeReady,
    SubmitGateDenied,
    MissingSubmit,
    AlternateRequired,
    RetryLimit,
    EvidencePending,
    AlreadyFinished,
    MissingBaseline,
    NoFreshChange,
    SuggestionsVisible,
}

impl fmt::Display for SearchProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SearchProblem::EmptyQuery => write!(f, "the search query is empty"),
            SearchProblem::NeedsReviewIntent => {
                write!(f, "search intent is not clear enough to act automatically")
            }
            SearchProblem::MissingFocus => write!(f, "the plan did not focus an input field"),
            SearchProblem::UnsafeField(kind) => {
                write!(f, "the plan focused an inappropriate field: {}", kind.id())
            }
            SearchProblem::MissingTyping => write!(f, "the plan did not type the query"),
            SearchProblem::QueryMismatch { expected, provided } => write!(
                f,
                "typed text does not match the exact query: expected {expected:?}, got {provided:?}"
            ),
            SearchProblem::SubmitNotAllowed(intent) => {
                write!(f, "submitting is not allowed for intent {}", intent.id())
            }
            SearchProblem::SubmitBeforeReady => {
                write!(f, "the plan tried to submit before focus and exact typing were verified")
            }
            SearchProblem::SubmitGateDenied => {
                write!(f, "the submit action was denied by the gate")
            }
            SearchProblem::MissingSubmit => write!(f, "the plan has no verified submit action"),
            SearchProblem::AlternateRequired => {
                write!(f, "recovery requires a different alternate submit action")
            }
            SearchProblem::RetryLimit => {
                write!(f, "the bounded submit recovery limit was reached")
            }
            SearchProblem::EvidencePending => {
                write!(f, "waiting for fresh screen evidence after submit")
            }
            SearchProblem::AlreadyFinished => write!(f, "the search contract already finished"),
            SearchProblem::MissingBaseline => {
                write!(f, "no pre-submit screen baseline was recorded")
            }
            SearchProblem::NoFreshChange => {
                write!(f, "the screen did not change after submit")
            }
            SearchProblem::SuggestionsVisible => {
                write!(f, "suggestions were still visible after submit")
            }
        }
    }
}

impl SearchIntent {
    pub fn id(self) -> &'static str {
        match self {
            SearchIntent::Submit => "submit",
            SearchIntent::Draft => "draft",
            SearchIntent::Review => "review",
        }
    }
}

/// Observable properties of the screen before or after a submit attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScreenEvidence {
    pub url: String,
    pub title: String,
    pub content: String,
    pub suggestions_visible: bool,
}

impl ScreenEvidence {
    /// True when URL, title, or content differs from the earlier screen.
    pub fn changed_from(&self, before: &ScreenEvidence) -> bool {
        self.url != before.url || self.title != before.title || self.content != before.content
    }

    pub fn suggestions_dismissed(&self) -> bool {
        !self.suggestions_visible
    }
}

/// Lifecycle of a search submit contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchOutcome {
    Pending,
    AwaitingEvidence,
    AwaitingAlternate,
    Complete,
    Review,
}

/// Result of applying one plan step to [`SubmitState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepOutcome {
    Applied,
    Rejected(SearchProblem),
}

impl StepOutcome {
    pub fn is_applied(&self) -> bool {
        matches!(self, StepOutcome::Applied)
    }
}

/// Pure submit state. `entered` is set only after a gate-allowed submit is
/// followed by fresh confirming screen evidence (success).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmitState {
    pub focused_field: Option<FieldKind>,
    pub typed: Option<String>,
    pub typed_matches_query: bool,
    /// Gate-allowed submit actions actually executed.
    pub submit_attempts: u8,
    pub alternate_used: bool,
    pub gate_denials: u8,
    pub tried_methods: Vec<SubmitMethod>,
    pub last_method: Option<SubmitMethod>,
    pub awaiting_evidence: bool,
    pub baseline: Option<ScreenEvidence>,
    /// True only after gate + fresh confirming screen evidence.
    pub entered: bool,
    pub outcome: SearchOutcome,
    pub failure: Option<SearchProblem>,
}

impl Default for SubmitState {
    fn default() -> Self {
        SubmitState {
            focused_field: None,
            typed: None,
            typed_matches_query: false,
            submit_attempts: 0,
            alternate_used: false,
            gate_denials: 0,
            tried_methods: Vec::new(),
            last_method: None,
            awaiting_evidence: false,
            baseline: None,
            entered: false,
            outcome: SearchOutcome::Pending,
            failure: None,
        }
    }
}

impl SubmitState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_baseline(screen: ScreenEvidence) -> Self {
        let mut state = Self::default();
        state.baseline = Some(screen);
        state
    }

    fn can_retry_alternate(&self) -> bool {
        self.submit_attempts < 2
            && self.tried_methods.len() < 2
            && !self.alternate_used
    }

    /// Report a fresh observation. Before a submit it stores the baseline.
    /// After a gate-allowed submit it checks that URL/title/content changed and
    /// suggestions were dismissed; only then is `entered` set and `Complete`
    /// returned. Bounded recovery allows one alternate submit method, then
    /// moves to `Review`.
    pub fn observe(&mut self, screen: ScreenEvidence) -> SearchOutcome {
        if matches!(
            self.outcome,
            SearchOutcome::Complete | SearchOutcome::Review
        ) {
            return self.outcome;
        }
        if !self.awaiting_evidence {
            self.baseline = Some(screen);
            return self.outcome;
        }
        self.awaiting_evidence = false;

        let Some(before) = self.baseline.as_ref() else {
            self.failure = Some(SearchProblem::MissingBaseline);
            self.baseline = Some(screen);
            self.outcome = if self.can_retry_alternate() {
                SearchOutcome::AwaitingAlternate
            } else {
                SearchOutcome::Review
            };
            return self.outcome;
        };

        let changed = screen.changed_from(before);
        let dismissed = screen.suggestions_dismissed();
        if changed && dismissed {
            self.entered = true;
            self.outcome = SearchOutcome::Complete;
            self.failure = None;
            self.baseline = Some(screen);
            return self.outcome;
        }

        self.failure = Some(if !changed {
            SearchProblem::NoFreshChange
        } else {
            SearchProblem::SuggestionsVisible
        });
        // Keep the pre-submit baseline for the bounded alternate attempt so a
        // partially changed screen still counts as changed once suggestions
        // finally dismiss. If there was no baseline, adopt this screen for
        // the next attempt to compare against.
        if self.baseline.is_none() {
            self.baseline = Some(screen);
        }
        self.outcome = if self.can_retry_alternate() {
            SearchOutcome::AwaitingAlternate
        } else {
            SearchOutcome::Review
        };
        self.outcome
    }

    /// Human-readable final report for logging or the person.
    pub fn report(&self) -> String {
        match self.outcome {
            SearchOutcome::Complete => "search complete with fresh screen evidence".into(),
            SearchOutcome::Review => match &self.failure {
                Some(problem) => format!("search needs review: {problem}"),
                None => "search needs review".into(),
            },
            SearchOutcome::AwaitingAlternate => {
                "one alternate submit action remains after no confirming change".into()
            }
            SearchOutcome::AwaitingEvidence => {
                "waiting for fresh screen evidence after submit".into()
            }
            SearchOutcome::Pending => match &self.failure {
                Some(problem) => format!("search not submitted: {problem}"),
                None => "search pending".into(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decide::Answer;
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicUsize, Ordering};

    enum Reply {
        Choice {
            id: &'static str,
            decision: Decision,
        },
        Down,
    }

    struct ScriptedDecider {
        reply: Reply,
        seen: RefCell<Vec<(String, Vec<(String, Question)>)>>,
    }

    impl ScriptedDecider {
        fn auto(id: &'static str) -> Self {
            ScriptedDecider {
                reply: Reply::Choice {
                    id,
                    decision: Decision::Auto,
                },
                seen: RefCell::new(Vec::new()),
            }
        }

        fn review(id: &'static str) -> Self {
            ScriptedDecider {
                reply: Reply::Choice {
                    id,
                    decision: Decision::Review,
                },
                seen: RefCell::new(Vec::new()),
            }
        }

        fn down() -> Self {
            ScriptedDecider {
                reply: Reply::Down,
                seen: RefCell::new(Vec::new()),
            }
        }

        fn question(&self) -> Question {
            self.seen.borrow()[0].1[0].1.clone()
        }

        fn state(&self) -> String {
            self.seen.borrow()[0].0.clone()
        }
    }

    impl Decider for ScriptedDecider {
        fn name(&self) -> &str {
            "scripted-test-decider"
        }

        fn ask(
            &self,
            state: &str,
            questions: &[(String, Question)],
            _stop: &Stopper,
        ) -> Result<Vec<(String, Answer)>, String> {
            self.seen
                .borrow_mut()
                .push((state.to_string(), questions.to_vec()));
            match &self.reply {
                Reply::Down => Err("decider unavailable".into()),
                Reply::Choice { id, decision } => {
                    let mut out = Vec::new();
                    for (name, question) in questions {
                        let options = question.options();
                        let chosen = options
                            .iter()
                            .find(|(option, _)| option == id)
                            .map(|(option, _)| option.clone())
                            .unwrap_or_else(|| options[0].0.clone());
                        let selected = if *decision == Decision::Auto { 0.92 } else { 0.48 };
                        let rest = if options.len() > 1 {
                            (1.0 - selected) / (options.len() - 1) as f64
                        } else {
                            0.0
                        };
                        let probabilities = options
                            .iter()
                            .map(|(option, _)| {
                                (
                                    option.clone(),
                                    if option == &chosen { selected } else { rest },
                                )
                            })
                            .collect();
                        let answer = Answer {
                            choice: chosen,
                            probabilities,
                            confidence: selected,
                            margin: 0.3,
                            coverage: 0.95,
                            score: None,
                            decision: *decision,
                        };
                        out.push((name.clone(), answer));
                    }
                    Ok(out)
                }
            }
        }
    }

    fn option_ids(q: &Question) -> Vec<String> {
        q.options().into_iter().map(|(id, _)| id).collect()
    }

    fn mixed_judgment(content: &str, instruction: Option<&str>) -> IntentJudgment {
        IntentJudgment {
            intent: UtteranceIntent::Both,
            proposed: Some(UtteranceIntent::Both),
            decision: Decision::Auto,
            confidence: 0.92,
            coverage: 0.95,
            content: Some(content.into()),
            instruction: instruction.map(str::to_string),
        }
    }

    // ---------- 1. intent separation ----------

    #[test]
    fn command_while_search_field_focused_is_instruction() {
        let decider = ScriptedDecider::auto("instruction");
        let stop = Stopper::default();
        let judgment = judge_intent(
            Some(&decider),
            "scroll down a little",
            "A search field already has focus.",
            Some(FieldKind::SearchAddress),
            &stop,
        );
        assert_eq!(judgment.intent, UtteranceIntent::Instruction);
        assert_eq!(judgment.decision, Decision::Auto);
        assert!(decider.state().contains("scroll down a little"));
        assert!(decider.state().contains("search_address"));
        assert_eq!(
            option_ids(&decider.question()),
            vec!["instruction", "content", "both"]
        );
    }

    #[test]
    fn explicit_write_request_is_content() {
        let decider = ScriptedDecider::auto("content");
        let stop = Stopper::default();
        let judgment = judge_intent(Some(&decider), "type hello", "", Some(FieldKind::PlainText), &stop);
        assert_eq!(judgment.intent, UtteranceIntent::Content);
        assert_eq!(judgment.decision, Decision::Auto);
        assert_eq!(option_ids(&decider.question()), vec!["instruction", "content", "both"]);
    }

    #[test]
    fn mixed_request_is_both_and_supports_optional_extraction() {
        let decider = ScriptedDecider::auto("both");
        let stop = Stopper::default();
        let judgment = judge_intent(
            Some(&decider),
            "type hello then scroll down",
            "",
            Some(FieldKind::PlainText),
            &stop,
        );
        assert_eq!(judgment.intent, UtteranceIntent::Both);

        let parts = extract_intent_parts(
            judgment.intent,
            "type hello then scroll down",
            Some("hello"),
            None,
        );
        assert_eq!(parts.content.as_deref(), Some("hello"));
        assert_eq!(parts.instruction.as_deref(), Some("type then scroll down"));

        let explicit = extract_intent_parts(
            judgment.intent,
            "type hello then scroll down",
            Some("hello"),
            Some("then scroll down"),
        );
        assert_eq!(explicit.content.as_deref(), Some("hello"));
        assert_eq!(explicit.instruction.as_deref(), Some("then scroll down"));

        let no_fragments = extract_intent_parts(judgment.intent, "type hello then scroll down", None, None);
        assert_eq!(no_fragments, IntentParts::default());
    }

    #[test]
    fn ambiguous_intent_is_review_not_content() {
        let decider = ScriptedDecider::review("content");
        let stop = Stopper::default();
        let judgment = judge_intent(Some(&decider), "hello maybe", "", None, &stop);
        assert_eq!(judgment.intent, UtteranceIntent::Review);
        assert_eq!(judgment.proposed, Some(UtteranceIntent::Content));
        assert_eq!(judgment.decision, Decision::Review);
    }

    #[test]
    fn decider_error_or_absence_is_review_never_content() {
        let stop = Stopper::default();
        let down = ScriptedDecider::down();
        assert_eq!(
            judge_intent(Some(&down), "type hello", "", None, &stop).intent,
            UtteranceIntent::Review
        );
        assert_eq!(
            judge_intent(None, "type hello", "", None, &stop).intent,
            UtteranceIntent::Review
        );
        assert_eq!(
            classify_intent(None, "type hello", "", None, &stop),
            UtteranceIntent::Review
        );
    }

    // ---------- 3. field identity ----------

    #[test]
    fn field_kind_uses_generic_choice_question() {
        let decider = ScriptedDecider::auto("search_address");
        let stop = Stopper::default();
        let judgment = judge_field_kind(Some(&decider), "role: query entry", &stop);
        assert_eq!(judgment.kind, FieldKind::SearchAddress);
        assert_eq!(judgment.decision, Decision::Auto);
        assert_eq!(
            option_ids(&decider.question()),
            vec![
                "search_address",
                "composer",
                "plain_text",
                "password_payment",
                "unknown"
            ]
        );
    }

    #[test]
    fn field_kind_is_conservative_when_absent_uncertain_or_down() {
        let stop = Stopper::default();
        assert_eq!(classify_field_kind(None, "field", &stop), FieldKind::Unknown);
        let down = ScriptedDecider::down();
        assert_eq!(classify_field_kind(Some(&down), "field", &stop), FieldKind::Unknown);
        let uncertain = ScriptedDecider::review("plain_text");
        assert_eq!(classify_field_kind(Some(&uncertain), "field", &stop), FieldKind::Unknown);
        let uncertain_sensitive = ScriptedDecider::review("password_payment");
        assert_eq!(
            classify_field_kind(Some(&uncertain_sensitive), "field", &stop),
            FieldKind::PasswordPayment
        );
        let sensitive = ScriptedDecider::auto("password_payment");
        assert_eq!(
            classify_field_kind(Some(&sensitive), "field", &stop),
            FieldKind::PasswordPayment
        );
    }

    // ---------- 2. typing provenance ----------

    #[test]
    fn instruction_text_is_not_typed() {
        assert_eq!(
            typing_allowed(
                "scroll down a little",
                "scroll down a little",
                UtteranceIntent::Instruction,
                FieldKind::PlainText
            ),
            TypingDecision::Deny
        );
        assert_eq!(
            typing_allowed(
                "scroll down a little",
                "down",
                UtteranceIntent::Instruction,
                FieldKind::PlainText
            ),
            TypingDecision::Deny
        );
    }

    #[test]
    fn explicit_write_content_is_allowed() {
        assert_eq!(
            typing_allowed(
                "type hello",
                "hello",
                UtteranceIntent::Content,
                FieldKind::PlainText
            ),
            TypingDecision::Allow
        );
        let judgment = IntentJudgment {
            intent: UtteranceIntent::Content,
            proposed: Some(UtteranceIntent::Content),
            decision: Decision::Auto,
            confidence: 0.92,
            coverage: 0.95,
            content: Some("hello".into()),
            instruction: None,
        };
        assert_eq!(
            typing_allowed("type hello", "hello", &judgment, FieldKind::Composer),
            TypingDecision::Allow
        );
    }

    #[test]
    fn query_from_goal_is_allowed_in_search_field() {
        assert_eq!(
            typing_allowed(
                "search for amber lanterns",
                "amber lanterns",
                UtteranceIntent::Both,
                FieldKind::SearchAddress
            ),
            TypingDecision::Allow
        );
        let judgment = mixed_judgment("amber lanterns", Some("search for"));
        assert_eq!(
            typing_allowed(
                "search for amber lanterns",
                "amber lanterns",
                &judgment,
                FieldKind::SearchAddress
            ),
            TypingDecision::Allow
        );
        assert_eq!(
            typing_allowed(
                "search for amber lanterns",
                "amber",
                &judgment,
                FieldKind::SearchAddress
            ),
            TypingDecision::Deny,
            "explicit content comparison is exact, not a prefix"
        );
    }

    #[test]
    fn appended_command_text_is_rejected() {
        assert_eq!(
            typing_allowed(
                "type hello",
                "hello scroll down a little",
                UtteranceIntent::Content,
                FieldKind::PlainText
            ),
            TypingDecision::Deny
        );
        let judgment = mixed_judgment("hello", Some("scroll down a little"));
        assert_eq!(
            typing_allowed(
                "type hello and scroll down a little",
                "hello scroll down a little",
                &judgment,
                FieldKind::PlainText
            ),
            TypingDecision::Deny
        );
        assert_eq!(
            typing_allowed(
                "scroll down a little",
                "scroll down a little",
                UtteranceIntent::Both,
                FieldKind::SearchAddress
            ),
            TypingDecision::Deny,
            "the whole mixed utterance is not content"
        );
    }

    #[test]
    fn field_rules_are_conservative_for_sensitive_and_unknown_fields() {
        assert_eq!(
            typing_allowed(
                "type hello",
                "hello",
                UtteranceIntent::Content,
                FieldKind::PasswordPayment
            ),
            TypingDecision::Deny
        );
        assert_eq!(
            typing_allowed(
                "type hello",
                "hello",
                UtteranceIntent::Content,
                FieldKind::Unknown
            ),
            TypingDecision::Allow,
            "a part of the person's own words"
        );
        for (kind, field) in [(UtteranceIntent::Review, FieldKind::PlainText), (UtteranceIntent::Content, FieldKind::Unknown)] {
            assert_eq!(typing_allowed("type hello", "type hello", kind, field), TypingDecision::Review, "never the whole sentence in doubt");
            assert_eq!(typing_allowed("type hello", "delete it", kind, field), TypingDecision::Deny, "never words the person did not say");
        }
        assert_eq!(typing_allowed("type hello", "hello", UtteranceIntent::Review, FieldKind::PasswordPayment), TypingDecision::Deny);
        assert_eq!(typing_allowed("type hello", "hello", UtteranceIntent::Instruction, FieldKind::PlainText), TypingDecision::Deny);
        let explicit = IntentJudgment {
            intent: UtteranceIntent::Content,
            proposed: Some(UtteranceIntent::Content),
            decision: Decision::Auto,
            confidence: 0.92,
            coverage: 0.95,
            content: Some("hello".into()),
            instruction: None,
        };
        assert_eq!(
            typing_allowed("type hello", "hello", &explicit, FieldKind::Unknown),
            TypingDecision::Allow
        );
        assert_eq!(
            typing_allowed("type hello", "hello", UtteranceIntent::Review, FieldKind::PlainText),
            TypingDecision::Allow
        );
        assert_eq!(
            typing_allowed("type hello", "   ", UtteranceIntent::Content, FieldKind::PlainText),
            TypingDecision::Deny
        );
    }

    // ---------- 4. search-submit contract ----------

    fn initial_screen() -> ScreenEvidence {
        ScreenEvidence {
            url: "https://alpha.test/".into(),
            title: "Alpha".into(),
            content: "home".into(),
            suggestions_visible: false,
        }
    }

    fn results_screen() -> ScreenEvidence {
        ScreenEvidence {
            url: "https://alpha.test/q?q=amber+lanterns".into(),
            title: "Results for amber lanterns".into(),
            content: "result one".into(),
            suggestions_visible: false,
        }
    }

    fn focus_step() -> SearchStep {
        SearchStep::Focus {
            field: FieldKind::SearchAddress,
            target: "field-1".into(),
        }
    }

    fn type_step(text: &str) -> SearchStep {
        SearchStep::Type { text: text.into() }
    }

    fn key_submit() -> SearchStep {
        SearchStep::Submit {
            method: SubmitMethod::Key("enter".into()),
        }
    }

    fn control_submit() -> SearchStep {
        SearchStep::Submit {
            method: SubmitMethod::Control("submit-control".into()),
        }
    }

    #[test]
    fn search_intent_question_is_semantic_and_fails_closed() {
        let stop = Stopper::default();
        let submit = ScriptedDecider::auto("submit");
        assert_eq!(
            classify_search_intent(Some(&submit), "run the query", "", &stop),
            SearchIntent::Submit
        );
        assert_eq!(
            option_ids(&submit.question()),
            vec!["submit", "draft"]
        );
        let draft = ScriptedDecider::auto("draft");
        assert_eq!(
            classify_search_intent(Some(&draft), "put the words in", "", &stop),
            SearchIntent::Draft
        );
        let uncertain = ScriptedDecider::review("submit");
        assert_eq!(
            classify_search_intent(Some(&uncertain), "maybe", "", &stop),
            SearchIntent::Review
        );
        assert_eq!(
            classify_search_intent(None, "run the query", "", &stop),
            SearchIntent::Review
        );
        let down = ScriptedDecider::down();
        assert_eq!(
            classify_search_intent(Some(&down), "run the query", "", &stop),
            SearchIntent::Review
        );
    }

    #[test]
    fn query_normalization_and_fidelity() {
        assert_eq!(normalize_query("  Amber   Lanterns  "), "amber lanterns");
        assert!(typed_matches_query("amber lanterns", "Amber lanterns"));
        assert!(!typed_matches_query("amber lanterns", "amber lantern"));
        assert!(!typed_matches_query("amber lanterns", "amber lanterns extra"));
    }

    #[test]
    fn altered_typed_query_is_rejected() {
        let contract = SearchContract::for_submit("amber lanterns");
        let plan = vec![
            focus_step(),
            type_step("amber lantern"),
            key_submit(),
        ];
        let gate_calls = AtomicUsize::new(0);
        let check = contract.validate_plan(&plan, |_| {
            gate_calls.fetch_add(1, Ordering::SeqCst);
            true
        });
        assert!(!check.valid);
        assert!(!check.query_fidelity);
        assert!(!check.submit_verified);
        assert!(check
            .problems
            .iter()
            .any(|p| matches!(p, SearchProblem::QueryMismatch { .. })));
        assert_eq!(gate_calls.load(Ordering::SeqCst), 0, "unready submit never reaches gate");
        assert!(!plan_has_verified_submit(&contract, &plan, |_| true));
    }

    #[test]
    fn query_mismatch_can_be_corrected_in_state_and_plan() {
        let contract = SearchContract::for_submit("amber lanterns");
        let mut state = SubmitState::with_baseline(initial_screen());
        assert_eq!(
            contract.apply_step(&mut state, &focus_step(), |_| true),
            StepOutcome::Applied
        );
        let wrong = contract.apply_step(&mut state, &type_step("amber lantern"), |_| true);
        assert!(matches!(
            wrong,
            StepOutcome::Rejected(SearchProblem::QueryMismatch { .. })
        ));
        assert!(!state.typed_matches_query);
        assert_eq!(
            contract.apply_step(&mut state, &type_step("amber lanterns"), |_| true),
            StepOutcome::Applied
        );
        assert!(state.typed_matches_query);
        assert_eq!(
            contract.apply_step(&mut state, &key_submit(), |_| true),
            StepOutcome::Applied
        );
        assert!(state.awaiting_evidence);
        assert!(!state.entered);
        assert_eq!(state.observe(results_screen()), SearchOutcome::Complete);
        assert!(state.entered);

        let corrected_plan = vec![focus_step(), type_step("amber lanterns"), key_submit()];
        assert!(plan_has_verified_submit(&contract, &corrected_plan, |_| true));
    }

    #[test]
    fn denied_enter_is_not_counted_and_alternate_is_gated() {
        let contract = SearchContract::for_submit("amber lanterns");
        let mut state = SubmitState::with_baseline(initial_screen());
        assert!(contract.apply_step(&mut state, &focus_step(), |_| true).is_applied());
        assert!(contract.apply_step(&mut state, &type_step("amber lanterns"), |_| true).is_applied());

        let denied = contract.apply_step(&mut state, &key_submit(), |_| false);
        assert_eq!(
            denied,
            StepOutcome::Rejected(SearchProblem::SubmitGateDenied)
        );
        assert_eq!(state.submit_attempts, 0, "denied submit did not execute");
        assert_eq!(state.gate_denials, 1);
        assert!(!state.entered);
        assert_eq!(state.outcome, SearchOutcome::Pending);

        let gate_calls = AtomicUsize::new(0);
        let allowed = contract.apply_step(&mut state, &control_submit(), |_| {
            gate_calls.fetch_add(1, Ordering::SeqCst);
            true
        });
        assert_eq!(allowed, StepOutcome::Applied);
        assert_eq!(gate_calls.load(Ordering::SeqCst), 1);
        assert_eq!(state.submit_attempts, 1);
        assert!(state.alternate_used);
        assert!(!state.entered, "gate alone does not mark success");
        assert_eq!(state.observe(results_screen()), SearchOutcome::Complete);
        assert!(state.entered);
    }

    #[test]
    fn typing_only_is_not_complete_and_draft_never_submits() {
        let submit_contract = SearchContract::for_submit("amber lanterns");
        let typed_plan = vec![focus_step(), type_step("amber lanterns")];
        let check = submit_contract.validate_plan(&typed_plan, |_| true);
        assert!(!check.valid);
        assert!(check.submit_seen == false);
        assert!(check.problems.contains(&SearchProblem::MissingSubmit));
        assert!(!plan_has_verified_submit(&submit_contract, &typed_plan, |_| true));

        let mut state = SubmitState::with_baseline(initial_screen());
        assert!(submit_contract
            .apply_step(&mut state, &focus_step(), |_| true)
            .is_applied());
        assert!(submit_contract
            .apply_step(&mut state, &type_step("amber lanterns"), |_| true)
            .is_applied());
        assert_eq!(state.outcome, SearchOutcome::Pending);
        assert!(!state.entered);
        assert_eq!(state.observe(results_screen()), SearchOutcome::Pending);

        let draft = SearchContract::for_draft("amber lanterns");
        let draft_plan = vec![focus_step(), type_step("amber lanterns")];
        let draft_check = draft.validate_plan(&draft_plan, |_| {
            panic!("draft validation must not consult gate");
        });
        assert!(draft_check.valid);
        assert!(!draft_check.submit_verified);
        assert!(!plan_has_verified_submit(&draft, &draft_plan, |_| true));

        let with_submit = vec![focus_step(), type_step("amber lanterns"), key_submit()];
        let gate_calls = AtomicUsize::new(0);
        let draft_check = draft.validate_plan(&with_submit, |_| {
            gate_calls.fetch_add(1, Ordering::SeqCst);
            true
        });
        assert!(!draft_check.valid);
        assert_eq!(gate_calls.load(Ordering::SeqCst), 0);
        assert!(draft_check
            .problems
            .iter()
            .any(|p| matches!(p, SearchProblem::SubmitNotAllowed(SearchIntent::Draft))));
        assert!(!plan_has_verified_submit(&draft, &with_submit, |_| true));

        let mut draft_state = SubmitState::with_baseline(initial_screen());
        assert!(draft
            .apply_step(&mut draft_state, &focus_step(), |_| true)
            .is_applied());
        assert!(draft
            .apply_step(&mut draft_state, &type_step("amber lanterns"), |_| true)
            .is_applied());
        let rejected = draft.apply_step(&mut draft_state, &key_submit(), |_| {
            panic!("draft submit must not consult gate");
        });
        assert!(matches!(
            rejected,
            StepOutcome::Rejected(SearchProblem::SubmitNotAllowed(SearchIntent::Draft))
        ));
        assert_eq!(draft_state.submit_attempts, 0);
        assert!(!draft_state.entered);
    }

    #[test]
    fn no_change_allows_one_alternate_then_reviews_with_report() {
        let contract = SearchContract::for_submit("amber lanterns");
        let mut state = SubmitState::with_baseline(initial_screen());
        assert!(contract.apply_step(&mut state, &focus_step(), |_| true).is_applied());
        assert!(contract.apply_step(&mut state, &type_step("amber lanterns"), |_| true).is_applied());
        assert!(contract.apply_step(&mut state, &key_submit(), |_| true).is_applied());
        assert_eq!(state.submit_attempts, 1);
        assert_eq!(
            state.observe(initial_screen()),
            SearchOutcome::AwaitingAlternate
        );
        assert_eq!(state.failure, Some(SearchProblem::NoFreshChange));
        assert!(!state.entered);

        assert!(contract.apply_step(&mut state, &control_submit(), |_| true).is_applied());
        assert_eq!(state.submit_attempts, 2);
        assert!(state.alternate_used);
        assert_eq!(state.observe(initial_screen()), SearchOutcome::Review);
        assert!(!state.entered);
        assert!(state.report().contains("search needs review"));
        assert_cannot_retry_again(&contract, &mut state);
    }

    fn assert_cannot_retry_again(contract: &SearchContract, state: &mut SubmitState) {
        let third = SearchStep::Submit {
            method: SubmitMethod::Key("third-method".into()),
        };
        let outcome = contract.apply_step(state, &third, |_| {
            panic!("terminal state must not consult gate");
        });
        assert_eq!(
            outcome,
            StepOutcome::Rejected(SearchProblem::AlreadyFinished)
        );
    }

    #[test]
    fn suggestions_still_visible_is_not_success() {
        let contract = SearchContract::for_submit("amber lanterns");
        let mut state = SubmitState::with_baseline(initial_screen());
        assert!(contract.apply_step(&mut state, &focus_step(), |_| true).is_applied());
        assert!(contract.apply_step(&mut state, &type_step("amber lanterns"), |_| true).is_applied());
        assert!(contract.apply_step(&mut state, &key_submit(), |_| true).is_applied());

        let mut changed_but_open = results_screen();
        changed_but_open.suggestions_visible = true;
        assert_eq!(
            state.observe(changed_but_open),
            SearchOutcome::AwaitingAlternate
        );
        assert_eq!(state.failure, Some(SearchProblem::SuggestionsVisible));
        assert!(!state.entered);

        assert!(contract.apply_step(&mut state, &control_submit(), |_| true).is_applied());
        assert_eq!(state.observe(results_screen()), SearchOutcome::Complete);
        assert!(state.entered);
    }

    #[test]
    fn results_shown_completes_only_after_fresh_post_submit_evidence() {
        let contract = SearchContract::for_submit("amber lanterns");
        let mut state = SubmitState::new();
        let plan = vec![focus_step(), type_step("amber lanterns"), key_submit()];
        assert!(plan_has_verified_submit(&contract, &plan, |_| true));

        // A pre-submit observation is only a baseline, never completion.
        assert_eq!(state.observe(initial_screen()), SearchOutcome::Pending);
        assert!(contract.apply_step(&mut state, &focus_step(), |_| true).is_applied());
        assert!(contract.apply_step(&mut state, &type_step("amber lanterns"), |_| true).is_applied());
        assert_eq!(
            contract.apply_step(&mut state, &key_submit(), |_| true),
            StepOutcome::Applied
        );
        assert!(!state.entered);
        assert_eq!(state.outcome, SearchOutcome::AwaitingEvidence);
        assert_eq!(state.observe(results_screen()), SearchOutcome::Complete);
        assert!(state.entered);
        assert!(state.report().contains("complete"));
    }

    #[test]
    fn search_plan_rejects_unsafe_focus_and_checks_gate() {
        let contract = SearchContract::for_submit("amber lanterns");
        let sensitive = vec![
            SearchStep::Focus {
                field: FieldKind::PasswordPayment,
                target: "secret".into(),
            },
            type_step("amber lanterns"),
            key_submit(),
        ];
        let check = contract.validate_plan(&sensitive, |_| true);
        assert!(!check.valid);
        assert!(check
            .problems
            .iter()
            .any(|p| matches!(p, SearchProblem::UnsafeField(FieldKind::PasswordPayment))));

        let good = vec![focus_step(), type_step("amber lanterns"), key_submit()];
        let denied = contract.validate_plan(&good, |_| false);
        assert!(!denied.valid);
        assert!(denied.problems.contains(&SearchProblem::SubmitGateDenied));
        assert!(!plan_has_verified_submit(&contract, &good, |_| false));
        assert!(plan_has_verified_submit(&contract, &good, |_| true));
    }

    #[test]
    fn repeated_same_submit_is_not_an_alternate() {
        let contract = SearchContract::for_submit("amber lanterns");
        let mut state = SubmitState::with_baseline(initial_screen());
        assert!(contract.apply_step(&mut state, &focus_step(), |_| true).is_applied());
        assert!(contract.apply_step(&mut state, &type_step("amber lanterns"), |_| true).is_applied());
        assert!(contract.apply_step(&mut state, &key_submit(), |_| true).is_applied());
        assert_eq!(state.observe(initial_screen()), SearchOutcome::AwaitingAlternate);
        let repeated = contract.apply_step(&mut state, &key_submit(), |_| {
            panic!("repeated method must not reach gate");
        });
        assert_eq!(
            repeated,
            StepOutcome::Rejected(SearchProblem::AlternateRequired)
        );
        assert_eq!(state.outcome, SearchOutcome::Review);
        assert!(!state.entered);
    }

    // ---------- 5. focused-plan safety ----------

    #[test]
    fn instruction_only_typing_is_blocked_and_routed() {
        let plan = vec![PlannedAction::Type {
            text: "scroll down a little".into(),
        }];
        assert_eq!(
            evaluate_focused_plan(
                "scroll down a little",
                UtteranceIntent::Instruction,
                FieldKind::SearchAddress,
                &plan
            ),
            FocusedPlanDecision::BlockTypingRoute
        );
        let non_typing = vec![PlannedAction::Other];
        assert_eq!(
            evaluate_focused_plan(
                "scroll down a little",
                UtteranceIntent::Instruction,
                FieldKind::SearchAddress,
                &non_typing
            ),
            FocusedPlanDecision::Allow
        );
    }

    #[test]
    fn focused_plan_uses_provenance_even_in_doubt() {
        let typed = vec![PlannedAction::Type {
            text: "hello".into(),
        }];
        assert_eq!(
            evaluate_focused_plan(
                "type hello",
                UtteranceIntent::Content,
                FieldKind::PlainText,
                &typed
            ),
            FocusedPlanDecision::Allow
        );
        let leaked = vec![PlannedAction::Type {
            text: "hello scroll down a little".into(),
        }];
        assert_eq!(
            evaluate_focused_plan(
                "type hello",
                UtteranceIntent::Content,
                FieldKind::PlainText,
                &leaked
            ),
            FocusedPlanDecision::BlockTypingRoute
        );
        assert_eq!(
            evaluate_focused_plan(
                "type hello",
                UtteranceIntent::Review,
                FieldKind::PlainText,
                &typed
            ),
            FocusedPlanDecision::Allow
        );
        let unknown = vec![PlannedAction::Type {
            text: "hello".into(),
        }];
        assert_eq!(
            evaluate_focused_plan(
                "type hello",
                UtteranceIntent::Content,
                FieldKind::Unknown,
                &unknown
            ),
            FocusedPlanDecision::Allow
        );
    }
}
