//! Drawing overlay types shared by the host and the controller.
//!
//! The model chooses shapes, colors and targets in its action protocol.
//! This module deliberately has no natural-language parser or word lists.

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Shape {
    /// a ring and an arrow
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
