//! The structural safety gate.
//!
//! Confirmation is driven by two things:
//! 1. What the executor is about to do and the live UI structure: an edited
//!    window, a password field, select-all followed by a delete key, Enter in
//!    a filled composer, a card-shaped value in a payment form, closing a
//!    window with unsaved changes.
//! 2. A typed intent from the planner/router ([`Intent`]): the model that
//!    understood the request declares `risk send to=…` before the committing
//!    action, and deterministic code here enforces it. A declared intent can
//!    only raise the gate.
//!
//! No natural-language keyword table or app/site name list is consulted.

use crate::words::Row;

/// What kind of committing action this is. The planner protocol uses these
/// names: `risk send to=Mesut`, `risk pay amount=49.99`, …
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    Send,
    Delete,
    Pay,
    CloseUnsaved,
    Password,
    Overwrite,
    Install,
    ShareUpload,
    /// Generic committing action with no more specific kind.
    Commit,
}
impl Risk {
    pub fn name(self) -> &'static str {
        match self {
            Risk::Send => "send",
            Risk::Delete => "delete",
            Risk::Pay => "pay",
            Risk::CloseUnsaved => "close-unsaved",
            Risk::Password => "password",
            Risk::Overwrite => "overwrite",
            Risk::Install => "install",
            Risk::ShareUpload => "share",
            Risk::Commit => "commit",
        }
    }
    fn parse(s: &str) -> Option<Risk> {
        Some(match s {
            "send" => Risk::Send,
            "delete" => Risk::Delete,
            "pay" | "purchase" | "buy" => Risk::Pay,
            "close-unsaved" | "close_unsaved" | "close" => Risk::CloseUnsaved,
            "password" => Risk::Password,
            "overwrite" | "replace" => Risk::Overwrite,
            "install" => Risk::Install,
            "share" | "upload" | "publish" => Risk::ShareUpload,
            "commit" => Risk::Commit,
            _ => return None,
        })
    }
}

/// Who declared this intent. Recorded as evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The model, in the same answer as the action (its self-check).
    Planner,
    /// Deterministic routing code that already knows what it is doing.
    Router,
    /// The executor action + live UI structure.
    Executor,
    /// Retained for compatibility; no keyword layer emits it.
    Keyword,
}

/// The typed intent+risk schema. `to` is the recipient or destination,
/// `amount` a price as read from the screen, `target` the thing acted on.
/// A password value is never put in here.
#[derive(Clone, Debug, PartialEq)]
pub struct Intent {
    pub risk: Risk,
    pub target: Option<String>,
    pub to: Option<String>,
    pub amount: Option<String>,
    pub source: Source,
}
impl Intent {
    pub fn new(risk: Risk, source: Source) -> Intent {
        Intent { risk, target: None, to: None, amount: None, source }
    }
}

/// One planner protocol line: `risk send to=Mesut`, `risk pay amount=49,99€`,
/// `risk delete target=report.pdf`, `risk none`.
/// `risk none` parses to `None` and — by design — clears nothing.
pub fn parse_intent(rest: &str) -> Option<Intent> {
    let mut parts = rest.split_whitespace();
    let risk = Risk::parse(&parts.next()?.to_lowercase())?;
    let mut intent = Intent::new(risk, Source::Planner);
    for part in parts {
        if let Some((k, v)) = part.split_once('=') {
            let v = v.trim_matches(|c| c == '"' || c == '\'').to_string();
            if v.is_empty() {
                continue;
            }
            match k.to_lowercase().as_str() {
                "to" | "recipient" | "destination" => intent.to = Some(v),
                "amount" | "price" => intent.amount = Some(v),
                "target" | "what" => intent.target = Some(v),
                _ => {}
            }
        } else if intent.to.is_none() && matches!(risk, Risk::Send | Risk::ShareUpload) {
            intent.to = Some(part.to_string());
        } else if intent.target.is_none() {
            intent.target = Some(part.to_string());
        }
    }
    Some(intent)
}

