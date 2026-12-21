//! Prompts, the list of what is on the screen, and the model's answers.
//! The prompts and the list must stay the same as in training (train/omni_train.py, train/omni_data.py).
use crate::guard::Intent;
use crate::net::Hint;
use std::collections::HashMap;

pub const HEAD: &str = "<|im_start|>system\nYou control the computer. Answer only with actions.<|im_end|>\n<|im_start|>user\n";
pub const SAID: &str = "The person said:";
pub const ANSWER: &str = "<|im_end|>\n<|im_start|>assistant\n<think></think>";
pub const WRITER: &str = "You write text that is typed straight into the app the person has open. Reply with only that text, with no introduction, no explanation and no markdown. Use exactly what the person gave you and keep it short. Lists have one item per line. Emails start with the greeting and end with a short closing. Never invent names, times or facts; leave them out.";
/// Natural conversation: no hardcoded command mapping, just the model's answer.
pub const REPLIER: &str = "You are Swooplet, a warm and capable computer assistant running on the person's own computer. You can hear the person when they speak (their speech is transcribed for you) and you can see their screen and any image they paste. Reply naturally and briefly to whatever they say, in their language. Answer their question or request as well as you can from your own knowledge, and from what is on the screen or in the image. Do not output action syntax, command names, JSON or markdown unless they ask for formatting. Never say you cannot hear the person, because their speech reaches you as text. Never say you are a list of programmed phrases; just give the pure answer.";
pub fn reply_prompt(what: &str) -> String {
    format!("<|im_start|>system\n{REPLIER}<|im_end|>\n<|im_start|>user\n{}{ANSWER}", safe(what))
}
/// Picture sizes in blocks of 32x32, as in training: the whole screen, then a close-up.
pub const LOOK: u32 = 600;
pub const CLOSE: u32 = 200;
pub const CLOSE_GROW: f64 = 1.6;
pub const CLOSE_PART: f64 = 0.3;

pub fn safe(s: &str) -> String {
    s.replace('<', "(").replace('|', "/")
}
pub fn list_prompt(list: &str) -> String {
    format!("{HEAD}On screen:\n{}\n\n{SAID}", list.replace('<', "("))
}
pub fn picture_prompt(mark: &str) -> String {
    format!("{HEAD}{mark}\n{SAID}")
}
/// `what`: the words of the person, or the mark that stands for their voice.
pub fn write_prompt(what: &str) -> String {
    format!("<|im_start|>system\n{WRITER}<|im_end|>\n<|im_start|>user\n{what}{ANSWER}")
}
pub fn tell_prompt(mark: &str, what: &str) -> String {
    format!("<|im_start|>user\n{mark}\n{what}{ANSWER}")
}

/// A question that is answered from search results.
pub fn found_prompt(found: &str, what: &str) -> String {
    format!("<|im_start|>user\nSearch results:\n\n{found}\n\nAnswer this question from the search results, in one or two short sentences. Say so if they do not tell.\n{what}{ANSWER}")
}

/// The picture size used in training: sides are multiples of 32 and at most `most` blocks.
pub fn fit(w: f64, h: f64, most: u32, grow: f64) -> (u32, u32) {
    let s = grow.min((most as f64 * 1024.0 / (w * h)).sqrt());
    let side = |x: f64| ((x * s / 32.0).round_ties_even() as u32).max(2);
    let (mut a, mut b) = (side(w), side(h));
    while a * b > most {
        if a as f64 / b as f64 > w / h { a -= 1 } else { b -= 1 }
    }
    while a * b < 64 {
        a += 1;
        b += 1;
    }
    (a * 32, b * 32)
}

