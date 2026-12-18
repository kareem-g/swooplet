//! Drawing on top of the screen: "make an arrow at the trash icon", "circle the save button", "write hello on the screen".
//! The words say what to draw; where the thing is comes from the list or, if it is not there, from the model.

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Shape {
    /// a ring and an arrow: "where is ..."
    #[default]
    Point,
    Arrow,
    Circle,
    Box,
    Underline,
    Cross,
    Check,
    Star,
    Triangle,
    Diamond,
    Heart,
    Smile,
    Plus,
    Text,
}
impl Shape {
    pub fn name(self) -> &'static str {
        match self {
            Shape::Point => "point",
            Shape::Arrow => "arrow",
            Shape::Circle => "circle",
            Shape::Box => "box",
            Shape::Underline => "underline",
            Shape::Cross => "cross",
            Shape::Check => "check",
            Shape::Star => "star",
            Shape::Triangle => "triangle",
            Shape::Diamond => "diamond",
            Shape::Heart => "heart",
            Shape::Smile => "smile",
            Shape::Plus => "plus",
            Shape::Text => "text",
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// something on the screen, in the person's words
    Thing(String),
    /// parts of the screen, 0 to 1
    Place(f64, f64),
    /// where the mouse is
    Mouse,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Drawing {
    pub shape: Shape,
    pub text: String,
    pub target: Target,
    pub color: &'static str,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Ink {
    Draw(Drawing),
    Clear,
    /// the person wants to draw with the mouse
    Pen,
}

const COLORS: [&str; 10] = ["red", "blue", "green", "yellow", "orange", "pink", "purple", "white", "black", "gray"];
const PLACES: [(&str, f64, f64); 16] = [
    ("top left", 0.14, 0.16), ("top right", 0.86, 0.16), ("bottom left", 0.14, 0.8), ("bottom right", 0.86, 0.8), ("upper left", 0.14, 0.16), ("upper right", 0.86, 0.16), ("lower left", 0.14, 0.8), ("lower right", 0.86, 0.8),
    ("middle", 0.5, 0.45), ("center", 0.5, 0.45), ("centre", 0.5, 0.45), ("top", 0.5, 0.14), ("bottom", 0.5, 0.78), ("left", 0.14, 0.45), ("right", 0.86, 0.45), ("screen", 0.5, 0.45),
];

/// Words with their small form, so that the case of written text is kept.
struct Words<'a> {
    big: Vec<&'a str>,
    small: Vec<String>,
}
impl<'a> Words<'a> {
    fn new(s: &'a str) -> Self {
        let big: Vec<&str> = s.split_whitespace().collect();
        let small = big.iter().map(|w| w.to_lowercase().trim_matches(|c: char| ",.!?\"'\u{201c}\u{201d}".contains(c)).to_string()).collect();
        Words { big, small }
    }
    fn cut(&mut self, from: usize, to: usize) {
        self.big.drain(from..to);
        self.small.drain(from..to);
    }
    fn starts(&self, at: usize, phrase: &str) -> Option<usize> {
        let p: Vec<&str> = phrase.split(' ').collect();
        (self.small.len() >= at + p.len() && p.iter().zip(&self.small[at..]).all(|(a, b)| a == b)).then_some(p.len())
    }
    fn find(&self, phrase: &str) -> Option<(usize, usize)> {
        (0..self.small.len()).find_map(|i| self.starts(i, phrase).map(|n| (i, i + n)))
    }
    /// Takes the first of these phrases off the front.
    fn skip(&mut self, phrases: &[&str]) -> bool {
        match phrases.iter().find_map(|p| self.starts(0, p)) {
            Some(n) => {
                self.cut(0, n);
                true
            }
            None => false,
        }
    }
    fn text(&self, from: usize, to: usize) -> String {
        self.big[from..to].join(" ").trim_matches(|c: char| "\"'\u{201c}\u{201d}".contains(c)).to_string()
    }
}

fn shape_of(word: &str) -> Option<Shape> {
    Some(match word {
        "arrow" | "arrows" | "pointer" => Shape::Arrow,
        "circle" | "ring" => Shape::Circle,
        "box" | "rectangle" | "square" | "frame" => Shape::Box,
        "underline" | "line" => Shape::Underline,
        "cross" => Shape::Cross,
        "check" | "checkmark" | "tick" => Shape::Check,
        "star" => Shape::Star,
        "triangle" => Shape::Triangle,
        "diamond" | "rhombus" => Shape::Diamond,
        "heart" => Shape::Heart,
        "smile" | "smiley" | "smiley face" | "smile face" => Shape::Smile,
        "plus" | "plus sign" | "crosshair" => Shape::Plus,
        _ => return None,
    })
}
fn target(words: &str) -> Target {
    let t = words.to_lowercase();
    let t = t.trim_matches(|c: char| ",.!? ".contains(c));
    let t = [" of the screen", " of my screen", " on the screen", " on my screen", " please"].iter().fold(t, |t, end| t.strip_suffix(end).unwrap_or(t));
    let t = ["the ", "my ", "this "].iter().find_map(|s| t.strip_prefix(s)).unwrap_or(t);
    if ["here", "mouse", "cursor", "mouse pointer", "where my mouse is"].contains(&t) {
        return Target::Mouse;
    }
    let place = ["corner", "side", "edge", "part"].iter().find_map(|s| t.strip_suffix(s)).unwrap_or(t).trim();
    match PLACES.iter().find(|p| p.0 == place) {
        _ if t.is_empty() => Target::Place(0.5, 0.45),
        Some(p) => Target::Place(p.1, p.2),
        None => Target::Thing(t.to_string()),
    }
}

/// None: this is not about drawing.
pub fn ink(said: &str) -> Option<Ink> {
    let mut w = Words::new(said);
    while w.skip(&["hey", "okay", "ok", "so", "now", "please", "can you", "could you", "swooplet", "and", "then"]) {}
    if ["let me draw", "i want to draw", "give me a pen", "give me the pen", "pen", "drawing mode", "start drawing"].iter().any(|p| w.small.join(" ").starts_with(p) && (*p != "pen" || w.small.len() == 1)) {
        return Some(Ink::Pen);
    }
    let erase = ["clear", "erase", "remove", "delete", "hide", "get rid of"].iter().find_map(|p| w.starts(0, p));
    if let Some(n) = erase {
        let rest = w.small[n..].join(" ");
        let rest = ["the ", "all the ", "all ", "my ", "that ", "those ", "your "].iter().find_map(|p| rest.strip_prefix(p)).unwrap_or(&rest).trim_end_matches(" on the screen").trim_end_matches(" from the screen").to_string();
        let marks = ["drawing", "drawings", "arrow", "arrows", "circle", "circles", "box", "boxes", "mark", "marks", "ring", "label", "labels", "annotations", "heart", "hearts", "star", "stars", "triangle", "triangles", "diamond", "diamonds", "smile", "smiles", "text", "texts", "everything you drew"];
        return (marks.contains(&rest.as_str()) || (rest == "screen" && w.small[0] == "clear")).then_some(Ink::Clear);
    }
    // "on the screen" says clearly that it is about drawing
    let on_screen = ["on the screen", "on my screen", "to the screen", "to my screen", "onto the screen", "on screen", "over the screen", "on top of the screen"].iter().find_map(|p| w.find(p));
    if let Some((a, b)) = on_screen {
        w.cut(a, b);
    }
    let clear = on_screen.is_some();
    let color = |w: &mut Words| -> &'static str {
        // only a colour right before the shape or after "in" is about the drawing, not about the thing
        for i in 0..w.small.len().min(6) {
            let Some(c) = COLORS.iter().find(|c| **c == w.small[i]) else { continue };
            if w.small.get(i + 1).is_some_and(|n| shape_of(n).is_some() || ["text", "label", "note"].contains(&n.as_str())) {
                w.cut(i, i + 1);
                return c;
            }
        }
        let n = w.small.len();
        if n >= 2 && w.small[n - 2] == "in" {
            if let Some(c) = COLORS.iter().find(|c| **c == w.small[n - 1]) {
                w.cut(n - 2, n);
                return c;
            }
        }
        ""
    };
    let color = color(&mut w);
    let made = |shape, text: String, target| Some(Ink::Draw(Drawing { shape, text, target, color: if color.is_empty() { "blue" } else { color } }));
    const WHERE: [&str; 20] = ["pointing to", "pointing at", "pointing towards", "that points to", "that points at", "next to", "on top of", "around", "beside", "near", "above", "below", "under", "over", "towards", "toward", "at", "to", "on", "in"];