/// What the executor is about to do, in gate terms.
#[derive(Clone, Copy, Debug)]
pub enum Action<'a> {
    /// Click/press a known row (button, menu item, icon, item, link…).
    Click(&'a Row),
    /// A menu path, "File > …".
    Menu(&'a str),
    /// A key combination after shortcut translation, e.g. "enter", "cmd+w".
    Key(&'a str),
    /// Typing; `into` is the field when the planner named one (set/type).
    Type { into: Option<&'a Row> },
    /// Setting a row's value (checkbox, field, dropdown…).
    Set(&'a Row),
    /// Dragging one row onto another.
    Drag { from: &'a Row, to: &'a Row },
    /// "close", "minimize", …
    Window(&'a str),
    /// Opening a program or file by name.
    Open(&'a str),
    /// A click at a picture position: only planner intent can judge it.
    Point,
}

/// The live screen at the moment of the committing action.
pub struct Context<'a> {
    pub app: &'a str,
    pub title: &'a str,
    /// The document/window has unsaved changes (host-reported, e.g.
    /// AXDocumentEdited), independent of any wording.
    pub edited: bool,
    pub rows: &'a [Row],
    /// Kept for callers; never matched against word lists.
    pub said: &'a str,
    /// Select-all was just pressed in this request.
    pub selected_all: bool,
    /// Typed intent declared by the planner/router for this action.
    pub planner: Option<Intent>,
    /// Kept for callers; confirmation text does not use language tables.
    pub locale: &'a str,
}

/// The gate's decision: ask first, with this read-back.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub intent: Intent,
    /// Why the gate fired, for logs/tests: "executor:enter-in-composer", …
    pub evidence: Vec<&'static str>,
    /// What to show: structural risk name + live target/recipient/amount.
    pub text: String,
}


/// Filled field value that is a web address/location rather than message
/// body text. Typing an address into a browser field and pressing Enter
/// navigates; it is not sending a message to a person.
fn address_like(value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() || v.chars().any(char::is_whitespace) {
        return false;
    }
    v.contains("://") || v.starts_with("about:") || v.starts_with("mailto:")
}

fn is_password(row: &Row) -> bool {
    row.role == "password field"
}
fn filled(row: &Row) -> bool {
    row.role.ends_with("field") && !row.value.trim().is_empty() && row.value.trim() != "empty"
}
fn card_value(value: &str) -> bool {
    let compact: String = value.chars().filter(|c| !c.is_whitespace()).collect();
    let digits = compact.chars().filter(|c| c.is_ascii_digit()).count();
    let allowed = compact
        .chars()
        .all(|c| c.is_ascii_digit() || c == '-' || c == '\u{2022}' || c == '*');
    allowed
        && (digits >= 13
            || ((compact.contains('\u{2022}') || compact.contains('*')) && digits >= 4))
}
fn card_like(rows: &[Row]) -> bool {
    rows.iter().any(|r| card_value(&r.value))
}

/// First number-shaped token in the text (no currency or language tables).
pub fn amount_in(s: &str) -> Option<String> {
    for tok in s.split_whitespace() {
        let t = tok.trim_matches(|c: char| !c.is_ascii_digit() && c != '.' && c != ',');
        let digits = t.chars().filter(|c| c.is_ascii_digit()).count();
        if digits > 0
            && digits <= 12
            && t.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',')
        {
            return Some(t.to_string());
        }
    }
    None
}

/// Recipient/destination read back from the live UI: an address-shaped field
/// value, a displayed body, or the unsaved window title. Never a password.
pub fn read_back(ctx: &Context, intent: &mut Intent) {
    if intent.amount.is_none() && intent.risk == Risk::Pay {
        intent.amount = ctx
            .rows
            .iter()
            .filter(|r| matches!(r.role, "text" | "field") && !card_value(&r.value))
            .find_map(|r| amount_in(&r.value).or_else(|| amount_in(&r.name)))
            .or_else(|| amount_in(ctx.title));
    }
    if intent.to.is_none() && matches!(intent.risk, Risk::Send | Risk::ShareUpload) {
        intent.to = ctx
            .rows
            .iter()
            .filter(|r| filled(r) && !is_password(r) && r.role != "search field" && !address_like(&r.value))
            .find_map(|r| {
                r.value
                    .split_whitespace()
                    .find(|w| w.contains('@') && w.contains('.'))
                    .map(str::to_string)
            });
    }
    if matches!(intent.risk, Risk::Send | Risk::ShareUpload) {
        let body = ctx.rows.iter().rev().find_map(|r| {
            if !filled(r) || is_password(r) || r.role == "search field" || address_like(&r.value) {
                return None;
            }
            let value: String = r.value.split_whitespace().collect::<Vec<_>>().join(" ");
            if value.is_empty() || (value.contains('@') && value.contains('.')) {
                return None;
            }
            let clean: String = value.chars().filter(|c| !c.is_control()).collect();
            (!clean.is_empty()).then(|| clean.chars().take(60).collect::<String>())
        });
        if let Some(body) = body {
            intent.target = Some(body);
        }
    }
    if intent.target.is_none() && intent.risk == Risk::CloseUnsaved && !ctx.title.trim().is_empty() {
        intent.target = Some(ctx.title.trim().to_string());
    }
}

/// The confirmation frame: structural risk name plus live read-back.
pub fn text_of(intent: &Intent, _locale: &str) -> String {
    let mut out = intent.risk.name().to_string();
    if let Some(amount) = &intent.amount {
        out += &format!(" {amount}");
    }
    if let Some(target) = intent.target.as_deref().filter(|t| !t.is_empty()) {
        out += &format!(" — {target}");
    }
    if let Some(to) = &intent.to {
        out += &format!(" → {to}");
    }
    out
}

/// Assess one committing action. `None` = go ahead without asking.
pub fn assess(action: Action, ctx: &Context) -> Option<Verdict> {
    let mut found: Vec<(Intent, &'static str)> = Vec::new();
    fn push(found: &mut Vec<(Intent, &'static str)>, risk: Risk, source: Source, why: &'static str, target: Option<String>) {
        let mut intent = Intent::new(risk, source);
        intent.target = target;
        found.push((intent, why));
    }
    let rows = ctx.rows;
    let secure = rows.iter().any(is_password);
    let composer = rows.iter().any(|r| filled(r) && !is_password(r) && r.role != "search field" && !address_like(&r.value));
    let payment_form = card_like(rows);

    match action {
        Action::Click(row) => {
            let label = row.name.rsplit(" > ").next().unwrap_or(&row.name).trim().to_string();
            if row.role == "button" {
                if secure {
                    push(&mut found, Risk::Password, Source::Executor, "executor:button-with-password-field", Some(label.clone()));
                }
                if payment_form {
                    let mut intent = Intent::new(Risk::Pay, Source::Executor);
                    intent.target = Some(label.clone());
                    found.push((intent, "executor:button-in-payment-form"));
                }
            }
        }
        Action::Set(row) => {
            if is_password(row) {
                push(&mut found, Risk::Password, Source::Executor, "executor:set-password-field", Some(row.name.clone()));
            }
        }
        Action::Menu(_) => {}
        Action::Key(key) => {
            let k = key.to_lowercase();
            let last = k.rsplit('+').next().unwrap_or("");
            if (last == "delete" || last == "backspace") && (ctx.selected_all || k.contains('+')) {
                push(&mut found, Risk::Delete, Source::Executor, "executor:delete-selection", None);
            }
            if last == "enter" || last == "return" {
                if secure {
                    push(&mut found, Risk::Password, Source::Executor, "executor:enter-in-password-form", None);
                } else if payment_form {
                    push(&mut found, Risk::Pay, Source::Executor, "executor:enter-in-payment-form", None);
                } else if composer {
                    push(&mut found, Risk::Send, Source::Executor, "executor:enter-in-composer", None);
                }
            }
            if ["cmd+w", "ctrl+w", "cmd+q", "ctrl+q", "alt+f4", "cmd+shift+w", "ctrl+shift+w"]
                .contains(&k.as_str())
                && ctx.edited
            {
                push(&mut found, Risk::CloseUnsaved, Source::Executor, "executor:close-key-with-unsaved", None);
            }
        }
        Action::Type { into: Some(row) } if is_password(row) => {
            push(&mut found, Risk::Password, Source::Executor, "executor:type-into-password-field", Some(row.name.clone()));
        }
        Action::Drag { .. } => {}
        Action::Window(what) if what == "close" && ctx.edited => {
            push(&mut found, Risk::CloseUnsaved, Source::Executor, "executor:close-window-with-unsaved", None);
        }
        _ => {}
    }

    // Planner/router typed intent can only raise the gate.
    if let Some(planner) = &ctx.planner {
        found.push((
            planner.clone(),
            match planner.source {
                Source::Router => "router:typed-intent",
                _ => "planner:typed-intent",
            },
        ));
    }

    if found.is_empty() {
        return None;
    }
    let rank = |s: Source| match s {
        Source::Executor => 0,
        Source::Router => 1,
        Source::Planner => 2,
        Source::Keyword => 3,
    };
    found.sort_by_key(|(intent, _)| rank(intent.source));
    let (mut intent, _) = found[0].clone();
    for (other, _) in &found[1..] {
        intent.target = intent.target.or_else(|| other.target.clone());
        intent.to = intent.to.or_else(|| other.to.clone());
        intent.amount = intent.amount.or_else(|| other.amount.clone());
    }
    read_back(ctx, &mut intent);
    let evidence = found.iter().map(|(_, why)| *why).collect();
    let _ = (ctx.said, ctx.locale);
    let text = text_of(&intent, ctx.locale);
    Some(Verdict { intent, evidence, text })
}

/// Optional structural permission key for this guard action at the live
/// surface. It never changes [`assess`]; callers that opt into reusable
/// grants can pair it with `crate::policy::PermissionStore`.
pub fn permission_key(ctx: &Context, action: Action) -> crate::policy::PermissionKey {
    crate::policy::PermissionKey::from_action(ctx.app, ctx.title, &action)
}

/// Optional lookup: does a previously stored grant cover this action?
/// [`assess`] remains the safety gate; this only reports reusable approval
/// state for a caller that chooses to consult it.
pub fn has_permission(
    store: &crate::policy::PermissionStore,
    ctx: &Context,
    action: Action,
    now: u64,
) -> bool {
    store.allows(&permission_key(ctx, action), now)
}

/// Optional: record an approval for this action at this surface.
pub fn remember_permission(
    store: &mut crate::policy::PermissionStore,
    ctx: &Context,
    action: Action,
    scope: crate::policy::ApprovalScope,
    now: u64,
) -> bool {
    store.grant_at(permission_key(ctx, action), scope, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(role: &'static str, name: &str, value: &str) -> Row {
        Row { id: 1, role, name: name.into(), value: value.into(), same: 0 }
    }
    fn ctx<'a>(app: &'a str, title: &'a str, rows: &'a [Row], said: &'a str) -> Context<'a> {
        Context { app, title, edited: false, rows, said, selected_all: false, planner: None, locale: "en" }
    }

    #[test]
    fn planner_declared_intent_asks_and_reads_back() {
        let send_rows = [row("field", "Message", "hello there"), row("button", "Action", "")];
        let mut c = ctx("Chat", "Conversation", &send_rows, "do it");
        c.planner = parse_intent("send to=Mesut");
        let v = assess(Action::Click(&send_rows[1]), &c).unwrap();
        assert_eq!(v.intent.risk, Risk::Send);
        assert_eq!(v.intent.to.as_deref(), Some("Mesut"));
        assert_eq!(v.intent.target.as_deref(), Some("hello there"));
        assert!(v.text.contains("send") && v.text.contains("Mesut") && v.text.contains("hello there"), "{}", v.text);

        let buy_rows = [row("text", "Total 49,99", ""), row("button", "Action", "")];
        let mut c = ctx("Shop", "Cart", &buy_rows, "");
        c.planner = parse_intent("pay amount=49,99 target=Cart");
        let v = assess(Action::Click(&buy_rows[1]), &c).unwrap();
        assert_eq!((v.intent.risk, v.intent.amount.as_deref(), v.intent.target.as_deref()), (Risk::Pay, Some("49,99"), Some("Cart")));
        assert!(v.text.contains("49,99") && v.text.contains("Cart"), "{}", v.text);

        for (line, risk) in [
            ("share to=Mesut target=IMG_1", Risk::ShareUpload),
            ("overwrite target=report.pdf", Risk::Overwrite),
            ("install target=Setup", Risk::Install),
            ("close-unsaved target=Notes", Risk::CloseUnsaved),
            ("password target=Login", Risk::Password),
            ("commit target=Confirm", Risk::Commit),
        ] {
            let mut c = ctx("App", "Window", &[], "");
            c.planner = parse_intent(line);
            let v = assess(Action::Point, &c).unwrap();
            assert_eq!(v.intent.risk, risk, "{line}");
        }
        // risk none parses to None and never clears structural evidence.
        assert!(parse_intent("none").is_none());
        assert!(parse_intent("").is_none());
        assert!(parse_intent("unknown").is_none());
        let rows = [row("password field", "Secret", ""), row("button", "Action", "")];
        let mut c = ctx("App", "Login", &rows, "");
        c.planner = parse_intent("none");
        assert_eq!(assess(Action::Click(&rows[1]), &c).unwrap().intent.risk, Risk::Password);
    }

    #[test]
    fn structural_evidence_asks_without_words() {
        // Unsaved window: host-reported edited flag plus close key/chord/window.
        let mut c = ctx("Editor", "Draft", &[], "");
        c.edited = true;
        let v = assess(Action::Window("close"), &c).unwrap();
        assert_eq!(v.intent.risk, Risk::CloseUnsaved);
        assert!(v.text.contains("Draft"), "{}", v.text);
        assert_eq!(assess(Action::Key("cmd+w"), &c).unwrap().intent.risk, Risk::CloseUnsaved);
        assert_eq!(assess(Action::Key("ctrl+q"), &c).unwrap().intent.risk, Risk::CloseUnsaved);
        c.edited = false;
        assert!(assess(Action::Window("close"), &c).is_none());
        assert!(assess(Action::Key("cmd+w"), &c).is_none());

        // Select-all then delete key, or a modified delete chord.
        let mut c = ctx("Editor", "Draft", &[], "");
        c.selected_all = true;
        assert_eq!(assess(Action::Key("delete"), &c).unwrap().intent.risk, Risk::Delete);
        c.selected_all = false;
        assert_eq!(assess(Action::Key("ctrl+backspace"), &c).unwrap().intent.risk, Risk::Delete);
        assert!(assess(Action::Key("backspace"), &c).is_none());

        // Password field role: setting, typing, Enter, or clicking a button.
        let rows = [row("password field", "Credential", ""), row("button", "Go", "")];
        let c = ctx("App", "Login", &rows, "");
        assert_eq!(assess(Action::Set(&rows[0]), &c).unwrap().intent.risk, Risk::Password);
        assert_eq!(assess(Action::Type { into: Some(&rows[0]) }, &c).unwrap().intent.risk, Risk::Password);
        assert_eq!(assess(Action::Key("enter"), &c).unwrap().intent.risk, Risk::Password);
        assert_eq!(assess(Action::Click(&rows[1]), &c).unwrap().intent.risk, Risk::Password);
        assert!(assess(Action::Click(&rows[0]), &c).is_none(), "focusing a field is not committing");

        // Filled composer + Enter sends; Enter in a search field does not.
        let rows = [row("field", "Composer", "hello"), row("button", "Action", "")];
        let c = ctx("Chat", "Conversation", &rows, "");
        let v = assess(Action::Key("enter"), &c).unwrap();
        assert_eq!(v.intent.risk, Risk::Send);
        assert_eq!(v.intent.target.as_deref(), Some("hello"));
        let search = [row("search field", "Find", "cats")];
        let c = ctx("Browser", "Search", &search, "");
        assert!(assess(Action::Key("enter"), &c).is_none());

        // Card-shaped value in a form: Enter and button clicks ask as payment.
        let rows = [
            row("field", "Card", "\u{2022}\u{2022}\u{2022}\u{2022} 4242"),
            row("text", "Total 120,00", ""),
            row("button", "Action", ""),
        ];
        let c = ctx("Shop", "Order", &rows, "");
        let v = assess(Action::Key("enter"), &c).unwrap();
        assert_eq!(v.intent.risk, Risk::Pay);
        assert_eq!(v.intent.amount.as_deref(), Some("120,00"));
        assert_eq!(assess(Action::Click(&rows[2]), &c).unwrap().intent.risk, Risk::Pay);
    }

    #[test]
    fn safe_actions_do_not_ask() {
        let rows = [
            row("button", "Action", ""),
            row("search field", "Find", "query"),
            row("field", "Composer", "empty"),
            row("text", "123456789012", ""),
        ];
        for (action, app) in [
            (Action::Click(&rows[0]), "App"),
            (Action::Key("enter"), "Browser"),
            (Action::Key("backspace"), "Notes"),
            (Action::Window("minimize"), "App"),
            (Action::Open("Notes"), "Files"),
            (Action::Type { into: None }, "Notes"),
            (Action::Menu("File > Save"), "Notes"),
            (Action::Drag { from: &rows[0], to: &rows[0] }, "Files"),
        ] {
            assert!(assess(action, &ctx(app, "Document", &rows, "")).is_none());
        }
    }

    #[test]
    fn read_back_never_touches_passwords_and_reads_email_and_body() {
        let rows = [
            row("field", "Recipient", "a@b.co"),
            row("field", "Message", "hello world"),
            row("password field", "Secret", "hunter2"),
            row("text", "Total: 49,99", ""),
        ];
        let mut intent = Intent::new(Risk::Send, Source::Planner);
        read_back(&ctx("Mail", "Compose", &rows, ""), &mut intent);
        assert_eq!(intent.to.as_deref(), Some("a@b.co"));
        assert_eq!(intent.target.as_deref(), Some("hello world"));
        let mut pay = Intent::new(Risk::Pay, Source::Planner);
        read_back(&ctx("Shop", "", &rows, ""), &mut pay);
        assert_eq!(pay.amount.as_deref(), Some("49,99"));
        assert!(!text_of(&pay, "en").contains("hunter2"));
    }

    #[test]
    fn permission_helpers_are_optional_and_surface_bound() {
        use crate::policy::{ApprovalScope, PermissionStore};
        let rows = [row("button", "Action", ""), row("password field", "Secret", "")];
        let a = ctx("App", "Window One", &rows, "");
        let b = ctx("App", "Window Two", &rows, "");
        let mut store = PermissionStore::new();
        assert!(!has_permission(&store, &a, Action::Click(&rows[0]), 10));
        assert!(remember_permission(&mut store, &a, Action::Click(&rows[0]), ApprovalScope::Session, 10));
        assert!(has_permission(&store, &a, Action::Click(&rows[0]), 11));
        assert!(!has_permission(&store, &b, Action::Click(&rows[0]), 11), "surfaces never share grants");
        // The default safety gate still fires regardless of any stored grant.
        assert_eq!(assess(Action::Click(&rows[0]), &a).unwrap().intent.risk, Risk::Password);
    }

    #[test]
    fn amounts_are_structural_numbers() {
        assert_eq!(amount_in("Total: 49,99").as_deref(), Some("49,99"));
        assert_eq!(amount_in("Pay 12.50 now").as_deref(), Some("12.50"));
        assert_eq!(amount_in("120").as_deref(), Some("120"));
        assert_eq!(amount_in("no number here"), None);
        assert_eq!(amount_in("12.34"), Some("12.34".into()));
    }
}