// ---------- the list of what is on the screen ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: u64,
    /// button, field, password field, checkbox, search field, link, tab, menu item, item, text, icon, slider or dropdown
    pub role: &'static str,
    pub name: String,
    pub value: String,
}
#[derive(Clone, Debug, Default)]
pub struct Screen {
    pub app: String,
    /// the front window title, for finding a tab by name
    pub title: String,
    /// unsaved changes in the front window, as the host reports them
    /// (AXDocumentEdited on the Mac); wording is never consulted for this
    pub edited: bool,
    /// a sheet or a modal dialog is in front, as the host reports it; never
    /// guessed from wording
    pub dialog: bool,
    pub items: Vec<Item>,
    /// "File > New Window", and then what is in submenus: "View > Show > Ruler"
    pub menus: Vec<String>,
    /// the programs shown to the model (open ones first)
    pub apps: Vec<String>,
    /// every installed program, for "open ..." without the model
    pub all_apps: Vec<String>,
    /// rich installed-app registry entries supplied by the host
    pub app_entries: Vec<crate::apps::AppEntry>,
    /// "sheet Budget | selected F2 | data A1:D12 | ..." in spreadsheets
    pub sheet: Option<String>,
    pub size: (f64, f64),
    pub scale: f64,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub id: u64,
    pub role: &'static str,
    pub name: String,
    pub value: String,
    /// how many other things have the same name
    pub same: u32,
}
#[derive(Clone, Debug, Default)]
pub struct List {
    pub text: String,
    /// rows[0] is row 001
    pub rows: Vec<Row>,
}

const MOST_MENUS: usize = 16;
const MOST_THINGS: usize = 90;
const MOST_APPS: usize = 24;

pub fn tidy(s: &str) -> String {
    let s = s.replace('\u{2026}', "...");
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > 40 { s.chars().take(40).collect::<String>().trim().to_string() } else { s }
}

/// What a menu entry is called in the list, and when it is pressed. Each part
/// of a submenu is shortened by itself, or the end, which says what it does, is lost.
pub fn menu_name(path: &str) -> String {
    if path.matches(" > ").count() < 2 { tidy(path) } else { path.split(" > ").map(tidy).collect::<Vec<_>>().join(" > ") }
}

/// One row for an installed-app entry; the stable app id travels in
/// [`Row::value`] because app rows have no separate app_id field.
pub fn app_row_from_entry(entry: &crate::apps::AppEntry) -> Option<Row> {
    let name = tidy(entry.display_name());
    if name.is_empty() {
        return None;
    }
    let id = entry.stable_id().trim();
    Some(Row { id: 0, role: "app", name, value: id.to_string(), same: 0 })
}

/// One row for a ranked app candidate; the stable id travels in [`Row::value`].
pub fn app_row_from_candidate(candidate: &crate::apps::AppCandidate) -> Option<Row> {
    let name = tidy(&candidate.display_name);
    if name.is_empty() {
        return None;
    }
    Some(Row {
        id: 0,
        role: "app",
        name,
        value: candidate.stable_id().trim().to_string(),
        same: 0,
    })
}

/// App rows from registry entries, preserving order and stable ids.
pub fn app_rows_from_entries(entries: &[crate::apps::AppEntry], limit: usize) -> Vec<Row> {
    entries.iter().take(limit).filter_map(app_row_from_entry).collect()
}

/// App rows from ranked candidates, preserving rank order and stable ids.
pub fn app_rows_from_candidates(candidates: &[crate::apps::AppCandidate], limit: usize) -> Vec<Row> {
    candidates.iter().take(limit).filter_map(app_row_from_candidate).collect()
}

/// App rows from registry entries or ranked candidates when supplied, else
/// the legacy plain app-name list (with empty value as before).
pub fn app_rows(
    apps: &[String],
    entries: &[crate::apps::AppEntry],
    candidates: &[crate::apps::AppCandidate],
    limit: usize,
) -> Vec<Row> {
    if !entries.is_empty() {
        app_rows_from_entries(entries, limit)
    } else if !candidates.is_empty() {
        app_rows_from_candidates(candidates, limit)
    } else {
        apps.iter()
            .take(limit)
            .filter_map(|a| {
                let name = tidy(a);
                (!name.is_empty()).then(|| Row { id: 0, role: "app", name, value: String::new(), same: 0 })
            })
            .collect()
    }
}