    // "circle the save button", "point at the clock"
    for (p, shape) in [("circle", Shape::Circle), ("point at", Shape::Arrow), ("point to", Shape::Arrow), ("draw around", Shape::Circle)] {
        if let Some(n) = w.starts(0, p) {
            if w.small.len() > n && !(p == "circle" && w.small[n] == "back") {
                return made(shape, String::new(), target(&w.text(n, w.big.len())));
            }
        }
    }
    if clear {
        for (p, shape) in [("underline", Shape::Underline), ("cross out", Shape::Cross), ("box", Shape::Box), ("highlight", Shape::Box), ("mark", Shape::Circle)] {
            if let Some(n) = w.starts(0, p).filter(|n| w.small.len() > *n) {
                return made(shape, String::new(), target(&w.text(n, w.big.len())));
            }
        }
    }
    let draw = w.starts(0, "draw").is_some();
    if !w.skip(&["draw", "make", "put", "add", "place", "write", "type", "show"]) {
        return None;
    }
    w.skip(&["me"]);
    w.skip(&["a big", "an", "a", "the", "some", "big"]);
    // words on the screen: 'add a label saying "click here" next to the save button'
    let label = w.skip(&["text", "words", "word", "label", "note", "title", "message", "caption", "writing"]);
    let first = w.small.first().map(String::as_str).unwrap_or("");
    let shape = if label { None } else { shape_of(first) };
    let located = w.small.iter().any(|n| ["around", "next", "beside", "near", "above", "below", "under", "over"].contains(&n.as_str()));
    if let Some(shape) = shape.filter(|s| clear || draw || *s == Shape::Arrow || located) {
        w.cut(0, 1);
        w.skip(&["mark", "sign", "icon"]);
        let found = WHERE.iter().filter_map(|p| w.find(p)).min();
        let (from, n) = found.map(|(_, b)| (b, w.big.len())).unwrap_or((w.big.len(), w.big.len()));
        return made(shape, String::new(), target(&w.text(from, n)));
    }
    if (clear && !w.big.is_empty()) || label {
        w.skip(&["saying", "that says", "which says", "says", "with", "that reads", "which reads", "reading", "to say", "as"]);
        // the last place word splits the text from where it goes; "write meet me at noon on the screen" has none after "on the screen" was taken out
        let near = ["next to", "on top of", "beside", "near", "above", "below", "under", "over", "at the", "in the", "on the", "by the"];
        let split = near.iter().filter_map(|p| (1..w.small.len()).rev().find_map(|i| w.starts(i, p).map(|n| (i, i + n)))).max();
        let (text, to) = match split {
            Some((a, b)) => (w.text(0, a), target(&w.text(b, w.big.len()))),
            None => (w.text(0, w.big.len()), Target::Place(0.5, 0.45)),
        };
        if !text.is_empty() && (clear || split.is_some()) {
            return made(Shape::Text, text, to);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    fn d(s: &str) -> (Shape, String, Target, &'static str) {
        match ink(s) {
            Some(Ink::Draw(d)) => (d.shape, d.text, d.target, d.color),
            x => panic!("{s}: {x:?}"),
        }
    }
    fn at(s: &str) -> Target {
        Target::Thing(s.into())
    }

    #[test]
    fn shapes() {
        assert_eq!(d("hey make an arrow at the X icon"), (Shape::Arrow, "".into(), at("x icon"), "blue"));
        assert_eq!(d("Draw a red arrow pointing to the trash"), (Shape::Arrow, "".into(), at("trash"), "red"));
        assert_eq!(d("put an arrow on the red button"), (Shape::Arrow, "".into(), at("red button"), "blue"));
        assert_eq!(d("circle the save button."), (Shape::Circle, "".into(), at("save button"), "blue"));
        assert_eq!(d("draw a circle around the clock in green"), (Shape::Circle, "".into(), at("clock"), "green"));
        assert_eq!(d("draw a box around the search field"), (Shape::Box, "".into(), at("search field"), "blue"));
        assert_eq!(d("can you point at the wifi icon"), (Shape::Arrow, "".into(), at("wifi icon"), "blue"));
        assert_eq!(d("draw a star in the top left corner").2, Target::Place(0.14, 0.16));
        assert_eq!(d("draw an arrow here").2, Target::Place(0.5, 0.45));
        assert_eq!(d("draw an arrow at my mouse").2, Target::Mouse);
        assert_eq!(d("underline the title on the screen"), (Shape::Underline, "".into(), at("title"), "blue"));
        assert_eq!(d("draw a green triangle around the warning"), (Shape::Triangle, "".into(), at("warning"), "green"));
        assert_eq!(d("put a purple diamond next to the total"), (Shape::Diamond, "".into(), at("total"), "purple"));
        assert_eq!(d("draw a red heart around the like button"), (Shape::Heart, "".into(), at("like button"), "red"));
        assert_eq!(d("add a yellow smiley on the screen").0, Shape::Smile);
        assert_eq!(d("draw a pink plus beside the save button"), (Shape::Plus, "".into(), at("save button"), "pink"));
    }
    #[test]
    fn words_on_the_screen() {
        assert_eq!(d("write Hello World on the screen"), (Shape::Text, "Hello World".into(), Target::Place(0.5, 0.45), "blue"));
        assert_eq!(d("write Click here next to the save button on the screen"), (Shape::Text, "Click here".into(), at("save button"), "blue"));
        assert_eq!(d("add a red label saying \"Old price\" above the total"), (Shape::Text, "Old price".into(), at("total"), "red"));
        assert_eq!(d("type Welcome on my screen at the top"), (Shape::Text, "Welcome".into(), Target::Place(0.5, 0.14), "blue"));
        assert_eq!(d("add text Hello everyone on the screen"), (Shape::Text, "Hello everyone".into(), Target::Place(0.5, 0.45), "blue"));
        assert_eq!(d("put the text Meeting at noon to the screen"), (Shape::Text, "Meeting at noon".into(), Target::Place(0.5, 0.45), "blue"));
        assert_eq!(d("add on screen text Please wait in orange"), (Shape::Text, "Please wait".into(), Target::Place(0.5, 0.45), "orange"));
    }
    #[test]
    fn not_about_drawing() {
        for s in ["write hello", "make me a grocery list with milk", "type hello in the search field", "add a star to this email", "circle back with Sam", "open the box", "make the text bold", "put the window on the left", "delete the file", "clear the search field", "draw", "show me the save button", "underline the title", "write an email to Sam about the box", "add a note"] {
            assert_eq!(ink(s), None, "{s}");
        }
        for s in ["clear the drawings", "remove the arrow", "erase everything you drew", "clear the screen"] {
            assert_eq!(ink(s), Some(Ink::Clear), "{s}");
        }
        assert_eq!(ink("let me draw"), Some(Ink::Pen));
    }
}
