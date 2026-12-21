//! The menus of the app in front: walking through all of them, submenus as
//! well, and which entries are worth asking the model about first. What an
//! entry does is for the model to say; there are no lists of words here.
use crate::words::words_of;
use std::collections::{HashMap, HashSet, VecDeque};

/// Submenus in submenus, until here. An app can say that a menu holds itself.
const DEEPEST: usize = 6;
/// As many entries at most: some apps have a menu with all fonts or all pages of last month.
const MOST: usize = 600;

/// What an app says about one thing in its menus.
pub struct Entry<N> {
    pub name: String,
    pub usable: bool,
    /// what is in its submenu
    pub inside: Vec<N>,
}
/// One thing in the menus that still has to be asked about.
pub struct Ask<N> {
    pub node: N,
    /// "View > Show", empty for the menu titles themselves
    path: String,
    deep: usize,
}
/// A walk through all menus of an app, level by level: what is directly in a
/// menu comes first, then what is in submenus. It can be left at any moment
/// and goes on from there.
pub struct Walk<N> {
    todo: VecDeque<Ask<N>>,
    /// "View > Show > Line Numbers", and what to press for it
    pub found: Vec<(String, N)>,
}
impl<N> Default for Walk<N> {
    fn default() -> Self {
        Walk { todo: VecDeque::new(), found: vec![] }
    }
}
impl<N> Walk<N> {
    /// `titles`: "File", "Edit", ...
    pub fn new(titles: Vec<N>) -> Self {
        Walk { todo: titles.into_iter().map(|node| Ask { node, path: String::new(), deep: 0 }).collect(), found: vec![] }
    }
    pub fn done(&self) -> bool {
        self.todo.is_empty()
    }
    pub fn next(&mut self) -> Option<Ask<N>> {
        self.todo.pop_front()
    }
    /// Everything that can be asked about now, for an app that answers many questions at once.
    pub fn batch(&mut self, most: usize) -> Vec<Ask<N>> {
        self.todo.drain(..self.todo.len().min(most)).collect()
    }
    /// The answer to `next` or `batch`.
    pub fn tell(&mut self, ask: Ask<N>, e: Entry<N>) {
        let title = ask.deep == 0;
        if (!e.usable && !title) || self.found.len() >= MOST {
            return;
        }
        let name = e.name.trim();
        // some apps put a nameless box between an entry and its submenu
        let path = match (ask.path.is_empty(), name.is_empty()) {
            (_, true) => ask.path,
            (true, _) => name.to_string(),
            _ => format!("{} > {name}", ask.path),
        };
        if !e.inside.is_empty() {
            if ask.deep < DEEPEST {
                self.todo.extend(e.inside.into_iter().map(|node| Ask { node, path: path.clone(), deep: ask.deep + 1 }));
            }
        } else if !title && !name.is_empty() {
            self.found.push((path, ask.node));
        }
    }
}

/// The order to ask the model about these entries: those that share words with
/// what was said first, and a word counts for more the fewer entries have it.
/// The others follow in their own order, because an entry can say it in other words.
pub fn nearest(said: &str, menus: &[String]) -> Vec<usize> {
    let said: HashSet<String> = words_of(said).into_iter().collect();
    let names: Vec<HashSet<String>> = menus.iter().map(|m| words_of(m).into_iter().filter(|w| said.contains(w)).collect()).collect();
    let mut many: HashMap<&String, usize> = HashMap::new();
    for w in names.iter().flatten() {
        *many.entry(w).or_default() += 1;
    }
    let worth: Vec<f64> = names.iter().map(|n| n.iter().map(|w| 1.0 / many[w] as f64).sum()).collect();
    let mut order: Vec<usize> = (0..menus.len()).collect();
    order.sort_by(|&a, &b| worth[b].total_cmp(&worth[a]));
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    /// name, usable, what is inside
    struct Fake(&'static str, bool, Vec<Fake>);
    fn say<'a>(f: &'a Fake) -> Entry<&'a Fake> {
        Entry { name: f.0.into(), usable: f.1, inside: f.2.iter().collect() }
    }
    fn on(name: &'static str) -> Fake {
        Fake(name, true, vec![])
    }
    fn bar() -> Vec<Fake> {
        vec![
            Fake("File", true, vec![on("New"), on(""), Fake("Open Recent", true, vec![on("a.txt"), on("b.txt")]), on("Close")]),
            Fake("View", true, vec![Fake("Show", true, vec![Fake("", true, vec![on("Line Numbers"), Fake("Ruler", false, vec![])])]), Fake("Off", false, vec![on("Never")]), on("Zoom In")]),
        ]
    }

    #[test]
    fn submenus_are_walked_and_what_is_directly_in_a_menu_comes_first() {
        let bar = bar();
        let mut w = Walk::new(bar.iter().collect());
        while let Some(a) = w.next() {
            let e = say(a.node);
            w.tell(a, e);
        }
        let names: Vec<&str> = w.found.iter().map(|f| f.0.as_str()).collect();
        assert_eq!(names, ["File > New", "File > Close", "View > Zoom In", "File > Open Recent > a.txt", "File > Open Recent > b.txt", "View > Show > Line Numbers"]);
        assert_eq!(w.found[5].1.0, "Line Numbers", "the thing to press is the entry itself");
    }
    #[test]
    fn a_walk_goes_on_where_it_was_left() {
        let bar = bar();
        let mut w = Walk::new(bar.iter().collect());
        let mut rounds = 0;
        while !w.done() {
            rounds += 1;
            for a in w.batch(3) {
                let e = say(a.node);
                w.tell(a, e);
            }
        }
        assert!(rounds > 3);
        assert_eq!(w.found.len(), 6);
    }
    #[test]
    fn a_menu_that_holds_itself_ends() {
        let mut w = Walk::new(vec![0]);
        let mut asked = 0;
        while let Some(a) = w.next() {
            asked += 1;
            w.tell(a, Entry { name: "Again".into(), usable: true, inside: vec![0] });
        }
        assert!(asked < 10 && w.found.is_empty());
    }
    #[test]
    fn entries_with_rare_words_of_the_request_come_first() {
        let menus: Vec<String> = ["Edit > The End", "View > The Bar", "View > Show The Line Numbers", "File > Close"].map(String::from).into();
        assert_eq!(nearest("turn on the line numbers", &menus), [2, 0, 1, 3]);
        assert_eq!(nearest("Zeilennummern", &menus), [0, 1, 2, 3]);
    }
}