pub fn make_list(screen: &Screen) -> List {
    make_list_for(screen, "")
}
/// Is this menu named in what was said? "Select all, then copy" names
/// "Edit > Select All" and "Edit > Copy": its own words decide, no list.
fn named(said: &[String], menu: &str) -> bool {
    let name = words_of(menu.rsplit(" > ").next().unwrap_or(menu));
    name.iter().map(|w| w.chars().count()).sum::<usize>() > 2 && name.iter().all(|w| said.contains(w))
}
pub(crate) fn words_of(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}
/// The list of what is on the screen, in the screen's own order. There is
/// room for some of the menus only; the ones that are named in `said` are
/// always among them, or the model could not choose them.
pub fn make_list_for(screen: &Screen, said: &str) -> List {
    let mut rows: Vec<Row> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut add = |id: u64, role: &'static str, name: &str, value: &str| -> bool {
        let name = if role == "menu" { menu_name(name) } else { tidy(name) };
        if name.is_empty() {
            return false;
        }
        let key = if role == "app" && !value.trim().is_empty() {
            format!("app id {} {}", name.to_lowercase(), value)
        } else {
            format!("{role} {}", name.to_lowercase())
        };
        if let Some(&i) = seen.get(&key) {
            rows[i].same += 1;
            return false;
        }
        seen.insert(key, rows.len());
        rows.push(Row { id, role, name, value: value.to_string(), same: 0 });
        true
    };
    let said = words_of(said);
    let (mut menus, others): (Vec<usize>, Vec<usize>) = (0..screen.menus.len()).partition(|&i| named(&said, &screen.menus[i]));
    menus.extend(others);
    menus.truncate(MOST_MENUS);
    menus.sort_unstable();
    for i in menus {
        add(0, "menu", &screen.menus[i], "");
    }
    let mut n = 0;
    for x in &screen.items {
        if n < MOST_THINGS && add(x.id, x.role, &x.name, &x.value) {
            n += 1;
        }
    }
    if screen.app_entries.is_empty() {
        for a in screen.apps.iter().take(MOST_APPS) {
            add(0, "app", a, "");
        }
    } else {
        for row in app_rows_from_entries(&screen.app_entries, MOST_APPS) {
            add(0, "app", &row.name, &row.value);
        }
    }
    let mut text = screen.sheet.as_ref().map(|s| format!("{s}\n")).unwrap_or_default();
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            text.push('\n');
        }
        text += &format!("{:03} {} {}", i + 1, r.role, r.name);
        let v = tidy(&r.value);
        if !v.is_empty() && ["slider", "checkbox", "dropdown", "field"].contains(&r.role) {
            text.push(' ');
            text += &v;
        }
    }
    List { text, rows }
}

// ---------- the model's answer ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum How {
    Click,
    Double,
    Right,
    Show,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum To {
    Row(usize),
    /// parts of the picture, 0 to 1
    Point(f64, f64),
}
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Click(How, To),
    Drag(To, To),
    /// up, down, left, right, top or bottom; how far
    Scroll(String, u32),
    Type(String),
    Key(String, u32),
    Set(usize, String),
    Cell(String),
    Window(String),
    /// the planner's typed risk intent for the next committing action;
    /// None is its self-check saying "safe", which never lowers the gate
    Risk(Option<Intent>),
    Next(String),
    Write,
    Tell,
    Look,
    Wait,
    /// save a screenshot of the screen to the computer
    Screenshot,
    /// attach the file at this path in the current app
    Attach(String),
    Unknown(String),
}

fn three(s: &str) -> Option<usize> {
    if s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()) { s.parse().ok() } else { None }
}
fn point(a: usize, b: usize) -> To {
    To::Point((a as f64 + 0.5) / 1000.0, (b as f64 + 0.5) / 1000.0)
}
fn is_cell(s: &str) -> bool {
    let one = |p: &str| {
        let letters = p.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
        !p.is_empty() && letters <= 3 && p.len() - letters <= 7 && p.bytes().skip(letters).all(|b| b.is_ascii_digit())
    };
    let mut parts = s.split(':');
    matches!((parts.next(), parts.next(), parts.next()), (Some(a), b, None) if one(a) && b.is_none_or(one))
}

