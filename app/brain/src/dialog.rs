//! Minimal structural screen diagnostics.
//!
//! Nothing here classifies natural-language labels, dialogs or languages.
//! The model decides what is on the screen; this only describes the
//! structural state a caller already has.

use crate::words::Screen;

/// Fold text for generic matching: Unicode lowercase with alphanumeric
/// tokens separated by single spaces.
pub fn norm(s: &str) -> String {
    let mut out = String::new();
    for token in s.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        if token.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(token);
    }
    out
}

/// One structural line about why no matching control was found.
pub fn diagnose(screen: &Screen) -> String {
    let app = if screen.app.trim().is_empty() {
        "the front window"
    } else {
        screen.app.trim()
    };
    if screen.items.is_empty() {
        return format!("{app} shows no readable controls yet (still loading, or the window lost focus)");
    }
    let title = screen.title.trim();
    if title.is_empty() {
        format!("none of the {} readable controls in {app} match", screen.items.len())
    } else {
        format!("none of the {} readable controls in {app} ({title}) match", screen.items.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::words::Item;

    #[test]
    fn diagnosis_is_structural() {
        let empty = Screen::default();
        assert!(diagnose(&empty).contains("no readable controls"));
        let screen = Screen {
            app: "Notes".into(),
            title: "Draft".into(),
            items: vec![Item { id: 1, role: "button", name: "Any".into(), value: String::new() }],
            ..Default::default()
        };
        let line = diagnose(&screen);
        assert!(line.contains("Notes") && line.contains("Draft") && line.contains('1'), "{line}");
        assert_eq!(norm("  Hello,  WORLD! "), "hello world");
    }
}