/// First word is a pointer action protocol verb (used to reject malformed
/// native action leftovers in free-text fields, never for routing).
pub fn is_pointer_action_verb(word: &str) -> bool {
    matches!(word.to_ascii_lowercase().as_str(), "click" | "double" | "right" | "show" | "drag")
}
pub fn parse_line(line: &str) -> Step {
    let l = line.trim();
    let (verb, rest) = l.split_once(' ').unwrap_or((l, ""));
    let parts: Vec<&str> = rest.split(' ').filter(|p| !p.is_empty()).collect();
    let numbers: Option<Vec<usize>> = parts.iter().map(|p| three(p)).collect();
    let unknown = || Step::Unknown(l.to_string());
    let how = match verb {
        "click" => Some(How::Click),
        "double" => Some(How::Double),
        "right" => Some(How::Right),
        "show" => Some(How::Show),
        _ => None,
    };
    if let Some(how) = how {
        return match numbers.as_deref() {
            Some([r]) => Step::Click(how, To::Row(*r)),
            Some([x, y]) => Step::Click(how, point(*x, *y)),
            _ => unknown(),
        };
    }
    match verb {
        "drag" => match numbers.as_deref() {
            Some([a, b]) => Step::Drag(To::Row(*a), To::Row(*b)),
            Some([a, b, c, d]) => Step::Drag(point(*a, *b), point(*c, *d)),
            _ => unknown(),
        },
        "scroll" => match parts.as_slice() {
            [way @ ("top" | "bottom")] => Step::Scroll(way.to_string(), 0),
            [way @ ("up" | "down" | "left" | "right")] => Step::Scroll(way.to_string(), 5),
            [way @ ("up" | "down" | "left" | "right"), n] => n.parse::<u32>().map(|n| Step::Scroll(way.to_string(), n.min(60))).unwrap_or_else(|_| unknown()),
            _ => unknown(),
        },
        "type" if !rest.is_empty() => Step::Type(rest.to_string()),
        "key" => match parts.as_slice() {
            [k] => Step::Key(k.to_lowercase(), 1),
            [k, n] => n.parse::<u32>().map(|n| Step::Key(k.to_lowercase(), n.clamp(1, 50))).unwrap_or_else(|_| unknown()),
            _ => unknown(),
        },
        "set" => match rest.split_once(' ') {
            Some((r, v)) if three(r).is_some() && !v.trim().is_empty() => Step::Set(three(r).unwrap(), v.trim().to_string()),
            _ => unknown(),
        },
        "cell" if is_cell(rest) => Step::Cell(rest.to_uppercase()),
        "window" if ["left", "right", "full", "screen", "unscreen", "minimize", "close", "next"].contains(&rest) => Step::Window(rest.to_string()),
        "risk" => Step::Risk(crate::guard::parse_intent(rest)),
        "next" if !rest.is_empty() => Step::Next(rest.to_string()),
        "write" if rest.is_empty() => Step::Write,
        "tell" if rest.is_empty() => Step::Tell,
        "look" if rest.is_empty() => Step::Look,
        "wait" if rest.is_empty() => Step::Wait,
        "screenshot" if rest.is_empty() => Step::Screenshot,
        "attach" | "upload" if !rest.is_empty() => Step::Attach(rest.trim().to_string()),
        _ => unknown(),
    }
}
pub fn parse(answer: &str) -> Vec<Step> {
    answer.lines().filter(|l| !l.trim().is_empty()).take(24).map(parse_line).collect()
}

// ---------- keys: the names the model uses -> what each system presses ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Platform {
    Mac,
    Windows,
    Linux,
}

pub fn shortcut(key: &str, platform: Platform) -> String {
    let mac = platform == Platform::Mac;
    let named = match key {
        "copy" => ("cmd+c", "ctrl+c"),
        "paste" => ("cmd+v", "ctrl+v"),
        "cut" => ("cmd+x", "ctrl+x"),
        "undo" => ("cmd+z", "ctrl+z"),
        "redo" => ("cmd+shift+z", "ctrl+y"),
        "save" => ("cmd+s", "ctrl+s"),
        "selectall" => ("cmd+a", "ctrl+a"),
        "find" => ("cmd+f", "ctrl+f"),
        "newtab" => ("cmd+t", "ctrl+t"),
        "address" => ("cmd+l", "ctrl+l"),
        "closetab" => ("cmd+w", "ctrl+w"),
        "closetabs" | "closealltabs" => ("cmd+shift+w", "ctrl+shift+w"),
        "tab1" => ("cmd+1", "ctrl+1"),
        "tab2" => ("cmd+2", "ctrl+2"),
        "tab3" => ("cmd+3", "ctrl+3"),
        "tab4" => ("cmd+4", "ctrl+4"),
        "tab5" => ("cmd+5", "ctrl+5"),
        "tab6" => ("cmd+6", "ctrl+6"),
        "tab7" => ("cmd+7", "ctrl+7"),
        "tab8" => ("cmd+8", "ctrl+8"),
        "tab9" => ("cmd+9", "ctrl+9"),
        "nexttab" => ("ctrl+tab", "ctrl+tab"),
        "prevtab" => ("ctrl+shift+tab", "ctrl+shift+tab"),
        "reopentab" => ("cmd+shift+t", "ctrl+shift+t"),
        "back" => ("cmd+[", "alt+left"),
        "forward" => ("cmd+]", "alt+right"),
        "reload" => ("cmd+r", "ctrl+r"),
        "zoomin" => ("cmd+=", "ctrl+="),
        "zoomout" => ("cmd+-", "ctrl+-"),
        "zoomreset" => ("cmd+0", "ctrl+0"),
        "fullscreen" => ("ctrl+cmd+f", "f11"),
        "bold" => ("cmd+b", "ctrl+b"),
        "italic" => ("cmd+i", "ctrl+i"),
        "filldown" => ("cmd+d", "ctrl+d"),
        "fillright" => ("cmd+r", "ctrl+r"),
        "deleterow" | "deletecolumn" => ("cmd+-", "ctrl+-"),
        "insertrow" | "insertcolumn" => ("cmd+shift+=", "ctrl+shift+="),
        "currency" => ("ctrl+shift+4", "ctrl+shift+4"),
        "percent" => ("ctrl+shift+5", "ctrl+shift+5"),
        "center" => ("cmd+e", "ctrl+e"),
        "desktop" => ("cmd+f3", "win+d"),
        other => (other, other),
    };
    let k = if mac { named.0 } else { named.1 };
    let one = |p: &str| -> String {
        match p {
            "control" => "ctrl",
            "command" => "cmd",
            "option" => "alt",
            "windows" | "super" => "win",
            "return" => "enter",
            "esc" => "escape",
            p => p,
        }
        .to_string()
    };
    k.split('+').map(one).map(|p| if mac && p == "win" { "cmd".into() } else if !mac && p == "cmd" { "ctrl".into() } else { p }).collect::<Vec<_>>().join("+")
}
/// The generic go-to-cell shortcut fallback used only when the host's
/// accessibility tree does not expose the name box directly.
pub fn cell_keys(_app: &str, _platform: Platform) -> &'static str {
    "ctrl+g"
}
/// Settling time after the generic go-to-cell fallback keys, in milliseconds.
pub fn cell_wait(_app: &str) -> u64 {
    300
}
// ---------- is it really there? ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sure {
    Yes,
    /// Show the place and ask first.
    Maybe,
    /// It is most likely not on the screen at all.
    No,
}
/// The hints from the whole picture and from the close-up, and how far apart the two answers are (in parts of the screen).
/// Measured with train/sure_test.py on 100 screenshots. Of 73 right clicks, 70 go through and 3 are asked about.
/// Of 100 things that were not there, 74 end in "I can't find that", 20 are asked about and 6 are clicked. The limits come from these same pictures.
pub fn sure_of(first: Option<Hint>, close: Option<Hint>, apart: f64) -> Sure {
    let (Some(a), Some(b)) = (first, close) else { return Sure::Yes }; // a provider does not say how sure it is
    match 0.5 * a.numbers - a.other.max(1e-5).log10() - b.other.max(1e-5).log10() - 15.0 * apart.min(0.2) {
        s if s >= 1.8 => Sure::Yes,
        s if s >= 0.3 => Sure::Maybe,
        _ => Sure::No,
    }
}

// ---------- writing: leaves out blanks such as [Your Name] ----------

/// Text comes in small pieces. A blank like "[Your Name]" is dropped; "[ ]" and "[x]" stay.
#[derive(Default)]
pub struct Blanks {
    held: String,
    begun: bool,
}
impl Blanks {
    pub fn piece(&mut self, t: &str) -> String {
        let mut out = String::new();
        for c in t.chars() {
            if !self.begun && c.is_whitespace() {
                continue;
            }
            self.begun = true;
            if self.held.is_empty() {
                if c == '[' { self.held.push(c) } else { out.push(c) }
                continue;
            }
            self.held.push(c);
            if c == ']' {
                let held = std::mem::take(&mut self.held);
                let inside = &held[1..held.len() - 1];
                if !(inside.chars().filter(|c| c.is_alphabetic()).count() > 2 && inside.chars().all(|c| c.is_alphanumeric() || " '/-_".contains(c))) {
                    out += &held;
                }
            } else if c == '\n' || self.held.chars().count() > 40 {
                out += &std::mem::take(&mut self.held);
            }
        }
        out
    }
    pub fn rest(&mut self) -> String {
        std::mem::take(&mut self.held)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u64, role: &'static str, name: &str, value: &str) -> Item {
        Item { id, role, name: name.into(), value: value.into() }
    }
    fn screen() -> Screen {
        Screen {
            app: "Notes".into(),
            items: vec![item(1, "button", "New Note", ""), item(2, "slider", "Volume", "49"), item(3, "checkbox", "Subtitles", "off"), item(4, "link", "More", ""), item(5, "link", "More", ""), item(6, "button", "  ", ""), item(7, "text", "Hello", "unused")],
            menus: vec!["File > New Note".into(), "Format > Bold".into()],
            apps: vec!["Notes".into(), "Spotify".into()],
            all_apps: vec!["Notes".into(), "Spotify".into(), "Calendar".into()],
            size: (1440.0, 900.0),
            scale: 2.0,
            ..Default::default()
        }
    }

    #[test]
    fn list_is_written_as_in_training() {
        let l = make_list(&screen());
        assert_eq!(l.text, "001 menu File > New Note\n002 menu Format > Bold\n003 button New Note\n004 slider Volume 49\n005 checkbox Subtitles off\n006 link More\n007 text Hello\n008 app Notes\n009 app Spotify");
        assert_eq!(l.rows[5].same, 1);
        let s = Screen { sheet: Some("sheet Budget | selected F2".into()), ..screen() };
        assert!(make_list(&s).text.starts_with("sheet Budget | selected F2\n001 menu"));
        assert!(list_prompt("001 button <b>").ends_with("On screen:\n001 button (b>\n\nThe person said:"));
        assert_eq!(tidy("  Save\u{2026}  now "), "Save... now");
    }
    #[test]
    fn answers() {
        use Step::*;
        let a = parse("click 003\nclick 250 999\nshow 012\ndrag 001 002\ndrag 100 100 200 200\nscroll down\nscroll up 99\nscroll top\ntype Hello there\nkey ctrl+C\nkey down 5\nset 005 on\ncell b5\ncell 1:1\nwindow left\nnext open the file\nwrite\nwait\nclick 12\ncell hello5x\ndance");
        assert_eq!(a[0], Click(How::Click, To::Row(3)));
        assert_eq!(a[1], Click(How::Click, To::Point(0.2505, 0.9995)));
        assert_eq!(a[2], Click(How::Show, To::Row(12)));
        assert_eq!(a[3], Drag(To::Row(1), To::Row(2)));
        assert!(matches!(a[4], Drag(To::Point(..), To::Point(..))));
        assert_eq!(a[5..8], [Scroll("down".into(), 5), Scroll("up".into(), 60), Scroll("top".into(), 0)]);
        assert_eq!(a[8], Type("Hello there".into()));
        assert_eq!(a[9..11], [Key("ctrl+c".into(), 1), Key("down".into(), 5)]);
        assert_eq!(a[11], Set(5, "on".into()));
        assert_eq!(a[12..14], [Cell("B5".into()), Cell("1:1".into())]);
        assert_eq!(a[14..18], [Window("left".into()), Next("open the file".into()), Write, Wait]);
        assert!(a[18..].iter().all(|s| matches!(s, Unknown(_))));
    }
    #[test]
    fn picture_sizes() {
        for (w, h) in [(2880.0, 1800.0), (1920.0, 1080.0), (1080.0, 2400.0), (3440.0, 1440.0), (800.0, 600.0)] {
            let (a, b) = fit(w, h, LOOK, 1.0);
            assert!(a % 32 == 0 && b % 32 == 0 && a * b <= LOOK * 1024 && a * b >= 64 * 1024, "{w}x{h} -> {a}x{b}");
        }
        assert_eq!(fit(320.0, 320.0, CLOSE, CLOSE_GROW), (448, 448));
    }
    #[test]
    fn keys() {
        assert_eq!(shortcut("copy", Platform::Mac), "cmd+c");
        assert_eq!(shortcut("copy", Platform::Windows), "ctrl+c");
        assert_eq!(shortcut("ctrl+return", Platform::Linux), "ctrl+enter");
        assert_eq!(shortcut("cmd+k", Platform::Windows), "ctrl+k");
        assert_eq!(shortcut("ctrl+c", Platform::Mac), "ctrl+c");
        assert_eq!(cell_keys("Invented Sheets", Platform::Mac), "ctrl+g");
    }
    #[test]
    fn menus_keep_screen_order_and_stay_bounded() {
        let s = Screen { menus: (0..30).map(|i| format!("Edit > Thing {i}")).chain(["View > Line Numbers".into()]).collect(), ..Default::default() };
        let l = make_list_for(&s, "Turn on the line numbers, please");
        assert_eq!(l.rows.len(), 16);
        assert_eq!(l.rows[0].name, "Edit > Thing 0");
        // a menu that is named has a place, after the ones before it on the screen
        assert_eq!(l.rows[15].name, "View > Line Numbers");
        assert!(!make_list_for(&s, "turn on the numbers").text.contains("Line Numbers"));
        assert_eq!(make_list_for(&s, "scroll down").text, make_list(&s).text);
    }
    #[test]
    fn an_entry_deep_in_the_menus_keeps_the_end_of_its_name() {
        let path = "Format > Text Appearance and Layout Options > Show The Line Numbers Of This Document";
        assert_eq!(menu_name(path), "Format > Text Appearance and Layout Options > Show The Line Numbers Of This Document");
        assert_eq!(menu_name("File > New"), "File > New");
        // directly in a menu: as in training
        let long = "File > Export This Very Long Document As Something";
        assert_eq!(menu_name(long), tidy(long));
        let s = Screen { menus: vec![path.into()], ..Default::default() };
        assert_eq!(make_list(&s).rows[0].name, menu_name(path));
    }
    #[test]
    fn app_entries_become_rows_with_stable_id_in_value() {
        let e = crate::apps::AppEntry {
            id: "fixture.example.Quuxpad".into(),
            names: vec!["Quuxpad".into()],
            launch: "/opt/quuxpad/Quuxpad".into(),
            ..Default::default()
        };
        let s = Screen { app_entries: vec![e], ..Default::default() };
        let l = make_list(&s);
        assert_eq!(l.rows.len(), 1);
        assert_eq!(l.rows[0].role, "app");
        assert_eq!(l.rows[0].name, "Quuxpad");
        assert_eq!(l.rows[0].value, "fixture.example.Quuxpad");
        assert_eq!(l.text, "001 app Quuxpad");

        // Candidate rows keep stable ids and rank order.
        let entries = vec![
            crate::apps::AppEntry {
                id: "fixture.a".into(),
                names: vec!["Alpha Tool".into()],
                ..Default::default()
            },
            crate::apps::AppEntry {
                id: "fixture.b".into(),
                names: vec!["Beta Tool".into()],
                ..Default::default()
            },
        ];
        let ranked = crate::apps::rank_entries_at(
            "beta",
            &entries,
            &std::collections::BTreeMap::new(),
            &crate::apps::AppDefaults::default(),
            100,
            10,
        );
        let rows = app_rows_from_candidates(&ranked, 10);
        assert_eq!(rows[0].name, "Beta Tool");
        assert_eq!(rows[0].value, "fixture.b");
        assert_eq!(app_rows(&["Legacy".into()], &[], &[], 10)[0].value, "");
    }

    #[test]
    fn blanks_are_left_out() {
        let mut b = Blanks::default();
        let mut s = String::new();
        for p in [" \nHi Sam", ",\n\nThanks,\n[Yo", "ur Na", "me]", "\n[ ] milk\n[x] eggs [note"] {
            s += &b.piece(p);
        }
        s += &b.rest();
        assert_eq!(s, "Hi Sam,\n\nThanks,\n\n[ ] milk\n[x] eggs [note");
    }
}
